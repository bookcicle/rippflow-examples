#!/usr/bin/env python3
"""End-to-end certification and failure-injection suite for Reference App 01:
Autonomous Software Engineering Agent (`ai/software-engineering-agent`).

Validates:
  0. CLI & WASM manifest validation (`validate`, `controls validate`,
     `controls evaluate --dry-run`, `edge validate`, `doctor --handlers`,
     `wasm validate`, pinned `wasmSha256`)
  1. Happy path: plan -> patch -> unittest -> code review -> authenticated
     `async_tool` human approval callback -> finalize -> `rf-cert-harness verify-swe`
  2. Test failure followed by agent self-correction (`rerun_phase` rework loop)
  3. LLM provider HTTP 429 rate-limit fault injection -> Rippflow retry -> recovery
  4. Hard budget exhaustion -> fail-closed `BUDGET_EXHAUSTED`, zero ceiling overshoot
  5. Worker termination after a completed LLM call -> `edge recover --db` proves
     `swe_plan` hits `totalIdempotencyCacheHits` and is NOT repeated as a fresh call
  6. Runtime restart during approval wait -> `edge recover --db` restores 4 SQLite
     checkpoints and finishes `finalize-after-approval` with zero repeated LLM calls
  7. Duplicate approval callbacks at BOTH `rf-broker /v1/approvals/submit` AND
     Rippflow's native `local_async` HMAC callback ingress (duplicate 200,
     mutated replay 409, forged token 403, zero duplicate business outcome)
  8. Explicit cancellation: (a) rejected/cancelled approval decision AND
     (b) live SIGTERM cancellation while suspended at `human-approval-gate`
  9. Unauthorized tool operation rejection (403 `UNAUTHORIZED_TOOL_OPERATION`):
     (a) disallowed test tool `rm_rf_shell`,
     (b) path traversal inspect `../../etc/passwd`,
     (c) disallowed patch target outside `src/`/`tests/` (`README.md`)
"""

from __future__ import annotations

import hashlib
import http.client
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import urllib.parse
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple


APP_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = APP_DIR.parent.parent
WORKTREE_ROOT = REPO_ROOT.parent

RIPPFLOW_BIN = Path(
    os.environ.get(
        "RIPPFLOW_BIN",
        str(WORKTREE_ROOT / "rippflow-cli/target/release/rippflow"),
    )
)
SHARED_BIN_DIR = REPO_ROOT / "shared/target/release"
MERIDIAN_GEN_BIN = SHARED_BIN_DIR / "meridian-gen"
RF_BROKER_BIN = SHARED_BIN_DIR / "rf-broker"
RF_LLM_WORKER_BIN = SHARED_BIN_DIR / "rf-llm-worker"
RF_CERT_HARNESS_BIN = SHARED_BIN_DIR / "rf-cert-harness"


def run_cmd(
    cmd: List[str],
    cwd: Optional[Path] = None,
    timeout: float = 60.0,
    check: bool = False,
    env: Optional[Dict[str, str]] = None,
) -> subprocess.CompletedProcess[str]:
    merged_env = os.environ.copy()
    if env:
        merged_env.update(env)
    proc = subprocess.run(
        cmd,
        cwd=str(cwd or APP_DIR),
        capture_output=True,
        text=True,
        timeout=timeout,
        env=merged_env,
    )
    if check and proc.returncode != 0:
        raise AssertionError(
            f"Command failed (rc={proc.returncode}): {' '.join(cmd)}\n"
            f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return proc


def http_json(
    method: str,
    url: str,
    body: Optional[Dict[str, Any]] = None,
    timeout: float = 5.0,
) -> Tuple[int, Dict[str, Any]]:
    parsed = urllib.parse.urlsplit(url)
    host = parsed.hostname or "127.0.0.1"
    port = parsed.port or 80
    target = parsed.path or "/"
    if parsed.query:
        target = f"{target}?{parsed.query}"

    payload = b""
    headers = {"Connection": "close"}
    if body is not None:
        payload = json.dumps(body, separators=(",", ":")).encode("utf-8")
        headers["Content-Type"] = "application/json"
        headers["Content-Length"] = str(len(payload))

    conn = http.client.HTTPConnection(host, port, timeout=timeout)
    try:
        conn.request(method, target, body=payload if body is not None else None, headers=headers)
        resp = conn.getresponse()
        raw = resp.read()
        data = json.loads(raw.decode("utf-8")) if raw else {}
        return resp.status, data
    finally:
        conn.close()


class BrokerHandle:
    def __init__(
        self,
        dataset_root: Path,
        scratch: Path,
        budget_micro_usd: int = 5_000_000,
        budget_tokens: int = 1_000_000,
    ) -> None:
        self.scratch = scratch
        self.output_root = scratch / "output"
        self.workspace_dir = scratch / "swe-workspace"
        self.etl_db = scratch / "etl.sqlite"
        self.addr_file = scratch / "broker.addr"
        self.output_root.mkdir(parents=True, exist_ok=True)
        self.dataset_root = dataset_root
        self.budget_micro_usd = budget_micro_usd
        self.budget_tokens = budget_tokens
        self.proc: Optional[subprocess.Popen[str]] = None
        self.base_url: str = ""

    def __enter__(self) -> "BrokerHandle":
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
            "--swe-workspace",
            str(self.workspace_dir),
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
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            if self.addr_file.is_file():
                url = self.addr_file.read_text(encoding="utf-8").strip()
                if url:
                    self.base_url = url
                    code, health = http_json("GET", f"{url}/health")
                    if code == 200 and health.get("ok"):
                        return self
            if self.proc.poll() is not None:
                out, err = self.proc.communicate()
                raise RuntimeError(f"rf-broker exited early: {out}\n{err}")
            time.sleep(0.03)
        raise RuntimeError("timed out waiting for rf-broker startup")

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if self.proc is not None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=3.0)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=3.0)


