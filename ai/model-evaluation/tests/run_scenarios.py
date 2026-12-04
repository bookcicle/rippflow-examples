#!/usr/bin/env python3
"""
End-to-end verification & failure-injection suite for Reference Application 06:
AI Model Evaluation & Benchmarking (Polyglot Rust + TypeScript WASM).

Exercises all 10 demonstration scenarios against the real `rippflow` CLI
(`rippflow dev`, `rippflow edge run --db`, `rippflow edge recover --db`),
the local host-capability broker (`rf-broker`), synthetic Meridian Scientific
evaluation data (`meridian-gen`), and the independent verifier (`rf-cert-harness`).
"""

from __future__ import annotations

import concurrent.futures
import hashlib
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

APP_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = APP_DIR.parent.parent
WORKTREE_ROOT = REPO_ROOT.parent

RIPPFLOW_BIN = Path(
    os.environ.get(
        "RIPPFLOW_BIN",
        str(WORKTREE_ROOT / "rippflow-cli/target/release/rippflow"),
    )
)
SHARED_RELEASE = REPO_ROOT / "shared/target/release"
MERIDIAN_GEN_BIN = SHARED_RELEASE / "meridian-gen"
RF_BROKER_BIN = SHARED_RELEASE / "rf-broker"
RF_LLM_WORKER_BIN = SHARED_RELEASE / "rf-llm-worker"
RF_CERT_HARNESS_BIN = SHARED_RELEASE / "rf-cert-harness"

DEFAULT_MODELS = [
    "mock-alpha:meridian-fast-v1",
    "mock-beta:meridian-pro-v2",
    "mock-gamma:meridian-reasoner-v1",
]


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def run_cmd(
    cmd: list[str],
    cwd: Path = APP_DIR,
    check: bool = True,
    timeout: int = 120,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    merged_env = os.environ.copy()
    if env:
        merged_env.update(env)
    proc = subprocess.run(
        cmd,
        cwd=str(cwd),
        capture_output=True,
        text=True,
        timeout=timeout,
        env=merged_env,
    )
    if check and proc.returncode != 0:
        raise RuntimeError(
            f"Command failed (exit {proc.returncode}): {' '.join(cmd)}\n"
            f"--- STDOUT ---\n{proc.stdout}\n"
            f"--- STDERR ---\n{proc.stderr}"
        )
    return proc


def http_json(
    url: str,
    method: str = "GET",
    payload: dict[str, Any] | None = None,
    timeout: float = 5.0,
) -> tuple[int, dict[str, Any]]:
    data = json.dumps(payload).encode("utf-8") if payload is not None else None
    headers = {"content-type": "application/json"} if data is not None else {}
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8")
            return resp.status, json.loads(raw) if raw.strip() else {}
    except urllib.error.HTTPError as e:
        raw = e.read().decode("utf-8")
        return e.code, json.loads(raw) if raw.strip() else {"raw": raw}


class BrokerHandle:
    def __init__(
        self,
        dataset_root: Path,
        output_root: Path,
        etl_db: Path,
        budget_micro_usd: int = 500_000,
        budget_tokens: int = 1_000_000,
    ) -> None:
        self.dataset_root = dataset_root
        self.output_root = output_root
        self.etl_db = etl_db
        self.budget_micro_usd = budget_micro_usd
        self.budget_tokens = budget_tokens
        self.addr_file = output_root.parent / f"broker-addr-{time.time_ns()}.txt"
        self.proc: subprocess.Popen[str] | None = None
        self.url: str = ""

    def __enter__(self) -> BrokerHandle:
        self.output_root.mkdir(parents=True, exist_ok=True)
        cmd = [
            str(RF_BROKER_BIN),
            "--bind",
            "127.0.0.1:0",
            "--dataset-root",
            str(self.dataset_root),
            "--output-root",
            str(self.output_root),
            "--etl-db",
            str(self.etl_db),
            "--budget-micro-usd",
            str(self.budget_micro_usd),
            "--budget-tokens",
            str(self.budget_tokens),
            "--addr-file",
            str(self.addr_file),
        ]
        self.proc = subprocess.Popen(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        deadline = time.time() + 10.0
        while time.time() < deadline:
            if self.proc.poll() is not None:
                out, err = self.proc.communicate()
                raise RuntimeError(f"rf-broker exited early:\n{out}\n{err}")
            if self.addr_file.is_file():
                url = self.addr_file.read_text().strip()
                if url.startswith("http://127.0.0.1:"):
                    try:
                        status, body = http_json(f"{url}/health", timeout=1.0)
                        if status == 200 and body.get("ok"):
                            self.url = url
                            return self
                    except Exception:
                        pass
            time.sleep(0.05)
        raise RuntimeError("timed out waiting for rf-broker to become healthy")

    def __exit__(self, exc_type, exc, tb) -> None:
        if self.proc is not None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        if self.addr_file.exists():
            self.addr_file.unlink()


class MockLlmWorkerHandle:
    def __init__(self, scratch: Path) -> None:
        self.scratch = scratch
        self.jobs_db = scratch / "llm-worker-jobs.sqlite"
        self.addr_file = scratch / f"llm-worker-{time.time_ns()}.addr"
        self.proc: subprocess.Popen[str] | None = None
        self.url: str = ""

    def __enter__(self) -> MockLlmWorkerHandle:
        self.scratch.mkdir(parents=True, exist_ok=True)
        clean_env = {
            k: v
            for k, v in os.environ.items()
            if not (k.startswith("AWS_") or k in ("OPENAI_API_KEY", "GOOGLE_GEMINI_API_KEY", "GEMINI_API_KEY"))
        }
        cmd = [
            str(RF_LLM_WORKER_BIN),
            "--bind",
            "127.0.0.1:0",
            "--mode",
            "mock",
            "--jobs-db",
            str(self.jobs_db),
            "--addr-file",
            str(self.addr_file),
        ]
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=clean_env
        )
        deadline = time.time() + 10.0
        while time.time() < deadline:
            if self.proc.poll() is not None:
                out, err = self.proc.communicate()
                raise RuntimeError(f"rf-llm-worker exited early:\n{out}\n{err}")
            if self.addr_file.is_file():
                url = self.addr_file.read_text().strip()
                if url.startswith("http://127.0.0.1:"):
                    try:
                        status, body = http_json(f"{url}/health", timeout=1.0)
                        if status == 200 and body.get("ok") and body.get("mode") == "mock":
                            self.url = url
                            return self
                    except Exception:
                        pass
            time.sleep(0.03)
        raise RuntimeError("timed out waiting for rf-llm-worker")

    def __exit__(self, exc_type, exc, tb) -> None:
        if self.proc is not None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        if self.addr_file.exists():
            self.addr_file.unlink()

    def env(self) -> dict[str, str]:
        return {"RF_MOCK_LLM_WORKER_URL": self.url}


def load_eval_tasks(dataset_root: Path) -> list[dict[str, Any]]:
    data = json.loads((dataset_root / "eval/dataset-v1.json").read_text())
    return data["tasks"]


def shards_for(tasks: list[dict[str, Any]], models: list[str]) -> list[str]:
    out = []
    for t in tasks:
        for spec in models:
            provider, model = spec.split(":", 1)
            out.append(f"{t['taskId']}__{provider}__{model}")
    return out


def write_json(path: Path, obj: Any) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, indent=2))
    return path


