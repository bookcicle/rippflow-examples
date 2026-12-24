"""One reproducible functional defect per run. Never merge a PR."""

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import uuid

HERE = Path(__file__).resolve().parent
STAGES = [
    "inspect_repo",
    "reproduce",
    "repair",
    "rework1",
    "rework2",
    "rework3",
    "report",
]
LIMIT = 3


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def run(*args, cwd=None, data=None, timeout=90):
    p = subprocess.run(
        args,
        cwd=cwd,
        input=data,
        text=True,
        capture_output=True,
        timeout=timeout,
        env={**os.environ, "GIT_TERMINAL_PROMPT": "0"},
    )
    if p.returncode:
        raise RuntimeError(f"{args[0]} {args[1]} exited {p.returncode}")
    return p.stdout.rstrip("\n")


def repository(url):
    m = re.fullmatch(
        r"https://github\.com/([\w-]+/[\w.-]+?)(?:\.git)?/?", url, re.ASCII
    )
    require(
        m and not m[1].split("/")[1].startswith("."),
        "Expected https://github.com/owner/repo",
    )
    return m[1]


def safe_path(name):
    require(
        re.fullmatch(r"[a-zA-Z0-9_][a-zA-Z0-9_./-]*", name)
        and all(not x.startswith(".") and x for x in name.split("/")),
        "Unsafe path",
    )
    return name


def check_diff(stats, sources, tests):
    counts = [0, 0]
    lines = [0, 0]
    for row in stats.splitlines():
        add, remove, name = row.split("\t")
        require(name in sources or name in tests, "Unexpected file")
        group = int(name in tests)
        counts[group] += 1
        lines[group] += int(add) + int(remove)
    require(
        0 < counts[0] <= 3
        and 0 < counts[1] <= 2
        and 0 < lines[0] <= 100
        and sum(lines) <= 200,
        "Cumulative diff exceeds policy",
    )
    return {
        "productionLines": lines[0],
        "production": counts[0],
        "tests": counts[1],
        "lines": sum(lines),
    }