class MockLlmWorkerHandle:
    """Starts a fast deterministic mock `rf-llm-worker --mode mock` for canonical `workflow.yaml` runs."""

    def __init__(self, scratch: Path, budget_micro_usd: int = 5_000_000, budget_tokens: int = 1_000_000) -> None:
        self.scratch = scratch
        self.jobs_db = scratch / "llm-worker-jobs.sqlite"
        self.addr_file = scratch / "llm-worker.addr"
        self.budget_micro_usd = budget_micro_usd
        self.budget_tokens = budget_tokens
        self.proc: Optional[subprocess.Popen[str]] = None
        self.base_url: str = ""

    def __enter__(self) -> "MockLlmWorkerHandle":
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
            "--budget-tokens",
            str(self.budget_tokens),
            "--addr-file",
            str(self.addr_file),
        ]
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=clean_env
        )
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            if self.addr_file.is_file():
                url = self.addr_file.read_text(encoding="utf-8").strip()
                if url:
                    self.base_url = url
                    code, health = http_json("GET", f"{url}/health")
                    if code == 200 and health.get("ok") and health.get("mode") == "mock":
                        return self
            if self.proc.poll() is not None:
                out, err = self.proc.communicate()
                raise RuntimeError(f"rf-llm-worker exited early: {out}\n{err}")
            time.sleep(0.03)
        raise RuntimeError("timed out waiting for rf-llm-worker startup")

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if self.proc is not None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=3.0)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=3.0)

    def env(self) -> Dict[str, str]:
        e = os.environ.copy()
        e["RF_MOCK_LLM_WORKER_URL"] = self.base_url
        return e


def wait_for_file(path: Path, timeout: float = 20.0, proc: Optional[subprocess.Popen[str]] = None) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.is_file():
            return
        if proc is not None and proc.poll() is not None:
            out, err = proc.communicate()
            raise AssertionError(
                f"Process exited early (rc={proc.returncode}) before '{path.name}' appeared\n"
                f"STDOUT:\n{out}\nSTDERR:\n{err}"
            )
        time.sleep(0.05)
    raise AssertionError(f"Timed out waiting for file '{path}'")


def verify_swe_independent(workspace: Path, output: Path) -> Dict[str, Any]:
    proc = run_cmd(
        [
            str(RF_CERT_HARNESS_BIN),
            "verify-swe",
            "--workspace",
            str(workspace),
            "--output",
            str(output),
        ],
        check=True,
    )
    res = json.loads(proc.stdout)
    assert res["passed"] is True, f"rf-cert-harness verify-swe failed: {res}"
    return res


def validate_artifacts_and_manifests() -> Dict[str, Any]:
    wasm_path = APP_DIR / "dist/handler.wasm"
    assert wasm_path.is_file(), f"missing compiled WASM artifact at {wasm_path}"
    actual_sha = hashlib.sha256(wasm_path.read_bytes()).hexdigest()
    size_bytes = wasm_path.stat().st_size

    handlers_data = json.loads((APP_DIR / "handlers.json").read_text(encoding="utf-8"))
    pinned_sha = handlers_data["handlers"]["swe-agent-wasm"]["wasmSha256"]
    assert pinned_sha == actual_sha, f"pinned wasmSha256 {pinned_sha} != actual {actual_sha}"
    live_handlers = json.loads((APP_DIR / "handlers.local-live.json").read_text(encoding="utf-8"))
    assert live_handlers["handlers"]["swe-agent-wasm"]["wasmSha256"] == actual_sha

    v_yaml = json.loads(
        run_cmd([str(RIPPFLOW_BIN), "validate", "workflow.yaml", "--json"], check=True).stdout
    )
    assert v_yaml["ok"] is True and v_yaml["phases"] == 9

    v_json = json.loads(
        run_cmd([str(RIPPFLOW_BIN), "validate", "workflow.json", "--json"], check=True).stdout
    )
    assert v_json["ok"] is True and v_json["phases"] == 6

    c_val = json.loads(
        run_cmd([str(RIPPFLOW_BIN), "controls", "validate", "workflow.yaml", "--json"], check=True).stdout
    )
    assert c_val["ok"] is True
    assert c_val["hasControls"] is True
    assert c_val["hasAsyncTools"] is True
    for async_phase in ("llm-plan", "llm-patch", "llm-review", "human-approval-gate"):
        assert async_phase in c_val["asyncPhases"], f"missing {async_phase} in {c_val['asyncPhases']}"

    c_eval = json.loads(
        run_cmd(
            [str(RIPPFLOW_BIN), "controls", "evaluate", "--dry-run", "workflow.yaml", "--json"],
            check=True,
        ).stdout
    )
    assert c_eval["ok"] is True
    assert c_eval["admissionDecision"]["decision"] == "ALLOW"

    e_val = json.loads(
        run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "validate",
                "--workflow-def",
                "workflow.edge.json",
                "--handlers",
                "handlers.json",
                "--json",
            ],
            check=True,
        ).stdout
    )
    assert e_val["valid"] is True and e_val["phasesCount"] == 5

    doc = run_cmd([str(RIPPFLOW_BIN), "doctor", "--handlers", "handlers.json"], check=True)
    doc_out = doc.stdout + doc.stderr
    assert (
        "swe-agent-wasm" in doc_out
        and "swe-approval-gate" in doc_out
        and "llm_inference" in doc_out
    ), f"unexpected doctor output: {doc_out}"

    w_val = json.loads(
        run_cmd([str(RIPPFLOW_BIN), "wasm", "validate", "dist/handler.wasm", "--json"], check=True).stdout
    )
    assert w_val["ok"] is True
    assert w_val["sha256"] == actual_sha
    assert w_val["abiVersion"] == "rippflow:handler@1.0.0"

    return {
        "wasmSha256": actual_sha,
        "wasmSizeBytes": size_bytes,
        "wasmCompileLatencyUs": w_val["compileLatencyUs"],
        "controlsPolicyDigest": c_val["policyDigest"],
    }