def verify_model_eval(dataset_root: Path, output_root: Path) -> dict[str, Any]:
    proc = run_cmd(
        [
            str(RF_CERT_HARNESS_BIN),
            "verify-model-eval",
            "--dataset",
            str(dataset_root),
            "--output",
            str(output_root),
        ]
    )
    res = json.loads(proc.stdout)
    assert res["passed"] is True, f"verify-model-eval did not pass: {res}"
    return res


def check_preflight_validations() -> dict[str, Any]:
    print("[0/10] Pre-flight unit tests, CLI validations & pinned WASM SHA-256 checks...")
    # Rust unit tests
    run_cmd(["cargo", "test"], cwd=APP_DIR / "guest-rust")
    # TypeScript unit tests
    run_cmd(["npm", "test"], cwd=APP_DIR / "guest-ts")

    # Pinned SHA-256 integrity check against handlers.json
    handlers = json.loads((APP_DIR / "handlers.json").read_text())
    rust_wasm = APP_DIR / "dist/evaluator_rust.wasm"
    ts_wasm = APP_DIR / "dist/scorer_ts.wasm"
    rust_sha = sha256_file(rust_wasm)
    ts_sha = sha256_file(ts_wasm)
    assert handlers["handlers"]["eval.rust"]["wasmSha256"] == rust_sha, (
        "eval.rust wasmSha256 mismatch in handlers.json"
    )
    assert handlers["handlers"]["eval.scorer_ts"]["wasmSha256"] == ts_sha, (
        "eval.scorer_ts wasmSha256 mismatch in handlers.json"
    )

    # CLI workflow, controls, doctor, edge, and WASM validations
    v_json = json.loads(run_cmd([str(RIPPFLOW_BIN), "validate", "workflow.json", "--json"]).stdout)
    assert v_json["ok"] is True
    v_yaml = json.loads(run_cmd([str(RIPPFLOW_BIN), "validate", "workflow.yaml", "--json"]).stdout)
    assert v_yaml["ok"] is True
    c_yaml = json.loads(
        run_cmd([str(RIPPFLOW_BIN), "controls", "validate", "workflow.yaml", "--json"]).stdout
    )
    assert c_yaml["ok"] is True and c_yaml["hasControls"] is True
    run_cmd([str(RIPPFLOW_BIN), "doctor", "--handlers", "handlers.json"])
    e_val = json.loads(
        run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "validate",
                "--workflow-def",
                "workflow.json",
                "--handlers",
                "handlers.json",
                "--json",
            ]
        ).stdout
    )
    assert e_val["valid"] is True

    w_rust = json.loads(
        run_cmd(
            [
                str(RIPPFLOW_BIN),
                "wasm",
                "validate",
                str(rust_wasm),
                "--sha256",
                rust_sha,
                "--json",
            ]
        ).stdout
    )
    assert w_rust["ok"] is True and w_rust["runtimeGroup"] == "wasm-micro"

    w_ts = json.loads(
        run_cmd(
            [
                str(RIPPFLOW_BIN),
                "wasm",
                "validate",
                str(ts_wasm),
                "--sha256",
                ts_sha,
                "--json",
            ]
        ).stdout
    )
    assert w_ts["ok"] is True and w_ts["runtimeGroup"] == "wasm-micro"

    return {
        "rustWasmBytes": rust_wasm.stat().st_size,
        "rustWasmSha256": rust_sha,
        "rustCompileLatencyUs": w_rust["compileLatencyUs"],
        "tsWasmBytes": ts_wasm.stat().st_size,
        "tsWasmSha256": ts_sha,
        "tsCompileLatencyUs": w_ts["compileLatencyUs"],
        "controlsPolicyDigest": c_yaml["policyDigest"],
    }


