import argparse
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
        return process(job, mode, engine, output)


def process(job, mode, engine, output):
    slug = repository(job["url"])
    with tempfile.TemporaryDirectory(prefix="quality-") as tmp:
        root = Path(tmp)
        (root / "job.json").write_text(json.dumps(job))
        os.environ["QUALITY_RUN"] = tmp
        try:
            if engine == "rippflow":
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
                **{
                    k: state[k]
                    for k in (
                        "status",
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
    args = parser.parse_args()
    job = json.loads(args.job.read_text())
    if args.audit_summary:
        job["auditSummary"] = args.audit_summary.read_text()[:3000]
    job.update(url=args.url or job["url"], publish=args.publish)
    report = execute(job, args.mode, args.engine, args.output)
    print(json.dumps(report))
    if report["status"] not in ("ready", "verified", "unconfirmed"):
        raise SystemExit(2)