def scenario_1_happy_path(dataset_root: Path, root_tmp: Path) -> Dict[str, Any]:
    scratch = root_tmp / "s1-happy-path"
    with BrokerHandle(dataset_root, scratch) as broker, MockLlmWorkerHandle(scratch) as worker:
        in_file = scratch / "input.json"
        report_file = scratch / "report.json"
        in_file.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": "swe-s1-001",
                    "provider": "mock-alpha",
                    "model": "meridian-fast-v1",
                    "approvalGateId": "gate-s1-001",
                }
            ),
            encoding="utf-8",
        )

        t0 = time.perf_counter()
        proc = subprocess.Popen(
            [
                str(RIPPFLOW_BIN),
                "run",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(in_file),
                "--report",
                str(report_file),
                "--timeout-seconds",
                "60",
                "--json",
            ],
            cwd=str(APP_DIR),
            env=worker.env(),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

        # Wait until draft code review is produced and workflow suspends at human-approval-gate
        wait_for_file(broker.output_root / "swe-review-draft.json", timeout=20.0, proc=proc)
        assert not (broker.output_root / "swe-final-package.json").exists(), (
            "swe-final-package.json must not exist before human approval"
        )

        code, sub = http_json(
            "POST",
            f"{broker.base_url}/v1/approvals/submit",
            {
                "gateId": "gate-s1-001",
                "decision": "approved",
                "actor": "staff-engineer-01",
                "callbackId": "cb-s1-001",
                "payload": {"comment": "LGTM — minimal cryogenic clamp fix verified"},
            },
        )
        assert code == 200 and sub["duplicateCallback"] is False

        stdout, stderr = proc.communicate(timeout=30.0)
        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        assert proc.returncode == 0, f"Scenario 1 failed:\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}"

        report_text = report_file.read_text(encoding="utf-8")
        assert "rfacb_v1_" not in report_text, "raw callback token must never leak into run report"
        report = json.loads(report_text)
        assert report["status"] == "completed"
        suspended_events = [
            e for e in report["events"] if e.get("event") == "async_tool_suspended"
        ]
        assert len(suspended_events) == 4, f"expected 4 async suspensions (3 LLM + 1 approval), got {len(suspended_events)}"
        assert all(e.get("workerCapacityReleased") is True for e in suspended_events)

        cert = verify_swe_independent(broker.workspace_dir, broker.output_root)
        _, worker_stats = http_json("GET", f"{worker.base_url}/v1/worker/stats")
        assert worker_stats["providerSubmissions"] == 3, f"expected 3 async LLM jobs, got {worker_stats}"
        assert worker_stats["mode"] == "mock"

        return {
            "passed": True,
            "elapsedMs": elapsed_ms,
            "invocations": report["invocations"],
            "llmFreshCalls": worker_stats["providerSubmissions"],
            "asyncSuspensions": len(suspended_events),
            "verifierChecks": cert["checks"],
        }


def scenario_2_self_correction_rework_loop(dataset_root: Path, root_tmp: Path) -> Dict[str, Any]:
    scratch = root_tmp / "s2-self-correction"
    with BrokerHandle(dataset_root, scratch) as broker, MockLlmWorkerHandle(scratch) as worker:
        in_file = scratch / "input.json"
        report_file = scratch / "report.json"
        in_file.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": "swe-s2-rework",
                    "provider": "mock-alpha",
                    "model": "meridian-fast-v1",
                    "simulatePartialFirstAttempt": True,
                    "approvalGateId": "gate-s2-rework",
                }
            ),
            encoding="utf-8",
        )

        proc = subprocess.Popen(
            [
                str(RIPPFLOW_BIN),
                "run",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(in_file),
                "--report",
                str(report_file),
                "--timeout-seconds",
                "60",
                "--json",
            ],
            cwd=str(APP_DIR),
            env=worker.env(),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

        wait_for_file(broker.output_root / "swe-review-draft.json", timeout=20.0, proc=proc)
        code, _ = http_json(
            "POST",
            f"{broker.base_url}/v1/approvals/submit",
            {
                "gateId": "gate-s2-rework",
                "decision": "approved",
                "actor": "staff-engineer-02",
                "callbackId": "cb-s2-001",
            },
        )
        assert code == 200
        stdout, stderr = proc.communicate(timeout=30.0)
        assert proc.returncode == 0, f"Scenario 2 failed:\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}"

        report = json.loads(report_file.read_text(encoding="utf-8"))
        assert report["status"] == "completed"
        timeline = report["phaseTimeline"]
        test_runs = [t for t in timeline if t["phase"] == "apply-and-test"]
        patch_runs = [t for t in timeline if t["phase"] == "prepare-patch"]
        assert len(patch_runs) == 2, f"expected 2 patch iterations, got {len(patch_runs)}"
        assert [t["outcome"] for t in test_runs] == ["rework", "completed"], (
            f"expected ['rework', 'completed'] test outcomes, got {test_runs}"
        )
        assert [t["loopCount"] for t in patch_runs] == [0, 1]

        _, worker_stats = http_json("GET", f"{worker.base_url}/v1/worker/stats")
        assert worker_stats["providerSubmissions"] == 4  # plan + patch(iter0) + patch(iter1) + review

        cert = verify_swe_independent(broker.workspace_dir, broker.output_root)
        return {
            "passed": True,
            "patchIterations": len(patch_runs),
            "testOutcomes": [t["outcome"] for t in test_runs],
            "llmFreshCalls": worker_stats["providerSubmissions"],
            "independentVerifyPassed": cert["passed"],
        }


def scenario_3_rate_limit_retry(dataset_root: Path, root_tmp: Path) -> Dict[str, Any]:
    scratch = root_tmp / "s3-rate-limit"
    with BrokerHandle(dataset_root, scratch) as broker:
        code, resp = http_json(
            "POST",
            f"{broker.base_url}/v1/faults/add",
            {
                "ruleId": "scen3-patch-429",
                "boundary": "during_guest",
                "targetPattern": "mock-alpha:meridian-fast-v1:swe_patch",
                "triggerHits": [1],
                "action": {"http429_rate_limit": {"retry_after_ms": 50}},
            },
        )
        assert code == 200 and resp.get("ok") is True, f"fault add failed: {code} {resp}"

        in_file = scratch / "input.json"
        report_file = scratch / "report.json"
        in_file.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": "swe-s3-429",
                    "provider": "mock-alpha",
                    "model": "meridian-fast-v1",
                    "approvalGateId": "gate-s3-429",
                }
            ),
            encoding="utf-8",
        )

        proc = subprocess.Popen(
            [
                str(RIPPFLOW_BIN),
                "run",
                "workflow.json",
                "--handlers",
                "handlers.json",
                "--input",
                str(in_file),
                "--report",
                str(report_file),
                "--timeout-seconds",
                "60",
                "--json",
            ],
            cwd=str(APP_DIR),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

        wait_for_file(broker.output_root / "swe-review-draft.json", timeout=20.0, proc=proc)
        code, _ = http_json(
            "POST",
            f"{broker.base_url}/v1/approvals/submit",
            {
                "gateId": "gate-s3-429",
                "decision": "approved",
                "actor": "staff-engineer-03",
                "callbackId": "cb-s3-001",
            },
        )
        assert code == 200
        stdout, stderr = proc.communicate(timeout=30.0)
        assert proc.returncode == 0, f"Scenario 3 failed:\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}"

        report = json.loads(report_file.read_text(encoding="utf-8"))
        assert report["status"] == "completed"
        retry_events = [
            e
            for e in report["events"]
            if e.get("event") == "handler_attempt_failed" and e.get("retryScheduled") is True
        ]
        assert len(retry_events) == 1, f"expected 1 scheduled retry event, got {retry_events}"
        assert retry_events[0]["phase"] == "generate-and-patch"

        _, fault_events = http_json("GET", f"{broker.base_url}/v1/faults/events")
        assert len(fault_events["events"]) == 1
        assert fault_events["events"][0]["ruleId"] == "scen3-patch-429"

        _, budget_snap = http_json("GET", f"{broker.base_url}/v1/budget/snapshot")
        assert budget_snap["deniedAdmissions"] == 0
        assert budget_snap["outstandingReservedMicroUsd"] == 0

        cert = verify_swe_independent(broker.workspace_dir, broker.output_root)
        return {
            "passed": True,
            "firedFaults": len(fault_events["events"]),
            "retriesScheduled": len(retry_events),
            "budgetCommittedMicroUsd": budget_snap["committedMicroUsd"],
            "independentVerifyPassed": cert["passed"],
        }


def scenario_4_budget_exhaustion(dataset_root: Path, root_tmp: Path) -> Dict[str, Any]:
    scratch = root_tmp / "s4-budget-exhaustion"
    # Tight budget (250 micro-USD): admits swe_plan (~200 est / ~70 actual), then denies swe_patch (~296 est)
    with BrokerHandle(dataset_root, scratch, budget_micro_usd=250, budget_tokens=10_000) as broker:
        in_file = scratch / "input.json"
        report_file = scratch / "report.json"
        in_file.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": "swe-s4-budget",
                    "provider": "mock-alpha",
                    "model": "meridian-fast-v1",
                    "approvalGateId": "gate-s4-budget",
                }
            ),
            encoding="utf-8",
        )

        proc = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "run",
                "workflow.json",
                "--handlers",
                "handlers.json",
                "--input",
                str(in_file),
                "--report",
                str(report_file),
                "--timeout-seconds",
                "30",
                "--json",
            ]
        )
        assert proc.returncode != 0, "Scenario 4 must fail closed on BUDGET_EXHAUSTED"
        combined = proc.stdout + proc.stderr + (
            report_file.read_text(encoding="utf-8") if report_file.is_file() else ""
        )
        assert "BUDGET_EXHAUSTED" in combined, f"expected BUDGET_EXHAUSTED in failure: {combined}"
        assert not (broker.output_root / "swe-final-package.json").exists()

        _, snap = http_json("GET", f"{broker.base_url}/v1/budget/snapshot")
        encumbered = (
            snap["committedMicroUsd"]
            + snap["outstandingReservedMicroUsd"]
            + snap["unknownOutcomeRetainedMicroUsd"]
        )
        assert snap["committedMicroUsd"] > 0, (
            f"expected swe_plan spend committed prior to swe_patch denial: {snap}"
        )
        assert snap["deniedAdmissions"] >= 1
        assert encumbered <= snap["maxAuthorizedMicroUsd"], (
            f"budget ceiling overshot: {encumbered} > {snap['maxAuthorizedMicroUsd']}"
        )

        return {
            "passed": True,
            "deniedAdmissions": snap["deniedAdmissions"],
            "committedMicroUsd": snap["committedMicroUsd"],
            "encumberedMicroUsd": encumbered,
            "maxAuthorizedMicroUsd": snap["maxAuthorizedMicroUsd"],
            "finalPackageCreated": False,
        }