def scenario_01_multi_provider_all_7_categories(
    dataset_root: Path, work_dir: Path, tasks: list[dict[str, Any]]
) -> dict[str, Any]:
    print("[1/10] Scenario 1: Multi-provider evaluation across all 7 categories (Rust + TS WASM)...")
    out_dir = work_dir / "scen01/output"
    all_shards = shards_for(tasks, DEFAULT_MODELS)
    assert len(all_shards) == 21

    with BrokerHandle(dataset_root, out_dir, work_dir / "scen01/etl.db") as broker, MockLlmWorkerHandle(work_dir / "scen01") as worker:
        inp = write_json(
            work_dir / "scen01/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen01-full-matrix",
                "models": DEFAULT_MODELS,
                "fallbackModel": "mock-alpha:meridian-fast-v1",
            },
        )
        t0 = time.perf_counter()
        proc = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "dev",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(inp),
                "--shards",
                ",".join(all_shards),
                "--report",
                str(work_dir / "scen01/dev-report.json"),
            ],
            env=worker.env(),
        )
        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        _ = proc

        report = json.loads((out_dir / "model-evaluation-report.json").read_text())
        assert report["totalCells"] == 21
        assert report["completedCells"] == 21
        assert report["skippedBudgetCells"] == 0
        assert report["partialReport"] is False
        assert report["providerExecutionMode"] == "deterministic_mock"
        assert report["liveProviderResultsIncluded"] is False
        assert report["budgetEnforcementScope"] == "application_level_host_broker"
        assert len(report["modelSummaries"]) == 3
        assert len(report["categorySummaries"]) == 7
        for cat in report["categorySummaries"]:
            assert cat["completedCells"] == 3
            assert cat["avgQualityScore"] == 1.0
        for ms in report["modelSummaries"]:
            assert ms["completedCells"] == 7
            assert ms["avgQualityScore"] == 1.0
            assert ms["totalCostMicroUsd"] > 0

        cert = verify_model_eval(dataset_root, out_dir)
        _, stats = http_json(f"{worker.url}/v1/worker/stats")
        assert stats["providerSubmissions"] == 21, (
            f"expected 21 async worker submissions, got stats={stats}"
        )

        return {
            "passed": True,
            "elapsedMs": elapsed_ms,
            "cellsEvaluated": report["totalCells"],
            "categoriesCovered": len(report["categorySummaries"]),
            "modelsEvaluated": len(report["modelSummaries"]),
            "freshLlmCalls": stats["providerSubmissions"],
            "certPassed": cert["passed"],
        }


def scenario_02_provider_throttling_429(
    dataset_root: Path, work_dir: Path, tasks: list[dict[str, Any]]
) -> dict[str, Any]:
    print("[2/10] Scenario 2: Provider HTTP 429 throttling on mock-alpha -> Rippflow retry recovers...")
    out_dir = work_dir / "scen02/output"
    db_path = work_dir / "scen02/state.db"
    models = ["mock-alpha:meridian-fast-v1"]
    shards = shards_for(tasks, models)

    with BrokerHandle(dataset_root, out_dir, work_dir / "scen02/etl.db") as broker:
        status, _ = http_json(
            f"{broker.url}/v1/faults/add",
            method="POST",
            payload={
                "ruleId": "scen02-throttle-alpha",
                "boundary": "during_guest",
                "targetPattern": "mock-alpha:meridian-fast-v1:model_eval",
                "triggerHits": [1, 3],
                "action": {"http429_rate_limit": {"retry_after_ms": 50}},
            },
        )
        assert status == 200

        inp = write_json(
            work_dir / "scen02/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen02-429-retry",
                "models": models,
                "disableFallback": True,
            },
        )
        proc = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "run",
                "--workflow-def",
                "workflow.json",
                "--handlers",
                "handlers.json",
                "--db",
                str(db_path),
                "--input",
                str(inp),
                "--shards",
                ",".join(shards),
                "--json",
            ]
        )
        edge_report = json.loads(proc.stdout)
        assert edge_report["status"] == "completed"
        assert edge_report["retries"] >= 2, f"expected >=2 retries, got {edge_report['retries']}"

        _, faults = http_json(f"{broker.url}/v1/faults/events")
        assert len(faults["events"]) == 2
        report = json.loads((out_dir / "model-evaluation-report.json").read_text())
        assert report["completedCells"] == 7
        cert = verify_model_eval(dataset_root, out_dir)
        return {
            "passed": True,
            "injected429Faults": len(faults["events"]),
            "edgeRetries": edge_report["retries"],
            "completedCells": report["completedCells"],
            "certPassed": cert["passed"],
        }


