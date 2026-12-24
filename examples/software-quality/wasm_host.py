"""One disposable worktree per run. Only WASM chooses the next cloud action."""

import json
from quality import HERE, STAGES, require, run
from triggers import proven, finish

CLOUD = HERE / "cloud"


def decide(p):
    state = p.s
    evidence = {key: state[key] for key in ("attempt", "diff") if key in state}
    evidence.update(
        status=state.get("status", "start"),
        runs=[r[1] for r in state.get("runs", [])],
        discover=bool(p.job.get("discover") and p.job.get("publish")),
    )
    path = p.root / "evidence.json"
    path.write_text(json.dumps(evidence))
    result = json.loads(
        run(
            "rippflow",
            "run",
            "workflow.json",
            "--handlers",
            "handlers.json",
            "--input",
            str(path),
            "--rippflow-env",
            "cloud",
            "--json",
            cwd=CLOUD,
        )
    )
    require(result["status"] == "completed", "WASM invocation failed")
    (event,) = [
        e
        for e in result["events"]
        if e["event"] == "handler_completed" and e["phase"] == "decide"
    ]
    return event["payload"]["action"]


def drive(p):
    require(
        (CLOUD / "dist/handler.wasm").is_file(),
        "Build the WASM component in cloud/ first",
    )
    manifest = json.loads((CLOUD / "handlers.json").read_text())["handlers"]
    binding = manifest["wasm-worker"]
    require(
        len(manifest) == 1
        and binding.get("wasm") == "dist/handler.wasm"
        and "command" not in binding,
        "Expected a WASM-only handler",
    )
    validation = json.loads(
        run(
            "rippflow",
            "wasm",
            "validate-deployment",
            "workflow.json",
            "--handlers",
            "handlers.json",
            "--wasm",
            "dist/handler.wasm",
            "--json",
            cwd=CLOUD,
        )
    )
    require(validation["accepted"] is True, "WASM deployment rejected")
    s = p.s
    for _ in range(16):
        action = decide(p)
        if action == "inspect_repo":
            p.inspect_repo()
        elif action == "reproduce":
            p.reproduce(defer=True)
        elif action == "file":
            require(s["status"] == "proven", "Proof required")
            proven(p)
            if s["status"] == "proven":
                s["status"] = "reported"
        elif action in STAGES[2:6]:
            if s["status"] == "reported":
                s["status"] = "proven"
            p.repair(STAGES.index(action) - 2, defer=True)
        elif action == "review":
            p.review()
        elif action == "accept":
            p.accept()
        elif action == "report":
            finish(p)
            s["index"] = len(STAGES)
            p.state.write_text(json.dumps(s))
            return
        else:
            raise ValueError("WASM refused transition")
        p.state.write_text(json.dumps(s))
    raise ValueError("Exceeded cloud action limit")