def scenario_5_crash_after_completed_llm_call(dataset_root: Path, root_tmp: Path) -> Dict[str, Any]:
    scratch = root_tmp / "s5-crash-after-llm"
    with BrokerHandle(dataset_root, scratch) as broker:
        # Pre-submit human approval so edge recover advances all the way through finalization
        code, _ = http_json(
            "POST",
            f"{broker.base_url}/v1/approvals/submit",
            {
                "gateId": "gate-s5-crash",
                "decision": "approved",
                "actor": "staff-engineer-05",
                "callbackId": "cb-s5-001",
            },
        )
        assert code == 200

        edge_db = scratch / "edge.sqlite"
        in_file = scratch / "input.json"
        in_file.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": "swe-s5-crash",
                    "provider": "mock-alpha",
                    "model": "meridian-fast-v1",
                    "approvalGateId": "gate-s5-crash",
                    "crashAfterPlanLlmOnEpoch": 1,
                }
            ),
            encoding="utf-8",
        )

        # Phase 5a: Worker terminates AFTER swe_plan LLM request succeeded and BEFORE SQLite checkpoint
        first = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "run",
                "--workflow-def",
                "workflow.edge.json",
                "--handlers",
                "handlers.json",
                "--db",
                str(edge_db),
                "--input",
                str(in_file),
                "--json",
            ]
        )
        assert first.returncode != 0, "initial edge run should terminate after swe_plan LLM call"
        assert "WORKER_TERMINATED_AFTER_LLM_BEFORE_CHECKPOINT" in (first.stdout + first.stderr)

        _, stats_before = http_json("GET", f"{broker.base_url}/v1/llm/stats")
        assert stats_before["totalFreshCalls"] == 1
        assert stats_before["totalIdempotencyCacheHits"] == 0
        assert stats_before["recentCalls"][0]["taskDomain"] == "swe_plan"

        # Phase 5b: Edge SQLite crash recovery resumes on ownership epoch 2
        recovered = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "recover",
                "--workflow-def",
                "workflow.edge.json",
                "--handlers",
                "handlers.json",
                "--db",
                str(edge_db),
                "--tenant",
                "edge-local",
                "--json",
            ],
            check=True,
        )
        rec_json = json.loads(recovered.stdout)
        assert rec_json["recoveredTasksCount"] == 1

        _, stats_after = http_json("GET", f"{broker.base_url}/v1/llm/stats")
        plan_fresh_calls = [
            c for c in stats_after["recentCalls"] if c.get("taskDomain") == "swe_plan"
        ]
        assert len(plan_fresh_calls) == 1, (
            f"swe_plan must NOT be repeated as a fresh LLM call on recovery: {stats_after}"
        )
        assert stats_after["totalIdempotencyCacheHits"] >= 1, (
            f"expected swe_plan idempotency cache hit on recovery: {stats_after}"
        )
        assert stats_after["totalFreshCalls"] == 3  # 1 plan + 1 patch + 1 review

        cert = verify_swe_independent(broker.workspace_dir, broker.output_root)
        return {
            "passed": True,
            "recoveredTasks": rec_json["recoveredTasksCount"],
            "totalFreshCalls": stats_after["totalFreshCalls"],
            "totalIdempotencyCacheHits": stats_after["totalIdempotencyCacheHits"],
            "planFreshCalls": len(plan_fresh_calls),
            "independentVerifyPassed": cert["passed"],
        }


