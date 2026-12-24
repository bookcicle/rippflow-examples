"""GitHub issue intake. Only operator profiles supply commands, paths and models."""

import hashlib
import json
import os
import re
from urllib.parse import quote

from quality import plain, repository, require, run

LABEL = "rippflow:repair"


def target(job):
    slug = repository(job["url"])
    require(
        slug.lower() in os.environ.get("QUALITY_REPOS", "").lower().split(","),
        "Unapproved repository",
    )
    return slug


def issues(slug, labeled=False):
    query = "state=open&per_page=100&sort=created&direction=asc"
    if labeled:
        query += "&labels=" + quote(LABEL)
    pages = json.loads(
        run("gh", "api", "--paginate", "--slurp", f"repos/{slug}/issues?{query}")
    )
    return [i for page in pages for i in page if "pull_request" not in i]


def prepare(job):
    slug = target(job)
    reviewer = job.get("humanReviewer")
    if reviewer:
        require(
            re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9-]{0,38}", reviewer),
            "Invalid GitHub reviewer",
        )
    number = job.get("issueNumber")
    if job.get("poll"):
        queue = issues(slug, True)
        if not queue:
            return False
        number = queue[0]["number"]
    if number is not None:
        require(type(number) is int and number > 0, "Invalid issue")
        issue = json.loads(run("gh", "api", f"repos/{slug}/issues/{number}"))
        require(
            "pull_request" not in issue and issue["state"] == "open",
            "Expected open issue",
        )
        if job.get("poll") or job.get("requireLabel"):
            if not any(label["name"] == LABEL for label in issue["labels"]):
                return False
        job.update(
            issueNumber=number,
            issue=(issue["title"] + "\n" + (issue.get("body") or ""))[:5000],
        )
    elif job.get("discover"):
        job.pop("issue", None)
    return True


def proven(p):
    s = p.s
    if not p.job.get("discover") or not p.job.get("publish"):
        return
    fingerprint = hashlib.sha256(
        json.dumps([sorted(p.sources), s["failure"]]).encode()
    ).hexdigest()
    marker = f"<!-- rippflow-quality:{fingerprint} -->"
    for issue in issues(p.repo):
        if marker in (issue.get("body") or ""):
            s.update(
                issueNumber=issue["number"],
                issueUrl=issue["html_url"],
                status="duplicate",
            )
            return
    title = plain(s["finding"])[:120]
    body = (
        f"{marker}\n\n{plain(s['finding'])}\n\nImpact: {plain(s['risk'])}\n\n"
        f"Baseline passed at {s['base']}. New regression test `{p.test}` failed 3/3 with "
        f"the same assertion before any production edits.\n\n{plain(s['failure'])}\n\n"
        f"Proposed regression test\n\n"
        + "\n".join("    " + line for line in s["test"].splitlines())
    )
    payload = dict(title=title, body=body)
    if p.job.get("issueOnly"):
        payload["labels"] = [LABEL]
    issue = p.api("/issues", **payload)
    s.update(issueNumber=issue["number"], issueUrl=issue["html_url"])
    if p.job.get("issueOnly"):
        s["status"] = "filed"


def finish(p):
    s = p.s
    if not p.job.get("publish"):
        return
    if s.get("status") == "ready" and p.job.get("humanReviewer"):
        p.api(
            f"/pulls/{s['number']}/requested_reviewers",
            reviewers=[p.job["humanReviewer"]],
        )
    number = s.get("issueNumber")
    if not number or s["status"] in ("duplicate", "filed"):
        return
    if s["status"] == "unconfirmed":
        message = f"Could not reproduce a consistent assertion failure at {s['base']}. No patch or PR created."
    else:
        message = f"Repair status: {s['status']}. " + (
            s.get("url") or "No verified patch to publish."
        )
    p.api(f"/issues/{number}/comments", body=message)
    if p.job.get("issueNumber"):
        issue = p.api(f"/issues/{number}")
        if any(label["name"] == LABEL for label in issue["labels"]):
            run(
                "gh",
                "api",
                "--method",
                "DELETE",
                f"repos/{p.repo}/issues/{number}/labels/{quote(LABEL)}",
            )
