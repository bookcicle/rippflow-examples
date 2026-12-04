#!/usr/bin/env python3
"""
Deterministic CI verification suite for the external `async_tool` (`tool: llm_inference`)
worker architecture across all 5 AI Rippflow WASM reference applications.

Zero live LLM provider calls are made — even when real provider credentials (`OPENAI_API_KEY`,
`GOOGLE_GEMINI_API_KEY`, `AWS_PROFILE`) exist in the host environment.

Covers:
  1. All 5 AI apps' canonical `workflow.yaml` via `scripts/rf-examples run --representative --mode mock`
     (plus `equipment-diagnostics --control-offline` proving 0 async dispatches).
  2. Standalone zero-config bundled mock quick start (`handlers.json` ignores `RF_LLM_WORKER_URL`).
  3. Fail-closed `handlers.local-live.json` (`external_worker`): missing/unreachable worker URL
     and mock-worker mismatch never fall back silently to mock.
  4. Invalid callback authentication (`403 ASYNC_CALLBACK_UNAUTHORIZED`), zero `rfacb_v1_` leakage
     in `RunReport` or worker SQLite DB.
  5. Exact duplicate callback (`200 duplicate:true`, single downstream execution) AND mutated
     callback replay rejection (`409 CALLBACK_REPLAY_CONFLICT`).
  6. Callback timeout + late callback rejection with zero workflow revival.
  7. Restart/recovery after provider submission: persistent `rf-llm-worker` SQLite DB deduplicates
     `jobKey` with `providerSubmissions == 1` (zero provider resubmission!) and single application.
  8. Upstream HTTP 5xx unknown-billing-outcome fault -> reservation retained + worker halt latch.
  9. Explicit job cancellation (`POST /v1/jobs/<jobKey>/cancel`) aborts inflight task before submission.
 10. Target capability enforcement: `--target edge` (`EDGE_ASYNC_TOOL_UNSUPPORTED`), `--target cloud`
     (`CLOUD_WASM_RUNTIME_UNVERIFIED`), and air-gapped `equipment-diagnostics --target edge --control-offline`.
 11. Simultaneous duplicate submissions (`POST /v1/jobs/submit` from 2 synchronized threads) produce
     strictly 1 provider call (`providerSubmissions == 1`, `llmStats.totalFreshCalls == 1`).
"""

from __future__ import annotations

import http.client
import http.server
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
SHARED_RELEASE = REPO_ROOT / "shared" / "target" / "release"
MERIDIAN_GEN_BIN = SHARED_RELEASE / "meridian-gen"
RF_BROKER_BIN = SHARED_RELEASE / "rf-broker"
RF_LLM_WORKER_BIN = SHARED_RELEASE / "rf-llm-worker"
RF_EXAMPLES_BIN = REPO_ROOT / "scripts" / "rf-examples"


def find_rippflow() -> Path:
    env_bin = os.environ.get("RIPPFLOW_BIN")
    if env_bin and Path(env_bin).is_file():
        return Path(env_bin)
    for cand in (
        REPO_ROOT.parent / "rippflow-cli" / "target" / "release" / "rippflow",
        REPO_ROOT.parent.parent / "rf-examples-01" / "rippflow-cli" / "target" / "release" / "rippflow",
    ):
        if cand.is_file():
            return cand
    raise SystemExit("ERROR: RIPPFLOW_BIN not found")


def http_json(method: str, url: str, body: dict[str, Any] | None = None, timeout: float = 5.0) -> tuple[int, dict[str, Any]]:
    p = urllib.parse.urlparse(url)
    payload = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {"Accept": "application/json", "Connection": "close"}
    if payload is not None:
        headers["Content-Type"] = "application/json"
        headers["Content-Length"] = str(len(payload))
    conn = http.client.HTTPConnection(p.hostname or "127.0.0.1", p.port or 80, timeout=timeout)
    try:
        conn.request(method, p.path + (f"?{p.query}" if p.query else ""), body=payload, headers=headers)
        resp = conn.getresponse()
        raw = resp.read().decode("utf-8", errors="replace")
        return resp.status, (json.loads(raw) if raw.strip() else {})
    finally:
        conn.close()