def scenario_6_restart_during_approval_wait(dataset_root: Path, root_tmp: Path) -> Dict[str, Any]:
    scratch = root_tmp / "s6-restart-approval"
    with BrokerHandle(dataset_root, scratch) as broker:
        edge_db = scratch / "edge.sqlite"
        in_file = scratch / "input.json"
        in_file.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": "swe-s6-restart",
                    "provider": "mock-alpha",
                    "model": "meridian-fast-v1",
                    "approvalGateId": "gate-s6-restart",
                }
            ),
            encoding="utf-8",
        )

        # Run without approval submitted -> first 4 phases checkpoint durably, finalize fails closed
        first = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "run",
                "--workflow-def",
                "workflow.edge.json",
                "--handlers",
                "handlers.json",
                "--db",
                str(edge_db),
                "--input",
                str(in_file),
                "--json",
            ]
        )
        assert first.returncode != 0
        assert "APPROVAL_REQUIRED" in (first.stdout + first.stderr)
        assert (broker.output_root / "swe-review-draft.json").is_file()
        assert not (broker.output_root / "swe-final-package.json").exists()

        _, stats_before = http_json("GET", f"{broker.base_url}/v1/llm/stats")
        assert stats_before["totalFreshCalls"] == 3

        # Approval arrives after simulated runtime restart
        code, _ = http_json(
            "POST",
            f"{broker.base_url}/v1/approvals/submit",
            {
                "gateId": "gate-s6-restart",
                "decision": "approved",
                "actor": "staff-engineer-06",
                "callbackId": "cb-s6-restart",
            },
        )
        assert code == 200

        # New runtime process recovers from SQLite checkpoints and runs ONLY finalize-after-approval
        recovered = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "edge",
                "recover",
                "--workflow-def",
                "workflow.edge.json",
                "--handlers",
                "handlers.json",
                "--db",
                str(edge_db),
                "--tenant",
                "edge-local",
                "--json",
            ],
            check=True,
        )
        rec_json = json.loads(recovered.stdout)
        assert rec_json["recoveredTasksCount"] == 1
        resumed_events = [
            e for e in rec_json["reports"][0]["events"] if e.get("event") == "workflow_resumed"
        ]
        assert resumed_events and resumed_events[0]["restoredShardCheckpoints"] == 4

        _, stats_after = http_json("GET", f"{broker.base_url}/v1/llm/stats")
        assert stats_after["totalFreshCalls"] == stats_before["totalFreshCalls"] == 3

        cert = verify_swe_independent(broker.workspace_dir, broker.output_root)
        return {
            "passed": True,
            "restoredShardCheckpoints": resumed_events[0]["restoredShardCheckpoints"],
            "llmFreshCallsBeforeRestart": stats_before["totalFreshCalls"],
            "llmFreshCallsAfterRestart": stats_after["totalFreshCalls"],
            "independentVerifyPassed": cert["passed"],
        }