def scenario_03_provider_outage_503_fallback(
    dataset_root: Path, work_dir: Path, tasks: list[dict[str, Any]]
) -> dict[str, Any]:
    print("[3/10] Scenario 3: Provider HTTP 503 outage on mock-beta -> automatic fallback to mock-alpha...")
    out_dir = work_dir / "scen03/output"
    models = ["mock-beta:meridian-pro-v2"]
    shards = shards_for(tasks, models)

    with BrokerHandle(dataset_root, out_dir, work_dir / "scen03/etl.db") as broker:
        status, _ = http_json(
            f"{broker.url}/v1/faults/add",
            method="POST",
            payload={
                "ruleId": "scen03-outage-beta",
                "boundary": "during_guest",
                "targetPattern": "mock-beta:meridian-pro-v2:model_eval",
                "triggerHits": [],
                "action": "http503_outage",
            },
        )
        assert status == 200

        inp = write_json(
            work_dir / "scen03/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen03-503-fallback",
                "models": models,
                "fallbackModel": "mock-alpha:meridian-fast-v1",
            },
        )
        run_cmd(
            [
                str(RIPPFLOW_BIN),
                "dev",
                "workflow.json",
                "--handlers",
                "handlers.json",
                "--input",
                str(inp),
                "--shards",
                ",".join(shards),
                "--report",
                str(work_dir / "scen03/dev-report.json"),
            ]
        )

        _, faults = http_json(f"{broker.url}/v1/faults/events")
        assert len(faults["events"]) == 7

        report = json.loads((out_dir / "model-evaluation-report.json").read_text())
        assert report["completedCells"] == 7
        assert report["fallbackCells"] == 7
        for cell in report["results"]:
            assert cell["requestedProvider"] == "mock-beta"
            assert cell["provider"] == "mock-alpha"
            assert cell["model"] == "meridian-fast-v1"
            assert cell["fallbackUsed"] is True
        cert = verify_model_eval(dataset_root, out_dir)
        return {
            "passed": True,
            "outageFaults": len(faults["events"]),
            "fallbackCells": report["fallbackCells"],
            "completedCells": report["completedCells"],
            "certPassed": cert["passed"],
        }


def scenario_04_concurrent_budget_contention(
    dataset_root: Path, work_dir: Path, tasks: list[dict[str, Any]]
) -> dict[str, Any]:
    print("[4/10] Scenario 4: Concurrent workers + atomic budget ledger -> zero budget ceiling overshoot...")
    out_dir = work_dir / "scen04/output"
    budget_ceiling = 2_400  # micro-USD: tight enough to force contention across 4 concurrent workers
    models = ["mock-beta:meridian-pro-v2"]

    with BrokerHandle(
        dataset_root,
        out_dir,
        work_dir / "scen04/etl.db",
        budget_micro_usd=budget_ceiling,
        budget_tokens=100_000,
    ) as broker:

        def run_worker(worker_idx: int) -> dict[str, Any]:
            worker_tasks = tasks[:4]
            w_shards = shards_for(worker_tasks, models)
            run_id = f"scen04-worker-{worker_idx}"
            inp = write_json(
                work_dir / f"scen04/input-{worker_idx}.json",
                {
                    "brokerUrl": broker.url,
                    "runId": run_id,
                    "models": models,
                    "disableFallback": True,
                    "reportRelPath": f"scen04-report-{worker_idx}.json",
                },
            )
            proc = run_cmd(
                [
                    str(RIPPFLOW_BIN),
                    "edge",
                    "run",
                    "--workflow-def",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--db",
                    str(work_dir / f"scen04/worker-{worker_idx}.db"),
                    "--input",
                    str(inp),
                    "--shards",
                    ",".join(w_shards),
                    "--json",
                ]
            )
            return json.loads(proc.stdout)

        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
            futs = [pool.submit(run_worker, i) for i in range(4)]
            worker_reports = [f.result() for f in futs]

        assert all(r["status"] == "completed" for r in worker_reports)
        _, snap = http_json(f"{broker.url}/v1/budget/snapshot")
        encumbered = (
            snap["committedMicroUsd"]
            + snap["outstandingReservedMicroUsd"]
            + snap["unknownOutcomeRetainedMicroUsd"]
        )
        assert encumbered <= snap["maxAuthorizedMicroUsd"], (
            f"BUDGET OVERSHOOT: {encumbered} > {snap['maxAuthorizedMicroUsd']}"
        )
        assert snap["committedMicroUsd"] > 0
        assert snap["outstandingReservedMicroUsd"] == 0
        assert snap["deniedAdmissions"] > 0

        total_completed = 0
        total_skipped = 0
        for i in range(4):
            rep = json.loads((out_dir / f"scen04-report-{i}.json").read_text())
            total_completed += rep["completedCells"]
            total_skipped += rep["skippedBudgetCells"]

        assert total_completed > 0 and total_skipped > 0
        assert total_completed + total_skipped == 16

        return {
            "passed": True,
            "concurrentWorkers": 4,
            "budgetCeilingMicroUsd": budget_ceiling,
            "committedMicroUsd": snap["committedMicroUsd"],
            "overshootMicroUsd": max(0, encumbered - budget_ceiling),
            "completedCells": total_completed,
            "skippedBudgetCells": total_skipped,
            "deniedAdmissions": snap["deniedAdmissions"],
        }