class Pipeline:
    def __init__(self, root, job):
        self.root, self.job = Path(root).resolve(), job
        self.repo = repository(job["url"])
        self.tree = self.root / "work"
        self.state = self.root / "state.json"
        self.s = json.loads(self.state.read_text()) if self.state.exists() else {}
        if job.get("issueNumber"):
            self.s["issueNumber"] = job["issueNumber"]
        self.sources = self.s.get("scope", job.get("sources", []))
        self.test = safe_path(job["newTest"])
        self.branch = (
            "quality/"
            + hashlib.sha256(
                (
                    self.repo.lower()
                    + (
                        f"issue-{job['issueNumber']}"
                        if job.get("issueNumber")
                        else self.test
                    )
                ).encode()
            ).hexdigest()[:16]
        )
        require(
            isinstance(self.sources, list)
            and len(self.sources) <= 3
            and self.test not in self.sources,
            "One small scope",
        )
        require(
            re.search(r"(^|/)(tests?/|test_[^/]+|[^/]+[._]test[.])", self.test),
            "New test path required",
        )
        for name in self.sources:
            safe_path(name)
            require(
                Path(name).suffix
                in {
                    ".py",
                    ".js",
                    ".ts",
                    ".mjs",
                    ".tsx",
                    ".jsx",
                    ".rs",
                    ".go",
                    ".java",
                    ".rb",
                    ".cs",
                    ".cpp",
                    ".c",
                    ".kt",
                    ".swift",
                },
                "Only production source files",
            )
            require(
                not re.search(
                    r"(^|/)(tests?/|__tests__/|test_|[^/]+[._](test|spec)[.])",
                    name,
                    re.I,
                ),
                "Test as production",
            )
        for key in ["suite", "focused"]:
            cmd = job[key]
            require(
                isinstance(cmd, list) and cmd and all(isinstance(s, str) for s in cmd),
                "Expected argv",
            )
        require(self.test in job["focused"], "Focused command must name the new test")
        require(
            job["author"].strip().lower() != job["reviewer"].strip().lower(),
            "Independent models required",
        )

    def git(self, *args):
        return run("git", *args, cwd=self.tree)

    def api(self, route, **payload):
        args = ["gh", "api", f"repos/{self.repo}{route}"]
        if payload:
            args += ["--method", "POST", "--input", "-"]
        return json.loads(run(*args, data=json.dumps(payload) if payload else None))

    def comment(self, message):
        if self.s.get("number"):
            self.api(f"/issues/{self.s['number']}/comments", body=message)

    def file(self, name):
        path = self.tree / safe_path(name)
        require(not path.is_symlink() and path.resolve() == path, "Symlink in scope")
        return path

    def inspect_repo(self):
        require(
            self.repo.lower() in os.environ.get("QUALITY_REPOS", "").lower().split(","),
            "Repository not approved for model processing",
        )
        mirror = self.root / "checkout"
        run(
            "git",
            "clone",
            "--no-checkout",
            "--depth=1",
            "--",
            f"https://github.com/{self.repo}.git",
            str(mirror),
        )
        run("git", "worktree", "add", "--detach", str(self.tree), "HEAD", cwd=mirror)
        self.s.update(
            base=self.git("rev-parse", "HEAD"),
            target=self.git(
                "symbolic-ref", "--short", "refs/remotes/origin/HEAD"
            ).split("/", 1)[1],
        )
        require(not self.file(self.test).exists(), "Test must be new")
        if self.job.get("publish"):
            pulls = self.api("/pulls?state=open&per_page=100")
            require(
                len(pulls) < 100
                and sum(p["head"]["ref"].startswith("quality/") for p in pulls) < 3,
                "Check open PR limit",
            )
            require(
                not self.git("ls-remote", "origin", "refs/heads/" + self.branch),
                "Existing repair branch",
            )
        if not self.sources:
            candidates = [
                name
                for name in self.git(
                    "ls-files", "--", "*.py", "*.js", "*.ts", "*.rs", "*.go", "*.java"
                ).splitlines()
                if re.fullmatch(r"[a-zA-Z0-9_][a-zA-Z0-9_./-]*", name)
                and not re.search(
                    r"(^|/)(tests?/|test_|vendor/|node_modules/|[^/]+[._](test|spec)[.])",
                    name,
                )
            ]
            require(
                0 < len(candidates) <= 2000,
                "Specify up to three sources for this repository",
            )
            self.s["original"] = {}
            selected = self.ask("scope", paths=candidates)["sources"]
            require(
                isinstance(selected, list)
                and 1 <= len(selected) <= 3
                and set(selected) <= set(candidates),
                "Invalid selection",
            )
            self.sources = Pipeline(self.root, dict(self.job, sources=selected)).sources
        self.s["scope"] = self.sources
        code = {}
        for name in self.sources:
            require(
                self.git("ls-files", "--", name) == name
                and self.file(name).is_file()
                and self.file(name).stat().st_size <= 60000,
                "Choose a small tracked source file",
            )
            code[name] = self.file(name).read_text()
        self.s["original"] = code
        self.test_run("suite")
        self.s["status"] = "baseline passed"

    def test_run(self, key, red=False):
        # Only tracked/staged files enter a fresh, offline container. No Git metadata or host tokens.
        image = self.job["image"]
        require(re.fullmatch(r"[a-z0-9][a-z0-9./_:@-]*", image), "Invalid image")
        with tempfile.TemporaryDirectory(dir=self.root) as tmp:
            self.git("checkout-index", "-a", "--prefix=" + tmp + "/")
            args = [
                "docker",
                "run",
                "--rm",
                "--network=none",
                "--cap-drop=ALL",
                "--security-opt=no-new-privileges",
                "--pids-limit=128",
                "--memory=1g",
                "--cpus=1",
                "--read-only",
                "--tmpfs",
                "/tmp:rw,size=256m",
                "--user",
                "65534:65534",
                "-v",
                tmp + ":/src:ro",
                "-w",
                "/src",
                "-e",
                "PYTHONDONTWRITEBYTECODE=1",
                "--name",
                "quality-" + uuid.uuid4().hex,
                image,
                *self.job[key],
            ]
            os.chmod(tmp, 0o755)
            try:
                p = subprocess.run(args, capture_output=True, timeout=40)
            except subprocess.TimeoutExpired:
                subprocess.run(
                    ["docker", "kill", args[args.index("--name") + 1]],
                    capture_output=True,
                )
                raise
            output = (p.stdout + p.stderr).decode(errors="replace")
            self.s.setdefault("runs", []).append(
                [key, p.returncode, hashlib.sha256(output.encode()).hexdigest()]
            )
            if p.returncode not in (0, 1):
                raise RuntimeError(f"{key} exited unexpectedly ({p.returncode})")
            if red:
                require(
                    p.returncode == 1 and self.s["failure"] in output,
                    "Expected assertion was not reproduced",
                )
            else:
                require(p.returncode == 0, f"{key} failed")
            return output[-3000:]

    def ask(self, task, **details):
        model = self.job["reviewer" if task == "review" else "author"]
        request = dict(
            task=task,
            model=model,
            issue=self.job.get("issue", "Find one functional defect"),
            sources=self.s["original"],
            audit=self.job.get("auditSummary", "")[:3000],
            **details,
        )
        return json.loads(
            run(sys.executable, str(HERE / "model.py"), data=json.dumps(request))
        )

    def reproduce(self, *, defer=False):
        result = self.ask("investigate", newTest=self.test)
        if result.get("confirmed") is False:
            self.s["status"] = "unconfirmed"
            return
        text = result["test"]
        require(
            0 < len(text.splitlines()) <= 100 and len(text) <= 12000, "Oversized test"
        )
        marker = result["failure"]
        require(
            isinstance(marker, str)
            and 12 <= len(marker.strip()) <= 250
            and "\n" not in marker,
            "Specific assertion message required",
        )
        require(
            "finding" in result
            and result["finding"].strip()
            and result["risk"].strip(),
            "Missing analysis",
        )
        self.s.update(
            failure=marker,
            test=text,
            finding=result["finding"][:800],
            risk=result["risk"][:500],
        )
        test = self.file(self.test)
        test.parent.mkdir(exist_ok=True, parents=True)
        test.write_text(text)
        self.git("add", "--", self.test)
        for _ in range(3):
            try:
                self.s["red"] = self.test_run("focused", red=True)
            except ValueError:
                if not (self.job.get("issueNumber") or self.job.get("discover")):
                    raise
                self.s["status"] = "unconfirmed"
                return
        self.s["status"] = "proven"
        if defer:
            return
        from triggers import proven

        proven(self)

    def owners(self, files):
        from codeowners import CodeOwners

        for name in [".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"]:
            path = self.tree / name
            if path.is_file() and path.resolve() == path:
                rules = CodeOwners(path.read_text())
                return sorted(
                    {
                        who
                        for f in files
                        for _, who in rules.of(f)
                        if re.fullmatch(r"@[\w-]+(?:/[\w-]+)?", who)
                    }
                )
        return []

    def publish(self, attempt):
        s = self.s
        branch = self.branch
        remote = self.git("ls-remote", "origin", "refs/heads/" + s["target"]).split()
        require(remote and remote[0] == s["base"], "Default branch moved")
        changed = self.git(
            "diff", "--cached", "--name-only", s["base"], "--", *self.sources
        ).splitlines()
        self.git("commit", "-m", "Fix reproduced regression in " + changed[0])
        head = self.git("rev-parse", "HEAD")
        # A first push must create the branch. Subsequent pushes only fast-forward.
        if "number" not in s:
            require(
                not self.git("ls-remote", "origin", "refs/heads/" + branch),
                "Existing repair branch",
            )
        self.git("push", "origin", "HEAD:refs/heads/" + branch)
        s["head"] = head
        if "number" not in s:
            pr = self.api(
                "/pulls",
                title="Fix verified regression in " + changed[0],
                draft=True,
                head=branch,
                base=s["target"],
                body=(f"Refs #{s['issueNumber']}\n\n" if s.get("issueNumber") else "")
                + "Automated functional repair. Human merge required.\n\n"
                + self.evidence(),
            )
            s.update(number=pr["number"], url=pr["html_url"])
            self.state.write_text(json.dumps(s))
        self.comment(f"Revision {attempt} · {head}\n\n" + self.evidence())

    def evidence(self):
        s = self.s
        latest = " ".join(f"{key}={code}" for key, code, _ in s["runs"][-6:])
        return (
            f"Baseline {s['base']} passed. New test {self.test} failed 3/3, passed 3/3 after repair, "
            f"failed again on reversal and passed on restore. Full suite passed.\n\n"
            f"Finding: {plain(s['finding'])}\n\nRisk: {plain(s['risk'])}\n\n"
            f"Assertion: {plain(s['failure'])}\n\nExit codes: {latest}\n\nCumulative diff: {s['diff']['lines']} lines."
        )

    def repair(self, attempt, *, defer=False):
        s = self.s
        if s["status"] not in ("proven", "rework"):
            return
        require(
            attempt == s.get("attempt", -1) + 1 and attempt <= LIMIT, "Invalid revision"
        )
        s["attempt"] = attempt
        response = self.ask(
            "patch",
            test=s["test"],
            failure=s["red"],
            feedback=s.get("feedback", ""),
            previous=s.get("changes", {}),
        )
        changes = response["files"]
        require(changes and set(changes) <= set(self.sources), "Scope expansion")
        for name, old in s["original"].items():
            text = changes.get(name, old)
            require(
                isinstance(text, str)
                and text.strip()
                and len(text) <= 72000
                and "\x00" not in text,
                "Invalid replacement",
            )
            self.file(name).write_text(text)
        self.git("add", "--", *self.sources)
        require(self.file(self.test).read_text() == s["test"], "Frozen test changed")
        s["changes"] = changes
        if not self.git(
            "diff", "--cached", "--ignore-all-space", s["base"], "--", *self.sources
        ):
            self.reject("No production changes")
            return
        stats = self.git("diff", "--cached", "--numstat", "--no-renames", s["base"])
        s["diff"] = check_diff(stats, self.sources, [self.test])
        patch = self.git("diff", "--cached", s["base"])
        require(len(patch) < 48000, "Patch too large")
        try:
            for _ in range(3):
                self.test_run("focused")
            self.git(
                "restore",
                "--source=" + s["base"],
                "--staged",
                "--worktree",
                "--",
                *self.sources,
            )
            self.test_run("focused", red=True)
            for name, text in changes.items():
                self.file(name).write_text(text)
            self.git("add", "--", *self.sources)
            require(patch == self.git("diff", "--cached", s["base"]), "Patch changed")
            self.test_run("focused")
            self.test_run("suite")
        except ValueError as exc:
            self.reject(str(exc))
            return
        (self.root / "verified.patch").write_text(patch + "\n")
        s["status"] = "tested"
        if not defer:
            self.review()
            if s["status"] == "approved":
                self.accept()

    def review(self):
        s = self.s
        require(s["status"] == "tested", "Verification required")
        patch = (self.root / "verified.patch").read_text()
        attempt = s["attempt"]
        if self.job.get("publish"):
            if not self.git("diff", "--cached", "--name-only", "HEAD"):
                self.reject("No change from the last rejected revision")
                return
            self.publish(attempt)
        verdict = self.ask(
            "review",
            patch=patch,
            failure=s["red"],
            runs=s["runs"],
            finding=s["finding"],
        )
        require(
            verdict["decision"] in ["approve", "reject"] and verdict["reason"].strip(),
            "Invalid verdict",
        )
        self.comment(
            f"Independent review by {plain(self.job['reviewer'])} · {verdict['decision']}\n\n"
            + plain(verdict["reason"])
        )
        if verdict["decision"] == "reject":
            self.reject(verdict["reason"])
            return
        s["status"] = "approved"

    def accept(self):
        s = self.s
        require(s["status"] == "approved", "Approval required")
        s["status"] = "verified"
        if self.job.get("publish"):
            pr = self.api(f"/pulls/{s['number']}")
            require(
                pr["head"]["sha"] == s["head"]
                and pr["draft"]
                and pr["base"]["sha"] == s["base"],
                "PR changed during review",
            )
            owners = self.owners(
                self.git("diff", "--name-only", s["base"]).splitlines()
            )
            run("gh", "pr", "ready", str(s["number"]), "--repo", self.repo)
            self.comment(
                "Ready for human review. "
                + (" ".join(owners) or "No matching CODEOWNERS.")
            )
            s["status"] = "ready"

    def reject(self, reason):
        self.s["feedback"] = reason[:1000]
        self.s["status"] = "escalated" if self.s["attempt"] == LIMIT else "rework"
        self.comment(
            f"{self.s['status']} after revision {self.s['attempt']}: " + plain(reason)
        )

    def step(self, phase):
        require(STAGES[self.s.get("index", 0)] == phase, "Invalid stage order")
        if phase.startswith("rework") or phase == "repair":
            self.repair(STAGES.index(phase) - 2)
        elif phase == "report":
            from triggers import finish

            finish(self)
        else:
            getattr(self, phase)()
        self.s["index"] = self.s.get("index", 0) + 1
        self.state.write_text(json.dumps(self.s))
        return {
            k: self.s[k]
            for k in ("status", "base", "attempt", "url", "diff")
            if k in self.s
        }


def plain(text):
    return " ".join(text[:1000].replace("@", "＠").split())


if __name__ == "__main__":
    envelope = json.load(sys.stdin)
    root = Path(os.environ["QUALITY_RUN"])
    pipeline = Pipeline(root, json.loads((root / "job.json").read_text()))
    print(json.dumps({"outcome": "completed", "payload": pipeline.step(sys.argv[1])}))
