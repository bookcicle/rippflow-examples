import argparse
import time
from triggers import prepare
import fcntl
import json
import os
from pathlib import Path
import tempfile
from quality import HERE, Pipeline, STAGES, repository, require, run


def execute(job, mode, engine, output=None):
    lockdir = Path.home() / ".cache" / "rippflow-quality"
    lockdir.mkdir(exist_ok=True, parents=True, mode=0o700)
    with (lockdir / "active.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        require(mode in ("local", "cloud"), "Unknown mode")
        require(mode != "cloud" or engine == "rippflow", "Cloud requires WASM")
        job = job.copy()
        if not prepare(job):
            return {"status": "idle"}
        return process(job, mode, engine, output)


def process(job, mode, engine, output):
    slug = repository(job["url"])
    with tempfile.TemporaryDirectory(prefix="quality-") as tmp:
        root = Path(tmp)
        (root / "job.json").write_text(json.dumps(job))
        os.environ["QUALITY_RUN"] = tmp
        try:
            if mode == "cloud":
                from wasm_host import drive

                drive(Pipeline(root, job))
            elif engine == "rippflow":
                result = json.loads(
                    run(
                        "rippflow",
                        "run",
                        "workflow.yaml",
                        "--handlers",
                        "handlers.json",
                        "--rippflow-env",
                        mode,
                        "--timeout-seconds",
                        "2400",
                        "--json",
                        cwd=HERE,
                        timeout=2450,
                    )
                )
                require(result["status"] == "completed", "Workflow failed")
            else:
                for phase in STAGES:
                    Pipeline(root, job).step(phase)
            state = json.loads((root / "state.json").read_text())
            require(state["index"] == len(STAGES), "Incomplete run")
            if output and state["status"] in ("ready", "verified"):
                with output.open("xb") as target:
                    target.write((root / "verified.patch").read_bytes())
            return {
                "repo": slug,
                "runtime": "wasm" if mode == "cloud" else engine,
                **{
                    k: state[k]
                    for k in (
                        "status",
                        "issueNumber",
                        "issueUrl",
                        "base",
                        "attempt",
                        "url",
                        "diff",
                        "runs",
                        "scope",
                    )
                    if k in state
                },
            }
        except Exception:
            if (root / "state.json").exists():
                p = Pipeline(root, job)
                p.comment(
                    "Automation stopped. Keep this pull request for manual review."
                )
            raise
        finally:
            os.environ.pop("QUALITY_RUN", None)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("job", type=Path)
    parser.add_argument("--url")
    parser.add_argument(
        "--audit-summary", type=Path, help="Sanitized existing advisory summary"
    )
    parser.add_argument("--output", type=Path, help="New file for the approved patch")
    parser.add_argument("--publish", action="store_true")
    parser.add_argument("--mode", choices=["local", "cloud"], default="local")
    parser.add_argument("--engine", choices=["rippflow", "worker"], default="rippflow")
    trigger = parser.add_mutually_exclusive_group()
    trigger.add_argument("--issue", type=int)
    trigger.add_argument("--poll", action="store_true")
    trigger.add_argument("--discover", action="store_true")
    parser.add_argument("--watch", action="store_true")
    parser.add_argument("--require-label", action="store_true")
    parser.add_argument("--issue-only", action="store_true")
    parser.add_argument("--reviewer")
    args = parser.parse_args()
    require(
        not args.issue_only or (args.discover and args.publish),
        "Use --discover --publish --issue-only",
    )
    require(
        not args.watch or (args.poll and args.publish), "Use --poll --publish --watch"
    )
    require(not args.require_label or args.issue, "Use --issue with --require-label")
    job = json.loads(args.job.read_text())
    if args.audit_summary:
        job["auditSummary"] = args.audit_summary.read_text()[:3000]
    job.update(url=args.url or job["url"], publish=args.publish)
    job.update(
        issueNumber=args.issue,
        poll=args.poll,
        discover=args.discover,
        issueOnly=args.issue_only,
        requireLabel=args.require_label,
        humanReviewer=args.reviewer or job.get("humanReviewer"),
    )
    while True:
        report = execute(job, args.mode, args.engine, args.output)
        print(json.dumps(report), flush=True)
        if not args.watch:
            if report["status"] == "escalated":
                raise SystemExit(2)
            break
        time.sleep(300)