def scenario_05_budget_exhaustion_partial_results(
    dataset_root: Path, work_dir: Path, tasks: list[dict[str, Any]]
) -> dict[str, Any]:
    print("[5/10] Scenario 5: Budget exhaustion -> graceful partial result reporting + zero overshoot...")
    out_dir = work_dir / "scen05/output"
    budget_ceiling = 2_800
    all_shards = shards_for(tasks, DEFAULT_MODELS)

    with BrokerHandle(
        dataset_root,
        out_dir,
        work_dir / "scen05/etl.db",
        budget_micro_usd=budget_ceiling,
        budget_tokens=100_000,
    ) as broker:
        inp = write_json(
            work_dir / "scen05/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen05-budget-exhaustion",
                "models": DEFAULT_MODELS,
                "disableFallback": True,
            },
        )
        run_cmd(
            [
                str(RIPPFLOW_BIN),
                "dev",
                "workflow.json",
                "--handlers",
                "handlers.json",
                "--input",
                str(inp),
                "--shards",
                ",".join(all_shards),
                "--report",
                str(work_dir / "scen05/dev-report.json"),
            ]
        )

        report = json.loads((out_dir / "model-evaluation-report.json").read_text())
        _, snap = http_json(f"{broker.url}/v1/budget/snapshot")
        encumbered = (
            snap["committedMicroUsd"]
            + snap["outstandingReservedMicroUsd"]
            + snap["unknownOutcomeRetainedMicroUsd"]
        )
        assert encumbered <= budget_ceiling
        assert snap["outstandingReservedMicroUsd"] == 0
        assert report["totalCells"] == 21
        assert report["partialReport"] is True
        assert report["completedCells"] > 0
        assert report["skippedBudgetCells"] > 0
        assert report["completedCells"] + report["skippedBudgetCells"] == 21
        assert snap["deniedAdmissions"] == report["skippedBudgetCells"]

        return {
            "passed": True,
            "budgetCeilingMicroUsd": budget_ceiling,
            "committedMicroUsd": snap["committedMicroUsd"],
            "completedCells": report["completedCells"],
            "skippedBudgetCells": report["skippedBudgetCells"],
            "partialReport": report["partialReport"],
        }


def scenario_06_post_submission_timeout_conservative_retention(
    dataset_root: Path, work_dir: Path, tasks: list[dict[str, Any]]
) -> dict[str, Any]:
    print("[6/10] Scenario 6: Post-submission timeout -> conservative retention of reserved spend...")
    out_dir = work_dir / "scen06/output"
    models = ["mock-gamma:meridian-reasoner-v1"]
    shards = shards_for(tasks, models)

    with BrokerHandle(
        dataset_root,
        out_dir,
        work_dir / "scen06/etl.db",
        budget_micro_usd=50_000,
    ) as broker:
        status, _ = http_json(
            f"{broker.url}/v1/faults/add",
            method="POST",
            payload={
                "ruleId": "scen06-timeout-gamma",
                "boundary": "during_guest",
                "targetPattern": "mock-gamma:meridian-reasoner-v1:model_eval",
                "triggerHits": [1, 2],
                "action": "timeout_unknown_outcome",
            },
        )
        assert status == 200

        inp = write_json(
            work_dir / "scen06/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen06-timeout-retention",
                "models": models,
                "disableFallback": True,
            },
        )
        run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "run",
                "--workflow-def",
                "workflow.json",
                "--handlers",
                "handlers.json",
                "--db",
                str(work_dir / "scen06/state.db"),
                "--input",
                str(inp),
                "--shards",
                ",".join(shards),
                "--json",
            ]
        )

        report = json.loads((out_dir / "model-evaluation-report.json").read_text())
        _, snap = http_json(f"{broker.url}/v1/budget/snapshot")
        assert report["totalCells"] == 7
        assert report["completedCells"] == 5
        assert report["timeoutUnknownCells"] == 2
        assert report["partialReport"] is True
        assert snap["unknownOutcomeRetainedMicroUsd"] > 0
        assert (
            snap["committedMicroUsd"]
            + snap["unknownOutcomeRetainedMicroUsd"]
            + snap["remainingMicroUsd"]
            == snap["maxAuthorizedMicroUsd"]
        )
        timed_out_cells = [
            r for r in report["results"] if r["status"] == "timeout_unknown_billing_outcome"
        ]
        assert len(timed_out_cells) == 2
        assert all(c["unknownBillingOutcome"] is True for c in timed_out_cells)

        return {
            "passed": True,
            "completedCells": report["completedCells"],
            "timeoutUnknownCells": report["timeoutUnknownCells"],
            "unknownOutcomeRetainedMicroUsd": snap["unknownOutcomeRetainedMicroUsd"],
            "committedMicroUsd": snap["committedMicroUsd"],
            "remainingMicroUsd": snap["remainingMicroUsd"],
        }