def scenario_7_duplicate_approval_callbacks(dataset_root: Path, root_tmp: Path) -> Dict[str, Any]:
    scratch = root_tmp / "s7-duplicate-callbacks"
    with BrokerHandle(dataset_root, scratch) as broker:
        in_file = scratch / "input.json"
        report_file = scratch / "report.json"
        in_file.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": "swe-s7-dup",
                    "provider": "mock-alpha",
                    "model": "meridian-fast-v1",
                    "approvalGateId": "gate-s7-dup",
                    "testLocalAsyncDuplicateCallback": True,
                }
            ),
            encoding="utf-8",
        )

        proc = subprocess.Popen(
            [
                str(RIPPFLOW_BIN),
                "run",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(in_file),
                "--report",
                str(report_file),
                "--timeout-seconds",
                "60",
                "--json",
            ],
            cwd=str(APP_DIR),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

        wait_for_file(broker.output_root / "swe-review-draft.json", timeout=20.0, proc=proc)

        # 1) Submit duplicate approval callbacks to rf-broker /v1/approvals/submit
        code1, sub1 = http_json(
            "POST",
            f"{broker.base_url}/v1/approvals/submit",
            {
                "gateId": "gate-s7-dup",
                "decision": "approved",
                "actor": "staff-engineer-07",
                "callbackId": "cb-s7-001",
            },
        )
        code2, sub2 = http_json(
            "POST",
            f"{broker.base_url}/v1/approvals/submit",
            {
                "gateId": "gate-s7-dup",
                "decision": "approved",
                "actor": "staff-engineer-07",
                "callbackId": "cb-s7-001",
            },
        )
        assert code1 == 200 and sub1["duplicateCallback"] is False and sub1["deliveryCount"] == 1
        assert code2 == 200 and sub2["duplicateCallback"] is True and sub2["deliveryCount"] == 2

        stdout, stderr = proc.communicate(timeout=30.0)
        assert proc.returncode == 0, f"Scenario 7 failed:\nSTDOUT:\n{stdout}\nSTDERR:\n{stderr}"

        # 2) Verify Rippflow's native local_async HMAC callback ingress rejected duplicates/conflicts/forgeries
        dedup_audit = json.loads(
            (broker.output_root / "local-async-callback-dedup.json").read_text(encoding="utf-8")
        )
        assert dedup_audit["firstDelivery"]["status"] == 200
        assert dedup_audit["firstDelivery"]["body"].get("duplicate") is False
        assert dedup_audit["duplicateDelivery"]["status"] == 200
        assert dedup_audit["duplicateDelivery"]["body"].get("duplicate") is True
        assert dedup_audit["mutatedReplay"]["status"] == 409
        assert dedup_audit["mutatedReplay"]["body"].get("code") == "CALLBACK_REPLAY_CONFLICT"
        assert dedup_audit["forgedToken"]["status"] == 403
        assert dedup_audit["forgedToken"]["body"].get("code") == "ASYNC_CALLBACK_UNAUTHORIZED"

        # 3) Prove finalize-after-approval executed strictly ONCE
        report = json.loads(report_file.read_text(encoding="utf-8"))
        finalize_runs = [
            t for t in report["phaseTimeline"] if t["phase"] == "finalize-after-approval"
        ]
        assert len(finalize_runs) == 1, f"expected 1 finalize invocation, got {len(finalize_runs)}"

        final_pkg = json.loads(
            (broker.output_root / "swe-final-package.json").read_text(encoding="utf-8")
        )
        assert final_pkg["humanApproval"]["duplicatesRejected"] >= 1
        assert final_pkg["humanApproval"]["deliveryCount"] == 2

        cert = verify_swe_independent(broker.workspace_dir, broker.output_root)
        return {
            "passed": True,
            "brokerDuplicateRejected": sub2["duplicateCallback"],
            "localAsyncFirstStatus": dedup_audit["firstDelivery"]["status"],
            "localAsyncDuplicateStatus": dedup_audit["duplicateDelivery"]["status"],
            "localAsyncDuplicateFlag": dedup_audit["duplicateDelivery"]["body"]["duplicate"],
            "localAsyncMutatedConflictStatus": dedup_audit["mutatedReplay"]["status"],
            "localAsyncForgedTokenStatus": dedup_audit["forgedToken"]["status"],
            "finalizeInvocations": len(finalize_runs),
            "independentVerifyPassed": cert["passed"],
        }


def scenario_8_explicit_cancellation(dataset_root: Path, root_tmp: Path) -> Dict[str, Any]:
    # 8a: Explicit cancelled approval decision via authenticated async callback
    scratch_a = root_tmp / "s8a-cancel-approval"
    with BrokerHandle(dataset_root, scratch_a) as broker_a:
        in_file = scratch_a / "input.json"
        report_file = scratch_a / "report.json"
        in_file.write_text(
            json.dumps(
                {
                    "brokerUrl": broker_a.base_url,
                    "runId": "swe-s8a-cancel",
                    "approvalGateId": "gate-s8a-cancel",
                }
            ),
            encoding="utf-8",
        )
        proc = subprocess.Popen(
            [
                str(RIPPFLOW_BIN),
                "run",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(in_file),
                "--report",
                str(report_file),
                "--timeout-seconds",
                "60",
                "--json",
            ],
            cwd=str(APP_DIR),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        wait_for_file(broker_a.output_root / "swe-review-draft.json", timeout=20.0, proc=proc)
        code, _ = http_json(
            "POST",
            f"{broker_a.base_url}/v1/approvals/submit",
            {
                "gateId": "gate-s8a-cancel",
                "decision": "cancelled",
                "actor": "release-manager-08",
                "callbackId": "cb-s8a-cancel",
            },
        )
        assert code == 200
        stdout_a, stderr_a = proc.communicate(timeout=20.0)
        assert proc.returncode != 0, "cancelled approval must terminate workflow with non-zero exit"
        assert not (broker_a.output_root / "swe-final-package.json").exists(), (
            "cancelled approval must NOT produce swe-final-package.json"
        )
        assert "APPROVAL_CANCELLED" in (stdout_a + stderr_a + (
            report_file.read_text(encoding="utf-8") if report_file.is_file() else ""
        ))

    # 8b: Live SIGTERM cancellation while suspended in async_tool_suspended
    scratch_b = root_tmp / "s8b-sigterm"
    with BrokerHandle(dataset_root, scratch_b) as broker_b:
        in_file = scratch_b / "input.json"
        report_file = scratch_b / "report.json"
        in_file.write_text(
            json.dumps(
                {
                    "brokerUrl": broker_b.base_url,
                    "runId": "swe-s8b-sigterm",
                    "approvalGateId": "gate-s8b-sigterm",
                }
            ),
            encoding="utf-8",
        )
        proc = subprocess.Popen(
            [
                str(RIPPFLOW_BIN),
                "run",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(in_file),
                "--report",
                str(report_file),
                "--timeout-seconds",
                "60",
                "--json",
            ],
            cwd=str(APP_DIR),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        wait_for_file(broker_b.output_root / "swe-review-draft.json", timeout=20.0, proc=proc)
        # Allow human-approval-gate to suspend cleanly, then deliver SIGTERM
        time.sleep(0.25)
        proc.send_signal(signal.SIGTERM)
        stdout_b, stderr_b = proc.communicate(timeout=10.0)
        assert proc.returncode != 0, "SIGTERM cancellation must exit non-zero"
        assert not (broker_b.output_root / "swe-final-package.json").exists(), (
            "SIGTERM cancellation must NOT produce swe-final-package.json"
        )
        sigterm_status = None
        if report_file.is_file():
            sigterm_status = json.loads(report_file.read_text(encoding="utf-8")).get("status")

    return {
        "passed": True,
        "approvalCancelledProducedFinalPackage": False,
        "sigtermExitCode": proc.returncode,
        "sigtermReportStatus": sigterm_status,
        "sigtermProducedFinalPackage": False,
    }


def scenario_9_unauthorized_tool_rejection(dataset_root: Path, root_tmp: Path) -> Dict[str, Any]:
    scratch = root_tmp / "s9-unauthorized-tools"
    with BrokerHandle(dataset_root, scratch) as broker:
        # 9a: Unauthorized test runner tool
        in_a = scratch / "input-a.json"
        rep_a = scratch / "report-a.json"
        in_a.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": "swe-s9a-tool",
                    "testTool": "rm_rf_shell",
                }
            ),
            encoding="utf-8",
        )
        res_a = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "run",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(in_a),
                "--report",
                str(rep_a),
                "--timeout-seconds",
                "30",
                "--json",
            ]
        )
        assert res_a.returncode != 0
        assert "UNAUTHORIZED_TOOL_OPERATION" in (
            res_a.stdout + res_a.stderr + (rep_a.read_text(encoding="utf-8") if rep_a.is_file() else "")
        )

        # 9b: Path traversal inspection attempt
        in_b = scratch / "input-b.json"
        rep_b = scratch / "report-b.json"
        in_b.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": "swe-s9b-traversal",
                    "inspectFiles": ["../../etc/passwd"],
                }
            ),
            encoding="utf-8",
        )
        res_b = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "run",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(in_b),
                "--report",
                str(rep_b),
                "--timeout-seconds",
                "30",
                "--json",
            ]
        )
        assert res_b.returncode != 0
        assert "UNAUTHORIZED_TOOL_OPERATION" in (
            res_b.stdout + res_b.stderr + (rep_b.read_text(encoding="utf-8") if rep_b.is_file() else "")
        )

        # 9c: Disallowed patch target outside src/ or tests/
        in_c = scratch / "input-c.json"
        rep_c = scratch / "report-c.json"
        in_c.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": "swe-s9c-patch-outside",
                    "targetFileOverride": "README.md",
                }
            ),
            encoding="utf-8",
        )
        res_c = run_cmd(
            [
                str(RIPPFLOW_BIN),
                "run",
                "workflow.yaml",
                "--handlers",
                "handlers.json",
                "--input",
                str(in_c),
                "--report",
                str(rep_c),
                "--timeout-seconds",
                "30",
                "--json",
            ]
        )
        assert res_c.returncode != 0
        assert "UNAUTHORIZED_TOOL_OPERATION" in (
            res_c.stdout + res_c.stderr + (rep_c.read_text(encoding="utf-8") if rep_c.is_file() else "")
        )

        _, swe_stats = http_json("GET", f"{broker.base_url}/v1/swe/stats")
        assert swe_stats["rejectedOperations"] == 3, (
            f"expected 3 rejected unauthorized operations, got {swe_stats}"
        )
        assert not (broker.output_root / "swe-final-package.json").exists()

        return {
            "passed": True,
            "rejectedOperations": swe_stats["rejectedOperations"],
            "subchecks": [
                "unauthorized_test_tool_rm_rf_shell",
                "path_traversal_inspect_etc_passwd",
                "disallowed_patch_target_README",
            ],
        }