def run_cmd(cmd: list[str], cwd: Path = REPO_ROOT, check: bool = True, env: dict[str, str] | None = None, timeout: int = 120) -> subprocess.CompletedProcess[str]:
    merged = os.environ.copy()
    merged["RIPPFLOW_BIN"] = str(find_rippflow())
    if env:
        merged.update(env)
    proc = subprocess.run(cmd, cwd=str(cwd), capture_output=True, text=True, env=merged, timeout=timeout)
    if check and proc.returncode != 0:
        raise AssertionError(
            f"Command failed (rc={proc.returncode}): {' '.join(cmd)}\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return proc


class MockWorker:
    def __init__(self, scratch: Path, jobs_db: Path | None = None) -> None:
        self.scratch = scratch
        self.jobs_db = jobs_db or (scratch / "worker-jobs.sqlite")
        self.addr_file = scratch / f"worker-{time.time_ns()}.addr"
        self.proc: subprocess.Popen[str] | None = None
        self.url = ""

    def __enter__(self) -> MockWorker:
        self.scratch.mkdir(parents=True, exist_ok=True)
        clean_env = {
            k: v
            for k, v in os.environ.items()
            if not (k.startswith("AWS_") or k in ("OPENAI_API_KEY", "GOOGLE_GEMINI_API_KEY", "GEMINI_API_KEY"))
        }
        self.proc = subprocess.Popen(
            [
                str(RF_LLM_WORKER_BIN),
                "--bind",
                "127.0.0.1:0",
                "--mode",
                "mock",
                "--jobs-db",
                str(self.jobs_db),
                "--addr-file",
                str(self.addr_file),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=clean_env,
        )
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            if self.addr_file.is_file():
                u = self.addr_file.read_text().strip()
                if u.startswith("http://127.0.0.1:"):
                    st, h = http_json("GET", f"{u}/health")
                    if st == 200 and h.get("ok"):
                        self.url = u
                        return self
            if self.proc.poll() is not None:
                o, e = self.proc.communicate()
                raise RuntimeError(f"rf-llm-worker exited early:\n{o}\n{e}")
            time.sleep(0.03)
        raise RuntimeError("timed out waiting for rf-llm-worker")

    def __exit__(self, *_a: Any) -> None:
        if self.proc is not None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=3)
        if self.addr_file.exists():
            self.addr_file.unlink()


class MockBroker:
    def __init__(self, dataset_root: Path, output_root: Path, etl_db: Path) -> None:
        self.dataset_root = dataset_root
        self.output_root = output_root
        self.etl_db = etl_db
        self.addr_file = output_root.parent / f"broker-{time.time_ns()}.addr"
        self.proc: subprocess.Popen[str] | None = None
        self.url = ""

    def __enter__(self) -> MockBroker:
        self.output_root.mkdir(parents=True, exist_ok=True)
        self.proc = subprocess.Popen(
            [
                str(RF_BROKER_BIN),
                "--bind",
                "127.0.0.1:0",
                "--dataset-root",
                str(self.dataset_root),
                "--output-root",
                str(self.output_root),
                "--etl-db",
                str(self.etl_db),
                "--addr-file",
                str(self.addr_file),
                "--llm-mode",
                "mock",
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        deadline = time.monotonic() + 10.0
        while time.monotonic() < deadline:
            if self.addr_file.is_file():
                u = self.addr_file.read_text().strip()
                if u.startswith("http://127.0.0.1:"):
                    st, h = http_json("GET", f"{u}/health")
                    if st == 200 and h.get("ok"):
                        self.url = u
                        return self
            time.sleep(0.03)
        raise RuntimeError("timed out waiting for rf-broker")

    def __exit__(self, *_a: Any) -> None:
        if self.proc is not None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=3)
        if self.addr_file.exists():
            self.addr_file.unlink()


def assert_no_callback_token_in_sqlite(db_path: Path) -> None:
    conn = sqlite3.connect(str(db_path))
    try:
        rows = conn.execute("SELECT * FROM worker_jobs").fetchall()
        raw = json.dumps(rows)
        assert "rfacb_v1_" not in raw, "raw callback token leaked into worker SQLite DB!"
    finally:
        conn.close()


def main() -> int:
    rippflow = find_rippflow()
    results: dict[str, Any] = {}
    eval_dir = REPO_ROOT / "ai" / "model-evaluation"

    with tempfile.TemporaryDirectory(prefix="rf-async-llm-ci-") as tmp_str:
        tmp = Path(tmp_str)

        # ── 1. All 5 AI apps' canonical workflow.yaml via representative mock runner ──
        print("[1/11] Canonical workflow.yaml mock baseline across all 5 AI apps (credentials present in env)...")
        rep_cases = [
            ("model-evaluation", []),
            ("software-engineering-agent", []),
            ("insurance-claims", []),
            ("equipment-diagnostics", ["--control-offline"]),
            ("equipment-diagnostics", []),
            ("software-supply-chain-security", []),
        ]
        rep_summary = {}
        for app, extra in rep_cases:
            tag = f"{app}{'-offline' if extra else ''}"
            out_dir = tmp / "rep" / tag
            run_cmd(
                [str(RF_EXAMPLES_BIN), "run", app, "--representative", "--mode", "mock", "--out-dir", str(out_dir)]
                + extra
            )
            rep = json.loads((out_dir / "run-report.json").read_text())
            assert rep["passed"] is True, f"{tag} failed: {rep}"
            assert rep["mode"] == "mock"
            assert rep["usageSummary"]["liveRequestsUsed"] == 0
            rep_summary[tag] = {
                "passed": True,
                "providerSubmissions": rep["result"]["asyncTelemetry"]["workerProviderSubmissions"],
                "asyncSuspensions": rep["result"]["asyncTelemetry"]["asyncSuspendedCount"],
            }
        assert rep_summary["equipment-diagnostics-offline"]["providerSubmissions"] == 0
        assert rep_summary["equipment-diagnostics-offline"]["asyncSuspensions"] == 0
        assert rep_summary["software-supply-chain-security"]["providerSubmissions"] == 2
        results["1_all_5_ai_apps_canonical_mock"] = rep_summary

        # Shared eval dataset for worker failure/recovery scenarios 2..9
        eval_dataset = tmp / "eval-dataset"
        run_cmd(
            [
                str(MERIDIAN_GEN_BIN),
                "generate",
                "--profile",
                "smoke",
                "--domains",
                "eval",
                "--seed",
                "20261203",
                "--out",
                str(eval_dataset),
            ]
        )

        # ── 2. Standalone zero-config bundled mock worker ignores RF_LLM_WORKER_URL ──
        print("[2/11] Standalone zero-config bundled mock worker (ignores RF_LLM_WORKER_URL)...")
        s2_dir = tmp / "s2-bundled-mock"
        with MockBroker(eval_dataset, s2_dir / "out", s2_dir / "etl.db") as broker:
            inp = s2_dir / "input.json"
            rep_path = s2_dir / "report.json"
            inp.write_text(json.dumps({"brokerUrl": broker.url, "runId": "ci-bundled-mock", "models": ["async:primary"]}))
            env_poison = {
                "RF_LLM_WORKER_URL": "http://127.0.0.1:1",
                "RF_MOCK_LLM_WORKER_URL": "",
            }
            run_cmd(
                [str(rippflow), "dev", "workflow.yaml", "--handlers", "handlers.json", "--input", str(inp), "--shards", "EVAL-EXT-01", "--report", str(rep_path)],
                cwd=eval_dir,
                env=env_poison,
            )
            ev = json.loads((s2_dir / "out" / "model-evaluation-report.json").read_text())
            assert ev["completedCells"] == 1 and ev["liveProviderResultsIncluded"] is False
        results["2_standalone_bundled_mock_ignores_live_url"] = {"passed": True}

        # ── 3. Fail-closed external_worker binding (missing URL, unreachable URL, mock mismatch) ──
        print("[3/11] Fail-closed handlers.local-live.json (no silent fallback to mock)...")
        s3_dir = tmp / "s3-fail-closed"
        with MockBroker(eval_dataset, s3_dir / "out", s3_dir / "etl.db") as broker, MockWorker(s3_dir / "mockw") as mock_w:
            inp = s3_dir / "input.json"
            inp.write_text(json.dumps({"brokerUrl": broker.url, "runId": "ci-fc-1", "models": ["async:primary"]}))
            p_missing = run_cmd(
                [str(rippflow), "dev", "workflow.yaml", "--handlers", "handlers.local-live.json", "--input", str(inp), "--shards", "EVAL-EXT-01"],
                cwd=eval_dir,
                check=False,
                env={"RF_LLM_WORKER_URL": ""},
            )
            assert p_missing.returncode != 0
            assert "EXTERNAL_LLM_WORKER_UNAVAILABLE" in (p_missing.stdout + p_missing.stderr)

            p_unreach = run_cmd(
                [str(rippflow), "dev", "workflow.yaml", "--handlers", "handlers.local-live.json", "--input", str(inp), "--shards", "EVAL-EXT-01"],
                cwd=eval_dir,
                check=False,
                env={"RF_LLM_WORKER_URL": "http://127.0.0.1:1"},
            )
            assert p_unreach.returncode != 0
            assert "EXTERNAL_LLM_WORKER_UNAVAILABLE" in (p_unreach.stdout + p_unreach.stderr)

            p_mismatch = run_cmd(
                [str(rippflow), "dev", "workflow.yaml", "--handlers", "handlers.local-live.json", "--input", str(inp), "--shards", "EVAL-EXT-01"],
                cwd=eval_dir,
                check=False,
                env={"RF_LLM_WORKER_URL": mock_w.url, "RF_LLM_REQUIRE_LIVE_WORKER": "1"},
            )
            assert p_mismatch.returncode != 0
            assert "LIVE_WORKER_MODE_MISMATCH" in (p_mismatch.stdout + p_mismatch.stderr)
        results["3_fail_closed_external_worker_binding"] = {
            "passed": True,
            "missingUrlRejected": True,
            "unreachableUrlRejected": True,
            "mockWorkerMismatchRejected": True,
        }

        # ── 4 & 5. Invalid auth callback (403) + Duplicate (200 duplicate:true) + Mutated replay (409) ──
        print("[4-5/11] Invalid callback auth (403), duplicate callback (200), mutated replay (409)...")
        s4_dir = tmp / "s4-auth-dup-mutated"
        with MockBroker(eval_dataset, s4_dir / "out", s4_dir / "etl.db") as broker, MockWorker(s4_dir / "w") as w:
            inp = s4_dir / "input.json"
            rep_path = s4_dir / "report.json"
            inp.write_text(
                json.dumps(
                    {
                        "brokerUrl": broker.url,
                        "runId": "ci-auth-dup",
                        "models": ["async:primary"],
                        "mockFaultByPhase": {
                            "llm-evaluate": {
                                "injectInvalidTokenFirst": True,
                                "injectDuplicateCallback": True,
                                "injectMutatedReplay": True,
                            }
                        },
                    }
                )
            )
            run_cmd(
                [str(rippflow), "dev", "workflow.yaml", "--handlers", "handlers.json", "--input", str(inp), "--shards", "EVAL-EXT-01", "--report", str(rep_path)],
                cwd=eval_dir,
                env={"RF_MOCK_LLM_WORKER_URL": w.url},
            )
            rep_text = rep_path.read_text()
            assert "rfacb_v1_" not in rep_text, "raw callback token leaked in RunReport!"
            assert_no_callback_token_in_sqlite(w.jobs_db)
            rep = json.loads(rep_text)
            assert rep["status"] == "completed"
            record_runs = [t for t in rep["phaseTimeline"] if t["phase"] == "record-cell"]
            assert len(record_runs) == 1, f"expected single record-cell execution, got {len(record_runs)}"
            rejections = rep.get("callbackRejections") or []
            rej_codes = [r.get("code") for r in rejections]
            assert "ASYNC_CALLBACK_UNAUTHORIZED" in rej_codes, f"expected 403 rejection in {rejections}"

            # Poll briefly for post-primary duplicate/mutated callback telemetry commit
            time.sleep(0.15)
            _, wstats = http_json("GET", f"{w.url}/v1/worker/stats")
            cb_tel = (wstats["jobs"][0]).get("callbackTelemetry") or {}
            assert cb_tel.get("invalidTokenHttpStatus") == 403, f"unexpected telemetry: {cb_tel}"
            assert cb_tel.get("primaryCallbackHttpStatus") == 200
            assert cb_tel.get("duplicateCallbackHttpStatus") == 200, f"expected duplicate 200: {cb_tel}"
            assert cb_tel.get("duplicateCallbackAcceptedAsDuplicate") is True, f"expected duplicate flag: {cb_tel}"
            assert cb_tel.get("mutatedReplayHttpStatus") == 409, f"expected mutated replay 409: {cb_tel}"
            assert cb_tel.get("mutatedReplayCode") == "CALLBACK_REPLAY_CONFLICT"
        results["4_5_auth_duplicate_and_mutated_replay"] = {
            "passed": True,
            "invalidTokenStatus": 403,
            "duplicateCallbackStatus": 200,
            "duplicateAcceptedFlag": True,
            "mutatedReplayStatus": 409,
            "recordCellExecutions": 1,
            "callbackTokenLeaked": False,
        }

        # ── 6. Callback timeout + late callback rejection ──
        print("[6/11] Callback deadline timeout + late callback rejection...")
        s6_dir = tmp / "s6-timeout-late"
        short_wf = s6_dir / "workflow-short-timeout.yaml"
        wf_text = (eval_dir / "workflow.yaml").read_text().replace("timeout: 120s", "timeout: 1s")
        s6_dir.mkdir(parents=True, exist_ok=True)
        short_wf.write_text(wf_text)
        with MockBroker(eval_dataset, s6_dir / "out", s6_dir / "etl.db") as broker, MockWorker(s6_dir / "w") as w:
            inp = s6_dir / "input.json"
            rep_path = s6_dir / "report.json"
            inp.write_text(
                json.dumps(
                    {
                        "brokerUrl": broker.url,
                        "runId": "ci-timeout-late",
                        "models": ["async:primary"],
                        "mockFaultByPhase": {"llm-evaluate": {"injectLateCallbackAfterMs": 2200}},
                    }
                )
            )
            proc = run_cmd(
                [str(rippflow), "dev", str(short_wf), "--handlers", "handlers.json", "--input", str(inp), "--shards", "EVAL-EXT-01", "--report", str(rep_path)],
                cwd=eval_dir,
                check=False,
                env={"RF_MOCK_LLM_WORKER_URL": w.url},
            )
            assert proc.returncode != 0, "expected callback timeout failure"
            assert not (s6_dir / "out" / "model-evaluation-report.json").exists(), "timed-out run must not write report"
            # Wait for late callback attempt to finish and prove it was NOT accepted (status != 200)
            time.sleep(2.4)
            _, wstats = http_json("GET", f"{w.url}/v1/worker/stats")
            cb_tel = (wstats["jobs"][0]).get("callbackTelemetry") or {}
            assert cb_tel.get("primaryCallbackHttpStatus", 0) != 200, f"late callback must be rejected: {cb_tel}"
            assert not (s6_dir / "out" / "model-evaluation-report.json").exists(), "late callback must not revive workflow"
        results["6_timeout_and_late_callback_rejected"] = {
            "passed": True,
            "lateCallbackHttpStatus": cb_tel.get("primaryCallbackHttpStatus"),
            "workflowRevived": False,
        }

        # ── 7. Restart after provider submission -> durable SQLite dedup (0 provider resubmission!) ──
        print("[7/11] Restart after provider submission (providerSubmissions == 1, deduplicatedFromDurableStore == true)...")
        s7_dir = tmp / "s7-restart-dedup"
        s7_jobs_db = s7_dir / "persistent-worker-jobs.sqlite"
        short_wf7 = s7_dir / "workflow-restart.yaml"
        s7_dir.mkdir(parents=True, exist_ok=True)
        short_wf7.write_text((eval_dir / "workflow.yaml").read_text().replace("timeout: 120s", "timeout: 2s"))
        with MockBroker(eval_dataset, s7_dir / "out", s7_dir / "etl.db") as broker:
            # Worker Run 1: executes provider ONCE, persists COMPLETED in SQLite, withholds callback to simulate crash!
            with MockWorker(s7_dir / "w1", jobs_db=s7_jobs_db) as w1:
                inp1 = s7_dir / "input1.json"
                inp1.write_text(
                    json.dumps(
                        {
                            "brokerUrl": broker.url,
                            "runId": "ci-restart-job-01",
                            "models": ["async:primary"],
                            "mockFaultByPhase": {"llm-evaluate": {"simulateRestartWithholdFirstCallback": True}},
                        }
                    )
                )
                p1 = run_cmd(
                    [str(rippflow), "dev", str(short_wf7), "--handlers", "handlers.json", "--input", str(inp1), "--shards", "EVAL-EXT-01"],
                    cwd=eval_dir,
                    check=False,
                    env={"RF_MOCK_LLM_WORKER_URL": w1.url},
                )
                assert p1.returncode != 0, "run 1 should time out when callback is withheld"
                _, st1 = http_json("GET", f"{w1.url}/v1/worker/stats")
                assert st1["providerSubmissions"] == 1
                assert st1["jobs"][0]["status"] == "COMPLETED"

            # Worker Run 2 (brand new worker process opening SAME persistent SQLite DB!):
            # Workflow retries with SAME jobKey -> replays persisted result with 0 fresh provider submissions!
            with MockWorker(s7_dir / "w2", jobs_db=s7_jobs_db) as w2:
                inp2 = s7_dir / "input2.json"
                rep2 = s7_dir / "report2.json"
                inp2.write_text(
                    json.dumps(
                        {
                            "brokerUrl": broker.url,
                            "runId": "ci-restart-job-01",
                            "models": ["async:primary"],
                        }
                    )
                )
                run_cmd(
                    [str(rippflow), "dev", "workflow.yaml", "--handlers", "handlers.json", "--input", str(inp2), "--shards", "EVAL-EXT-01", "--report", str(rep2)],
                    cwd=eval_dir,
                    env={"RF_MOCK_LLM_WORKER_URL": w2.url},
                )
                _, st2 = http_json("GET", f"{w2.url}/v1/worker/stats")
                assert st2["providerSubmissions"] == 0, f"restart recovery MUST NOT resubmit provider call! got {st2}"
                assert st2["deduplicatedJobs"] == 1
                cell_art = json.loads((s7_dir / "out" / "eval-cells" / "ci-restart-job-01" / "EVAL-EXT-01.json").read_text())
                assert cell_art["deduplicatedFromDurableStore"] is True
                eval_rep = json.loads((s7_dir / "out" / "model-evaluation-report.json").read_text())
                assert eval_rep["completedCells"] == 1
                assert_no_callback_token_in_sqlite(s7_jobs_db)
        results["7_restart_recovery_no_provider_resubmission"] = {
            "passed": True,
            "run1ProviderSubmissions": 1,
            "run2ProviderSubmissions": 0,
            "totalProviderSubmissionsAcrossRestart": 1,
            "deduplicatedFromDurableStore": True,
        }

        # ── 8. Upstream HTTP 5xx unknown-billing-outcome -> retains reservation + halts worker ──
        print("[8/11] Upstream HTTP 5xx unknown-billing-outcome -> halts worker (zero auto-retry)...")
        s8_dir = tmp / "s8-upstream-5xx"
        with MockBroker(eval_dataset, s8_dir / "out", s8_dir / "etl.db") as broker, MockWorker(s8_dir / "w") as w:
            inp = s8_dir / "input.json"
            inp.write_text(
                json.dumps(
                    {
                        "brokerUrl": broker.url,
                        "runId": "ci-5xx-halt",
                        "models": ["async:primary"],
                        "mockFaultByPhase": {"llm-evaluate": {"injectUpstream5xx": True}},
                    }
                )
            )
            p5xx = run_cmd(
                [str(rippflow), "dev", "workflow.yaml", "--handlers", "handlers.json", "--input", str(inp), "--shards", "EVAL-EXT-01"],
                cwd=eval_dir,
                check=False,
                env={"RF_MOCK_LLM_WORKER_URL": w.url},
            )
            assert p5xx.returncode != 0
            assert "LIVE_UPSTREAM_5XX_UNKNOWN_OUTCOME" in (p5xx.stdout + p5xx.stderr)
            _, st8 = http_json("GET", f"{w.url}/v1/worker/stats")
            assert st8["providerSubmissions"] == 1, "5xx must NEVER auto-retry!"
            assert st8["haltedReason"] and "LIVE_UPSTREAM_5XX_UNKNOWN_OUTCOME" in st8["haltedReason"]
            assert st8["jobs"][0]["unknownBillingOutcome"] is True
        results["8_upstream_5xx_halts_without_retry"] = {
            "passed": True,
            "providerSubmissions": 1,
            "unknownBillingOutcome": True,
            "haltedReason": st8["haltedReason"],
        }

        # ── 9. Explicit job cancellation aborts inflight task prior to provider call ──
        print("[9/11] Explicit job cancellation aborts inflight async task...")
        s9_dir = tmp / "s9-cancel"
        with MockWorker(s9_dir / "w") as w:
            fake_req = {
                "tenantId": "t1",
                "workflowId": "wf-cancel",
                "phaseId": "llm-evaluate",
                "iterationId": "iter-1",
                "operationId": "op-cancel-1",
                "dispatchGeneration": 1,
                "issuedOwnershipEpoch": 1,
                "issuedCellId": "cell-a",
                "callbackUrl": "http://127.0.0.1:9/cb",
                "callbackToken": "rfacb_v1_ephemeral_test",
                "inputs": {
                    "input": {
                        "llmJobRequest": {
                            "jobKey": "job-cancel-01",
                            "role": "primary",
                            "taskDomain": "model_eval",
                            "prompt": "cancel me",
                            "mockFault": {"delayMs": 5000},
                        }
                    }
                },
            }
            st_sub, body_sub = http_json("POST", f"{w.url}/v1/jobs/submit", fake_req)
            assert st_sub == 202 and body_sub["accepted"] is True
            st_can, body_can = http_json("POST", f"{w.url}/v1/jobs/job-cancel-01/cancel")
            assert st_can == 200 and body_can["cancelled"] is True and body_can["abortedInflightTask"] is True
            st_job, job_rec = http_json("GET", f"{w.url}/v1/worker/jobs/job-cancel-01")
            assert st_job == 200 and job_rec["status"] == "CANCELLED"
            _, st9 = http_json("GET", f"{w.url}/v1/worker/stats")
            assert st9["providerSubmissions"] == 0
            assert_no_callback_token_in_sqlite(w.jobs_db)
        results["9_explicit_cancellation_aborts_before_provider"] = {
            "passed": True,
            "abortedInflightTask": True,
            "providerSubmissions": 0,
        }

        # ── 10. Target capability checks (edge fail-closed, cloud fail-closed, air-gapped edge PASS) ──
        print("[10/11] Target capability verification (edge fail-closed, cloud fail-closed, air-gapped edge PASS)...")
        p_edge = run_cmd(
            [str(RF_EXAMPLES_BIN), "run", "model-evaluation", "--mode", "mock", "--target", "edge"],
            check=False,
        )
        assert p_edge.returncode != 0
        assert "EDGE_ASYNC_TOOL_UNSUPPORTED" in (p_edge.stdout + p_edge.stderr)

        p_cloud = run_cmd(
            [str(RF_EXAMPLES_BIN), "run", "model-evaluation", "--mode", "mock", "--target", "cloud"],
            check=False,
        )
        assert p_cloud.returncode != 0
        assert "CLOUD_WASM_RUNTIME_UNVERIFIED" in (p_cloud.stdout + p_cloud.stderr)

        edge_offline_out = tmp / "s10-edge-offline"
        run_cmd(
            [
                str(RF_EXAMPLES_BIN),
                "run",
                "equipment-diagnostics",
                "--mode",
                "mock",
                "--target",
                "edge",
                "--control-offline",
                "--out-dir",
                str(edge_offline_out),
            ]
        )
        edge_rep = json.loads((edge_offline_out / "run-report.json").read_text())
        assert edge_rep["passed"] is True and edge_rep["result"]["assertions"]["airGapped"] is True
        results["10_target_capability_enforcement"] = {
            "passed": True,
            "edgeAsyncToolFailClosed": True,
            "cloudWasmUnverifiedFailClosed": True,
            "equipmentDiagnosticsAirGappedEdgePassed": True,
        }

        # ── 11. Simultaneous duplicate submissions produce strictly one provider call ──
        print("[11/11] Simultaneous duplicate submissions -> strictly 1 provider call...")
        s11_dir = tmp / "s11-concurrent-dup"
        cb_received: list[dict[str, Any]] = []
        cb_lock = threading.Lock()

        class _CbHandler(http.server.BaseHTTPRequestHandler):
            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length).decode("utf-8", errors="replace")
                with cb_lock:
                    cb_received.append(json.loads(raw) if raw.strip() else {})
                resp = b'{"ok":true}'
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(resp)))
                self.end_headers()
                self.wfile.write(resp)

            def log_message(self, fmt: str, *args: Any) -> None:
                return

        cb_server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _CbHandler)
        cb_thread = threading.Thread(target=cb_server.serve_forever, daemon=True)
        cb_thread.start()
        try:
            cb_url = f"http://127.0.0.1:{cb_server.server_address[1]}/v1/callbacks"
            with MockWorker(s11_dir / "w") as w:
                dup_req = {
                    "tenantId": "t-concurrent",
                    "workflowId": "wf-concurrent",
                    "phaseId": "llm-evaluate",
                    "iterationId": "iter-1",
                    "operationId": "op-concurrent-dup-01",
                    "dispatchGeneration": 1,
                    "issuedOwnershipEpoch": 1,
                    "issuedCellId": "cell-a",
                    "callbackUrl": cb_url,
                    "callbackToken": "rfacb_v1_ephemeral_concurrent_ci",
                    "inputs": {
                        "input": {
                            "llmJobRequest": {
                                "jobKey": "job-concurrent-dup-01",
                                "role": "primary",
                                "taskDomain": "model_eval",
                                "prompt": "Return JSON for structured_extraction.",
                                "mockFault": {"delayMs": 150},
                            }
                        }
                    },
                }
                barrier = threading.Barrier(2)
                responses: list[tuple[int, dict[str, Any]]] = []
                resp_lock = threading.Lock()

                def _submit_once() -> None:
                    barrier.wait()
                    st, body = http_json("POST", f"{w.url}/v1/jobs/submit", dup_req)
                    with resp_lock:
                        responses.append((st, body))

                t1 = threading.Thread(target=_submit_once)
                t2 = threading.Thread(target=_submit_once)
                t1.start()
                t2.start()
                t1.join(timeout=10)
                t2.join(timeout=10)

                assert len(responses) == 2, f"expected 2 responses, got {responses}"
                for st, body in responses:
                    assert st == 202 and body.get("accepted") is True, f"unexpected response: {(st, body)}"
                dispatched = [b for _, b in responses if b.get("deduplicated") is False and b.get("status") == "DISPATCHED"]
                deduped = [b for _, b in responses if b.get("deduplicated") is True]
                assert len(dispatched) == 1, f"strictly 1 submission must dispatch: {responses}"
                assert len(deduped) == 1, f"strictly 1 submission must deduplicate: {responses}"

                # Wait for single job completion & callback delivery
                deadline = time.time() + 10.0
                while time.time() < deadline:
                    _, jrec = http_json("GET", f"{w.url}/v1/worker/jobs/job-concurrent-dup-01")
                    with cb_lock:
                        got_cb = len(cb_received)
                    if jrec.get("status") == "COMPLETED" and got_cb >= 1:
                        break
                    time.sleep(0.05)

                _, st11 = http_json("GET", f"{w.url}/v1/worker/stats")
                assert st11["totalSubmits"] == 2, st11
                assert st11["providerSubmissions"] == 1, f"MUST have strictly 1 provider call: {st11}"
                assert st11["deduplicatedJobs"] == 1, st11
                assert st11["llmStats"]["totalFreshCalls"] == 1, f"MUST have strictly 1 fresh LLM call: {st11}"
                assert_no_callback_token_in_sqlite(w.jobs_db)
        finally:
            cb_server.shutdown()
            cb_server.server_close()

        results["11_concurrent_duplicate_submissions_single_provider_call"] = {
            "passed": True,
            "totalSubmits": 2,
            "dispatchedCount": 1,
            "deduplicatedCount": 1,
            "providerSubmissions": 1,
            "totalFreshLlmCalls": 1,
        }

    summary = {"allPassed": True, "liveRequestsUsed": 0, "checks": results}
    print("\n=== ASYNC LLM WORKER DETERMINISTIC CI SUITE SUMMARY ===")
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