def scenario_07_duplicate_result_delivery(
    dataset_root: Path, work_dir: Path, tasks: list[dict[str, Any]]
) -> dict[str, Any]:
    print("[7/10] Scenario 7: Duplicate delivery -> idempotency cache + TS scorer deduplication...")
    out_dir = work_dir / "scen07/output"
    models = ["mock-alpha:meridian-fast-v1"]
    base_shards = shards_for(tasks, models)
    dup_shards = [f"{s}__dup" for s in base_shards[:3]]
    all_shards = base_shards + dup_shards  # 10 deliveries for 7 unique cells

    with BrokerHandle(dataset_root, out_dir, work_dir / "scen07/etl.db") as broker:
        inp = write_json(
            work_dir / "scen07/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen07-dup-delivery",
                "models": models,
            },
        )
        run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "run",
                "--workflow-def",
                "workflow.json",
                "--handlers",
                "handlers.json",
                "--db",
                str(work_dir / "scen07/state.db"),
                "--input",
                str(inp),
                "--shards",
                ",".join(all_shards),
                "--json",
            ]
        )

        _, stats = http_json(f"{broker.url}/v1/llm/stats")
        _, snap = http_json(f"{broker.url}/v1/budget/snapshot")
        report = json.loads((out_dir / "model-evaluation-report.json").read_text())
        assert stats["totalFreshCalls"] == 7, f"expected 7 fresh calls, got {stats}"
        assert stats["totalIdempotencyCacheHits"] == 3, f"expected 3 cache hits, got {stats}"
        assert snap["totalOperations"] == 7, f"expected 7 budget ops, got {snap}"
        assert report["totalCells"] == 7
        assert report["completedCells"] == 7
        assert report["duplicatesDeduplicated"] == 3
        cert = verify_model_eval(dataset_root, out_dir)
        return {
            "passed": True,
            "deliveredShards": len(all_shards),
            "freshLlmCalls": stats["totalFreshCalls"],
            "idempotencyCacheHits": stats["totalIdempotencyCacheHits"],
            "uniqueReportCells": report["totalCells"],
            "duplicatesDeduplicated": report["duplicatesDeduplicated"],
            "certPassed": cert["passed"],
        }


def scenario_08_worker_crash_after_provider_and_sqlite_recovery(
    dataset_root: Path, work_dir: Path, tasks: list[dict[str, Any]]
) -> dict[str, Any]:
    print("[8/10] Scenario 8: Worker failure after provider response + edge recover --db...")
    out_dir = work_dir / "scen08/output"
    db_path = work_dir / "scen08/recovery.db"
    models = ["mock-alpha:meridian-fast-v1"]
    shards = shards_for(tasks, models)
    crash_shard = shards[3]  # 4th shard (EVAL-SUM-04__mock-alpha__meridian-fast-v1)

    with BrokerHandle(dataset_root, out_dir, work_dir / "scen08/etl.db") as broker:
        inp = write_json(
            work_dir / "scen08/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen08-crash-recovery",
                "models": models,
                "failAfterProviderResponseOnEpoch1Shard": crash_shard,
            },
        )
        # Phase A: Run until simulated worker crash AFTER provider response on shard 4
        crash_proc = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "run",
                "--workflow-def",
                "workflow.json",
                "--handlers",
                "handlers.json",
                "--db",
                str(db_path),
                "--input",
                str(inp),
                "--shards",
                ",".join(shards),
                "--json",
            ],
            check=False,
        )
        assert crash_proc.returncode != 0, "expected initial edge run to fail on simulated crash"

        _, stats_before = http_json(f"{broker.url}/v1/llm/stats")
        assert stats_before["totalFreshCalls"] == 4, (
            f"expected 4 fresh calls before crash (shards 0..3), got {stats_before}"
        )

        # Verify SQLite durable checkpoint state prior to recovery
        conn = sqlite3.connect(str(db_path))
        task_statuses = [
            row[0] for row in conn.execute("SELECT task_status FROM rippflow_tasks").fetchall()
        ]
        conn.close()
        assert task_statuses == ["processing"], f"expected processing task, got {task_statuses}"

        # Phase B: Real SQLite crash recovery via `rippflow edge recover --db`
        rec_proc = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "recover",
                "--workflow-def",
                "workflow.json",
                "--handlers",
                "handlers.json",
                "--db",
                str(db_path),
                "--tenant",
                "edge-local",
                "--json",
            ]
        )
        rec_summary = json.loads(rec_proc.stdout)
        assert rec_summary["recoveredTasksCount"] == 1
        assert len(rec_summary["reports"]) == 1
        resumed_rep = rec_summary["reports"][0]
        assert resumed_rep["resumed"] is True
        assert resumed_rep["status"] == "completed"

        _, stats_after = http_json(f"{broker.url}/v1/llm/stats")
        assert stats_after["totalFreshCalls"] == 7, (
            f"expected strictly 7 total fresh LLM calls across crash+recovery, got {stats_after}"
        )
        assert stats_after["totalIdempotencyCacheHits"] == 1, (
            f"expected shard '{crash_shard}' to hit LLM idempotency cache on recovery, got {stats_after}"
        )

        report = json.loads((out_dir / "model-evaluation-report.json").read_text())
        assert report["completedCells"] == 7
        cert = verify_model_eval(dataset_root, out_dir)
        return {
            "passed": True,
            "crashShard": crash_shard,
            "freshCallsBeforeCrash": stats_before["totalFreshCalls"],
            "freshCallsAfterRecovery": stats_after["totalFreshCalls"],
            "recoveryCacheHits": stats_after["totalIdempotencyCacheHits"],
            "recoveredTasks": rec_summary["recoveredTasksCount"],
            "certPassed": cert["passed"],
        }