def main() -> int:
    for binary in (RIPPFLOW_BIN, MERIDIAN_GEN_BIN, RF_BROKER_BIN, RF_LLM_WORKER_BIN, RF_CERT_HARNESS_BIN):
        if not binary.is_file():
            raise FileNotFoundError(f"required binary not found: {binary}")

    results: Dict[str, Any] = {"app": "ai/software-engineering-agent", "scenarios": {}}

    print("[0/9] Validating workflows, controls policy, handlers manifest, and WASM component...")
    results["validation"] = validate_artifacts_and_manifests()

    with tempfile.TemporaryDirectory(prefix="rf-swe-agent-scenarios-") as tmp_str:
        root_tmp = Path(tmp_str)
        dataset_root = root_tmp / "dataset"
        run_cmd(
            [
                str(MERIDIAN_GEN_BIN),
                "generate",
                "--profile",
                "smoke",
                "--domains",
                "repos",
                "--out",
                str(dataset_root),
            ],
            check=True,
        )

        suite = [
            ("1_happy_path_with_approval_and_verify", scenario_1_happy_path),
            ("2_test_failure_self_correction_rework", scenario_2_self_correction_rework_loop),
            ("3_llm_rate_limit_429_retry", scenario_3_rate_limit_retry),
            ("4_budget_exhaustion_fail_closed", scenario_4_budget_exhaustion),
            ("5_worker_crash_after_llm_idempotency_recovery", scenario_5_crash_after_completed_llm_call),
            ("6_runtime_restart_during_approval_wait", scenario_6_restart_during_approval_wait),
            ("7_duplicate_approval_callbacks_dedup", scenario_7_duplicate_approval_callbacks),
            ("8_explicit_cancellation_and_sigterm", scenario_8_explicit_cancellation),
            ("9_unauthorized_tool_operation_rejection", scenario_9_unauthorized_tool_rejection),
        ]

        for idx, (name, fn) in enumerate(suite, start=1):
            print(f"[{idx}/9] Running {name}...", flush=True)
            t0 = time.perf_counter()
            res = fn(dataset_root, root_tmp)
            res["durationMs"] = round((time.perf_counter() - t0) * 1000.0, 2)
            results["scenarios"][name] = res
            print(f"      PASS ({res['durationMs']} ms)", flush=True)

    results["allPassed"] = all(s.get("passed") is True for s in results["scenarios"].values())
    print("\n=== SWE AGENT CERTIFICATION SUMMARY ===")
    print(json.dumps(results, indent=2))
    return 0 if results["allPassed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