def scenario_09_selective_rerun_failed_evaluations(
    dataset_root: Path, work_dir: Path, tasks: list[dict[str, Any]]
) -> dict[str, Any]:
    print("[9/10] Scenario 9: Selective rerun of failed cells -> clean merged updated report...")
    out_dir = work_dir / "scen09/output"
    models = ["mock-beta:meridian-pro-v2"]
    shards = shards_for(tasks, models)
    run_id = "scen09-selective-rerun"

    with BrokerHandle(dataset_root, out_dir, work_dir / "scen09/etl.db") as broker:
        # Inject timeout on 2 cells for initial run
        http_json(
            f"{broker.url}/v1/faults/add",
            method="POST",
            payload={
                "ruleId": "scen09-fail-two",
                "boundary": "during_guest",
                "targetPattern": "mock-beta:meridian-pro-v2:model_eval",
                "triggerHits": [2, 5],
                "action": "timeout_unknown_outcome",
            },
        )
        inp1 = write_json(
            work_dir / "scen09/input-pass1.json",
            {
                "brokerUrl": broker.url,
                "runId": run_id,
                "models": models,
                "disableFallback": True,
            },
        )
        run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "run",
                "--workflow-def",
                "workflow.json",
                "--handlers",
                "handlers.json",
                "--db",
                str(work_dir / "scen09/pass1.db"),
                "--input",
                str(inp1),
                "--shards",
                ",".join(shards),
                "--json",
            ]
        )

        report1 = json.loads((out_dir / "model-evaluation-report.json").read_text())
        assert report1["completedCells"] == 5
        assert report1["timeoutUnknownCells"] == 2
        assert report1["partialReport"] is True
        failed_shards = [
            r["cellId"] for r in report1["results"] if r["status"] != "completed"
        ]
        assert len(failed_shards) == 2

        _, stats_pass1 = http_json(f"{broker.url}/v1/llm/stats")
        assert stats_pass1["totalFreshCalls"] == 5

        # Clear fault and selectively rerun ONLY the 2 failed shards under the SAME runId!
        http_json(f"{broker.url}/v1/faults/clear", method="POST", payload={})
        inp2 = write_json(
            work_dir / "scen09/input-pass2.json",
            {
                "brokerUrl": broker.url,
                "runId": run_id,
                "models": models,
                "disableFallback": True,
                "rerunSuffix": "rerun-1",
            },
        )
        run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "run",
                "--workflow-def",
                "workflow.json",
                "--handlers",
                "handlers.json",
                "--db",
                str(work_dir / "scen09/pass2.db"),
                "--input",
                str(inp2),
                "--shards",
                ",".join(failed_shards),
                "--json",
            ]
        )

        _, stats_pass2 = http_json(f"{broker.url}/v1/llm/stats")
        assert stats_pass2["totalFreshCalls"] == 7, (
            f"expected only 2 selective rerun LLM calls (total 7), got {stats_pass2}"
        )

        report2 = json.loads((out_dir / "model-evaluation-report.json").read_text())
        assert report2["totalCells"] == 7
        assert report2["completedCells"] == 7
        assert report2["timeoutUnknownCells"] == 0
        assert report2["partialReport"] is False
        cert = verify_model_eval(dataset_root, out_dir)
        return {
            "passed": True,
            "initialCompleted": report1["completedCells"],
            "selectivelyRerunShards": failed_shards,
            "finalCompleted": report2["completedCells"],
            "totalFreshLlmCalls": stats_pass2["totalFreshCalls"],
            "certPassed": cert["passed"],
        }


def scenario_10_live_provider_fails_closed(
    dataset_root: Path, work_dir: Path, tasks: list[dict[str, Any]]
) -> dict[str, Any]:
    print("[10/10] Scenario 10: Real live provider fails closed without explicit opt-in & spend cap...")
    out_dir = work_dir / "scen10/output"
    shard = f"{tasks[0]['taskId']}__openai__gpt-4o-mini"

    with BrokerHandle(dataset_root, out_dir, work_dir / "scen10/etl.db") as broker:
        # 10a: Live provider requested without opt-in -> LIVE_LLM_DISABLED
        inp_a = write_json(
            work_dir / "scen10/input-a.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen10-live-disabled",
                "providerExecutionMode": "live_openai_compatible",
                "models": ["openai:gpt-4o-mini"],
            },
        )
        proc_a = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "dev",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(inp_a),
                "--shards",
                shard,
            ],
            check=False,
        )
        assert proc_a.returncode != 0
        combined_a = proc_a.stdout + proc_a.stderr
        assert "LIVE_LLM_DISABLED" in combined_a, f"expected LIVE_LLM_DISABLED:\n{combined_a}"

        # 10b: Opt-in set without positive spending limit -> LIVE_LLM_BUDGET_REQUIRED
        inp_b = write_json(
            work_dir / "scen10/input-b.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen10-live-no-budget",
                "providerExecutionMode": "live_openai_compatible",
                "models": ["openai:gpt-4o-mini"],
                "allowLiveLlm": True,
                "maxSpendUsd": 0,
            },
        )
        proc_b = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "dev",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(inp_b),
                "--shards",
                shard,
            ],
            check=False,
        )
        assert proc_b.returncode != 0
        combined_b = proc_b.stdout + proc_b.stderr
        assert "LIVE_LLM_BUDGET_REQUIRED" in combined_b, (
            f"expected LIVE_LLM_BUDGET_REQUIRED:\n{combined_b}"
        )

        # 10c: Both set inside local wasm-micro sandbox -> LIVE_LLM_HOST_CAPABILITY_DENIED
        inp_c = write_json(
            work_dir / "scen10/input-c.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen10-live-sandbox-denied",
                "providerExecutionMode": "live_openai_compatible",
                "models": ["openai:gpt-4o-mini"],
                "allowLiveLlm": True,
                "maxSpendUsd": 5.0,
            },
        )
        proc_c = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "dev",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(inp_c),
                "--shards",
                shard,
            ],
            check=False,
        )
        assert proc_c.returncode != 0
        combined_c = proc_c.stdout + proc_c.stderr
        assert "LIVE_LLM_HOST_CAPABILITY_DENIED" in combined_c, (
            f"expected LIVE_LLM_HOST_CAPABILITY_DENIED:\n{combined_c}"
        )

        # 10d: Disallowed external host directly blocked by Wasmtime capability allowlist
        inp_d = write_json(
            work_dir / "scen10/input-d.json",
            {
                "brokerUrl": "https://api.openai.com",
                "runId": "scen10-host-denied",
                "models": ["mock-alpha:meridian-fast-v1"],
            },
        )
        proc_d = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "dev",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(inp_d),
                "--shards",
                f"{tasks[0]['taskId']}__mock-alpha__meridian-fast-v1",
            ],
            check=False,
        )
        assert proc_d.returncode != 0
        combined_d = proc_d.stdout + proc_d.stderr
        assert "allowlist" in combined_d.lower() or "capability" in combined_d.lower(), (
            f"expected host capability denial:\n{combined_d}"
        )

        # Confirm zero LLM calls reached broker across all 4 fail-closed checks
        _, stats = http_json(f"{broker.url}/v1/llm/stats")
        assert stats["totalFreshCalls"] == 0

        return {
            "passed": True,
            "liveDisabledRejected": True,
            "liveZeroBudgetRejected": True,
            "liveLocalSandboxRejected": True,
            "disallowedExternalHostRejected": True,
            "brokerLlmCallsMade": stats["totalFreshCalls"],
        }


def main() -> int:
    for binary in (RIPPFLOW_BIN, MERIDIAN_GEN_BIN, RF_BROKER_BIN, RF_CERT_HARNESS_BIN):
        if not binary.is_file():
            raise FileNotFoundError(f"Required binary missing: {binary}")

    preflight = check_preflight_validations()

    scratch_root = Path(tempfile.mkdtemp(prefix="rf-model-eval-scenarios-"))
    try:
        dataset_root = scratch_root / "dataset"
        run_cmd(
            [
                str(MERIDIAN_GEN_BIN),
                "generate",
                "--profile",
                "smoke",
                "--domains",
                "eval",
                "--out",
                str(dataset_root),
            ]
        )
        tasks = load_eval_tasks(dataset_root)
        assert len(tasks) == 7, f"expected 7 evaluation tasks, got {len(tasks)}"

        results = {
            "app": "ai/model-evaluation",
            "preflight": preflight,
            "scenarios": {
                "01_multi_provider_all_7_categories": scenario_01_multi_provider_all_7_categories(
                    dataset_root, scratch_root, tasks
                ),
                "02_provider_throttling_429": scenario_02_provider_throttling_429(
                    dataset_root, scratch_root, tasks
                ),
                "03_provider_outage_503_fallback": scenario_03_provider_outage_503_fallback(
                    dataset_root, scratch_root, tasks
                ),
                "04_concurrent_budget_contention": scenario_04_concurrent_budget_contention(
                    dataset_root, scratch_root, tasks
                ),
                "05_budget_exhaustion_partial_results": scenario_05_budget_exhaustion_partial_results(
                    dataset_root, scratch_root, tasks
                ),
                "06_post_submission_timeout_retention": scenario_06_post_submission_timeout_conservative_retention(
                    dataset_root, scratch_root, tasks
                ),
                "07_duplicate_result_delivery": scenario_07_duplicate_result_delivery(
                    dataset_root, scratch_root, tasks
                ),
                "08_worker_crash_after_provider_and_recovery": scenario_08_worker_crash_after_provider_and_sqlite_recovery(
                    dataset_root, scratch_root, tasks
                ),
                "09_selective_rerun_failed_evaluations": scenario_09_selective_rerun_failed_evaluations(
                    dataset_root, scratch_root, tasks
                ),
                "10_live_provider_fails_closed": scenario_10_live_provider_fails_closed(
                    dataset_root, scratch_root, tasks
                ),
            },
        }
        assert all(v["passed"] for v in results["scenarios"].values())
        print("\n=== ALL 10 SCENARIOS PASSED ===")
        print(json.dumps(results, indent=2))
        return 0
    finally:
        shutil.rmtree(scratch_root, ignore_errors=True)
        shutil.rmtree(APP_DIR / ".outputs", ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
