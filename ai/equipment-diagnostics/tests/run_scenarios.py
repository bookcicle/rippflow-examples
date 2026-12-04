#!/usr/bin/env python3
"""End-to-end, failure-injection, air-gap, crash-recovery, and certification test suite
for Reference Application 05 — Industrial Equipment Diagnostics.

Exercises:
- Static validation (`validate`, `controls validate`, `edge validate`, `doctor --handlers`, `wasm validate`)
- All 9 demonstration scenarios against real `rippflow`, `meridian-gen`, `rf-broker`, and `rf-cert-harness`
- Uses exclusively `/tmp` scratch directories so the repository worktree stays clean.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

APP_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = APP_DIR.parent.parent
WORKTREE_ROOT = Path(os.environ.get("RIPPFLOW_WORKTREE_ROOT") or str(REPO_ROOT.parent))
RIPPFLOW = Path(
    os.environ.get("RIPPFLOW_BIN")
    or os.environ.get("RIPPFLOW")
    or str(WORKTREE_ROOT / "rippflow-cli/target/release/rippflow")
)
SHARED_BIN = REPO_ROOT / "shared/target/release"
MERIDIAN_GEN = SHARED_BIN / "meridian-gen"
RF_BROKER = SHARED_BIN / "rf-broker"
RF_LLM_WORKER = SHARED_BIN / "rf-llm-worker"
RF_CERT_HARNESS = SHARED_BIN / "rf-cert-harness"


def run_cmd(
    cmd: list[str],
    *,
    cwd: Path = APP_DIR,
    check: bool = True,
    timeout: int = 60,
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
            f"Command failed (rc={proc.returncode}): {' '.join(cmd)}\n"
            f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return proc


def parse_json_output(raw: str) -> dict:
    text = raw.strip()
    if not text:
        raise ValueError("empty JSON output")
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        # Some CLI commands may emit multiple lines; find last complete JSON object
        for line in reversed(text.splitlines()):
            line = line.strip()
            if line.startswith("{") and line.endswith("}"):
                return json.loads(line)
        raise


def http_json(method: str, url: str, body: dict | None = None) -> tuple[int, dict]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {"Accept": "application/json"}
    if data is not None:
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=5) as resp:
            raw = resp.read().decode("utf-8")
            return resp.status, json.loads(raw) if raw else {}
    except urllib.error.HTTPError as exc:
        raw = exc.read().decode("utf-8")
        return exc.code, json.loads(raw) if raw else {"error": str(exc)}


class BrokerHandle:
    def __init__(self, dataset_root: Path, output_root: Path, etl_db: Path, budget_micro_usd: int = 500_000):
        self.dataset_root = dataset_root
        self.output_root = output_root
        self.etl_db = etl_db
        self.budget_micro_usd = budget_micro_usd
        self.addr_file = output_root.parent / f"broker-addr-{os.getpid()}-{time.time_ns()}.txt"
        self.proc: subprocess.Popen[str] | None = None
        self.base_url: str = ""

    def __enter__(self) -> BrokerHandle:
        self.output_root.mkdir(parents=True, exist_ok=True)
        self.proc = subprocess.Popen(
            [
                str(RF_BROKER),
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
                "100000",
                "--addr-file",
                str(self.addr_file),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        deadline = time.time() + 10.0
        while time.time() < deadline:
            if self.addr_file.is_file():
                url = self.addr_file.read_text().strip()
                if url:
                    self.base_url = url
                    status, body = http_json("GET", f"{url}/health")
                    if status == 200 and body.get("ok"):
                        return self
            if self.proc.poll() is not None:
                raise RuntimeError(
                    f"rf-broker exited early ({self.proc.returncode}): "
                    f"{self.proc.stderr.read() if self.proc.stderr else ''}"
                )
            time.sleep(0.05)
        raise RuntimeError("timed out waiting for rf-broker startup")

    def __exit__(self, exc_type, exc, tb) -> None:
        if self.proc is not None and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=5)
        if self.addr_file.exists():
            self.addr_file.unlink()


def load_device_input(
    dataset_root: Path,
    device_id: str,
    *,
    broker_url: str | None,
    run_id: str,
    online: bool = True,
    strict_cloud_required: bool = False,
    technician_gate_id: str | None = None,
    technician_delay_ms: int = 0,
    duplicate_technician_event: bool = False,
    probe_air_gap_boundary: bool = False,
) -> dict:
    devices = json.loads((dataset_root / "devices/devices.json").read_text())
    scenarios = json.loads((dataset_root / "devices/fault-scenarios.json").read_text())
    dev = next(d for d in devices if d["deviceId"] == device_id)
    scen = next(s for s in scenarios if s["deviceId"] == device_id)
    payload = {
        "deviceId": device_id,
        "runId": run_id,
        "online": online,
        "strictCloudRequired": strict_cloud_required,
        "faultCode": scen["faultCode"],
        "faultDescription": scen["faultDescription"],
        "telemetry": scen["telemetry"],
        "nominalThresholds": dev["nominalThresholds"],
        "device": dev,
        "technicianGateId": technician_gate_id or f"tech-gate-{run_id}",
        "technicianDelayMs": technician_delay_ms,
        "duplicateTechnicianEvent": duplicate_technician_event,
        "probeAirGapBoundary": probe_air_gap_boundary,
    }
    if broker_url is not None:
        payload["brokerUrl"] = broker_url
    return payload


def submit_tech_ack(broker_url: str, gate_id: str, device_id: str, callback_id: str = "tech-cb-1") -> dict:
    status, body = http_json(
        "POST",
        f"{broker_url}/v1/approvals/submit",
        {
            "gateId": gate_id,
            "decision": "acknowledged",
            "actor": "field-tech-meridian-01",
            "callbackId": callback_id,
            "payload": {
                "deviceId": device_id,
                "interlockVerified": True,
                "autonomousActuationAttempted": False,
            },
        },
    )
    assert status == 200 and body.get("ok"), f"approval submit failed: {status} {body}"
    return body


def verify_diagnostics_harness(output_root: Path) -> dict:
    proc = run_cmd([str(RF_CERT_HARNESS), "verify-diagnostics", "--output", str(output_root)])
    res = parse_json_output(proc.stdout)
    assert res["passed"] is True, f"rf-cert-harness verify-diagnostics failed: {res}"
    return res


def read_service_record(output_root: Path) -> dict:
    p = output_root / "diagnostics-service-record.json"
    assert p.is_file(), f"missing {p}"
    rec = json.loads(p.read_text())
    assert rec["autonomousActuationAttempted"] is False, "SAFETY VIOLATION: autonomousActuationAttempted != false"
    assert rec["advisoryOnly"] is True, "SAFETY VIOLATION: advisoryOnly != true"
    return rec


def run_static_validations() -> dict:
    print("==> [0/9] Running static CLI, controls, edge, doctor, and WASM validations")
    checks = {}

    for wf, h in [
        ("workflow.json", "handlers.json"),
        ("workflow.yaml", "handlers.json"),
        ("workflow.async.yaml", "handlers.json"),
        ("workflow.offline.json", "handlers.offline.json"),
    ]:
        out = parse_json_output(
            run_cmd([str(RIPPFLOW), "validate", wf, "--handlers", h, "--json"]).stdout
        )
        assert out["ok"] is True
        checks[f"validate:{wf}"] = out

    for wf in ["workflow.yaml", "workflow.async.yaml"]:
        out = parse_json_output(
            run_cmd([str(RIPPFLOW), "controls", "validate", wf, "--json"]).stdout
        )
        assert out["ok"] is True and out["hasControls"] is True
        checks[f"controls_validate:{wf}"] = out

    for wf, h in [("workflow.json", "handlers.json"), ("workflow.offline.json", "handlers.offline.json")]:
        out = parse_json_output(
            run_cmd(
                [str(RIPPFLOW), "edge", "validate", "--workflow-def", wf, "--handlers", h, "--json"]
            ).stdout
        )
        assert out["valid"] is True
        checks[f"edge_validate:{wf}"] = out

    run_cmd([str(RIPPFLOW), "doctor", "--handlers", "handlers.json"])
    run_cmd([str(RIPPFLOW), "doctor", "--handlers", "handlers.offline.json"])
    checks["doctor"] = {"ok": True}

    for wasm_path in ["dist/offline_diag.wasm", "dist/cloud_diag.wasm"]:
        out = parse_json_output(
            run_cmd(
                [str(RIPPFLOW), "wasm", "validate", wasm_path, "--guest-profile", "wasm-micro", "--json"]
            ).stdout
        )
        assert out["ok"] is True
        checks[f"wasm_validate:{wasm_path}"] = {
            "ok": True,
            "sizeBytes": out["sizeBytes"],
            "sha256": out["sha256"],
            "compileLatencyUs": out["compileLatencyUs"],
        }

    # Verify handlers.json enforces httpOutbound.enabled == false on diag.offline
    handlers_cfg = json.loads((APP_DIR / "handlers.json").read_text())
    offline_http = handlers_cfg["handlers"]["diag.offline"]["wasmCapabilities"]["httpOutbound"]
    assert offline_http["enabled"] is False, "diag.offline MUST have httpOutbound.enabled == false"
    assert offline_http["allowedHosts"] == [], "diag.offline MUST have empty allowedHosts"

    print("    PASS: all static, controls, edge, doctor, and wasm-micro validations succeeded")
    return checks


def main() -> int:
    results: dict[str, dict] = {}
    results["staticValidations"] = run_static_validations()

    scratch = Path(tempfile.mkdtemp(prefix="rf-equip-diag-"))
    try:
        dataset_root = scratch / "dataset"
        run_cmd(
            [
                str(MERIDIAN_GEN),
                "generate",
                "--profile",
                "smoke",
                "--devices",
                "6",
                "--domains",
                "devices",
                "--out",
                str(dataset_root),
            ]
        )

        # ── Scenario 1: Normal equipment fault (end-to-end happy path + verify-diagnostics) ──
        print("==> [1/9] Scenario 1: Normal equipment fault (end-to-end happy path)")
        s1_out = scratch / "s1-out"
        with BrokerHandle(dataset_root, s1_out, scratch / "s1-etl.db") as broker:
            gate_id = "tech-gate-s1-msdev3"
            submit_tech_ack(broker.base_url, gate_id, "MS-DEV-00003")
            inp = load_device_input(
                dataset_root,
                "MS-DEV-00003",
                broker_url=broker.base_url,
                run_id="run-s1-normal",
                online=True,
                technician_gate_id=gate_id,
            )
            inp_file = scratch / "s1-input.json"
            inp_file.write_text(json.dumps(inp))
            t0 = time.perf_counter()
            proc = run_cmd(
                [
                    str(RIPPFLOW),
                    "dev",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--input",
                    str(inp_file),
                    "--json",
                ]
            )
            elapsed_ms = round((time.perf_counter() - t0) * 1000, 2)
            report = parse_json_output(proc.stdout)
            assert report["status"] == "completed", f"unexpected status: {report}"
            rec = read_service_record(s1_out)
            assert rec["deviceId"] == "MS-DEV-00003"
            assert rec["faultCode"] == "E-CAL-109"
            assert rec["resolutionRoute"] == "local_deterministic"
            assert rec["finalStatus"] == "resolved"
            assert rec["escalated"] is False
            assert rec["cloudAnalysisUsed"] is False
            harness = verify_diagnostics_harness(s1_out)
            _, hist = http_json("GET", f"{broker.base_url}/v1/devices/service-history")
            assert len(hist["records"]) == 1
            results["scenario1_normal_fault"] = {
                "passed": True,
                "elapsedMs": elapsed_ms,
                "deviceId": rec["deviceId"],
                "faultCode": rec["faultCode"],
                "resolutionRoute": rec["resolutionRoute"],
                "finalStatus": rec["finalStatus"],
                "autonomousActuationAttempted": rec["autonomousActuationAttempted"],
                "harnessPassed": harness["passed"],
            }
            print(f"    PASS ({elapsed_ms} ms): E-CAL-109 resolved & rf-cert-harness PASS")

        # ── Scenario 2: Local deterministic resolution (100% air-gapped offline + boundary probe) ──
        print("==> [2/9] Scenario 2: Local deterministic resolution (MS-DEV-00001 / E-THERM-401, 100% air-gapped)")
        # Part A: Standalone offline edge run with ZERO broker running
        s2_inp = load_device_input(
            dataset_root,
            "MS-DEV-00001",
            broker_url=None,
            run_id="run-s2-airgap",
            online=False,
        )
        s2_inp_file = scratch / "s2-offline-input.json"
        s2_inp_file.write_text(json.dumps(s2_inp))
        t0 = time.perf_counter()
        s2_proc = run_cmd(
            [
                str(RIPPFLOW),
                "edge",
                "run",
                "--workflow-def",
                "workflow.offline.json",
                "--handlers",
                "handlers.offline.json",
                "--db",
                str(scratch / "s2-offline.db"),
                "--input",
                str(s2_inp_file),
                "--json",
            ]
        )
        s2_offline_ms = round((time.perf_counter() - t0) * 1000, 2)
        s2_report = parse_json_output(s2_proc.stdout)
        assert s2_report["status"] == "completed"
        s2_final = s2_report["finalOutput"]
        assert s2_final["deviceId"] == "MS-DEV-00001"
        assert s2_final["faultCode"] == "E-THERM-401"
        assert s2_final["resolutionRoute"] == "local_deterministic"
        assert s2_final["requiresCloudLlm"] is False
        assert s2_final["cloudAnalysisUsed"] is False
        assert s2_final["airGappedExecution"] is True
        assert s2_final["externalHttpCallsMade"] == 0
        assert s2_final["autonomousActuationAttempted"] is False
        assert len(s2_final["localProcedure"]["steps"]) >= 3

        # Part B: Prove Wasmtime denies http_invoke at host boundary when httpOutbound.enabled == false
        s2_probe_inp = load_device_input(
            dataset_root,
            "MS-DEV-00001",
            broker_url=None,
            run_id="run-s2-probe",
            online=False,
            probe_air_gap_boundary=True,
        )
        s2_probe_file = scratch / "s2-probe-input.json"
        s2_probe_file.write_text(json.dumps(s2_probe_inp))
        s2_probe_report = parse_json_output(
            run_cmd(
                [
                    str(RIPPFLOW),
                    "edge",
                    "run",
                    "--workflow-def",
                    "workflow.offline.json",
                    "--handlers",
                    "handlers.offline.json",
                    "--input",
                    str(s2_probe_file),
                    "--json",
                ]
            ).stdout
        )
        probe_res = s2_probe_report["finalOutput"]["airGapBoundaryProbe"]
        assert probe_res["attempted"] is True
        assert probe_res["deniedByHost"] is True
        assert probe_res["errorKind"] == "capability_denied"

        # Part C: Full 3-phase edge run for E-THERM-401 confirms 0 LLM calls and 0 budget spend
        s2_full_out = scratch / "s2-full-out"
        with BrokerHandle(dataset_root, s2_full_out, scratch / "s2-etl.db") as broker:
            gate_id = "tech-gate-s2-full"
            submit_tech_ack(broker.base_url, gate_id, "MS-DEV-00001")
            inp = load_device_input(
                dataset_root,
                "MS-DEV-00001",
                broker_url=broker.base_url,
                run_id="run-s2-full",
                online=True,
                technician_gate_id=gate_id,
            )
            f = scratch / "s2-full-input.json"
            f.write_text(json.dumps(inp))
            rep = parse_json_output(
                run_cmd(
                    [
                        str(RIPPFLOW),
                        "edge",
                        "run",
                        "--workflow-def",
                        "workflow.json",
                        "--handlers",
                        "handlers.json",
                        "--db",
                        str(scratch / "s2-full.db"),
                        "--input",
                        str(f),
                        "--json",
                    ]
                ).stdout
            )
            assert rep["status"] == "completed"
            rec = read_service_record(s2_full_out)
            assert rec["resolutionRoute"] == "local_deterministic"
            assert rec["cloudAnalysisUsed"] is False
            assert rec["mode"] == "offline_resolved"
            assert rec["finalStatus"] == "resolved"
            _, llm_stats = http_json("GET", f"{broker.base_url}/v1/llm/stats")
            assert llm_stats["totalFreshCalls"] == 0, f"expected 0 LLM calls, got {llm_stats}"
            harness = verify_diagnostics_harness(s2_full_out)
            results["scenario2_local_deterministic_offline"] = {
                "passed": True,
                "standaloneOfflineEdgeMs": s2_offline_ms,
                "airGapBoundaryProbeDenied": True,
                "airGapErrorCode": probe_res["errorCode"],
                "llmFreshCalls": llm_stats["totalFreshCalls"],
                "autonomousActuationAttempted": False,
                "harnessPassed": harness["passed"],
            }
            print(
                f"    PASS ({s2_offline_ms} ms standalone offline): 0 LLM calls, Wasmtime denied http_invoke ({probe_res['errorCode']})"
            )

        # ── Scenario 3: Cloud-assisted diagnosis (MS-DEV-00002 / E-VAC-204, online) ──
        print("==> [3/9] Scenario 3: Cloud-assisted diagnosis (MS-DEV-00002 / E-VAC-204, online)")
        s3_out = scratch / "s3-out"
        s3_worker_addr = scratch / "s3-worker.addr"
        s3_worker_db = scratch / "s3-worker.sqlite"
        clean_worker_env = {
            k: v
            for k, v in os.environ.items()
            if not (k.startswith("AWS_") or k in ("OPENAI_API_KEY", "GOOGLE_GEMINI_API_KEY", "GEMINI_API_KEY"))
        }
        worker_proc = subprocess.Popen(
            [
                str(RF_LLM_WORKER),
                "--bind",
                "127.0.0.1:0",
                "--mode",
                "mock",
                "--jobs-db",
                str(s3_worker_db),
                "--addr-file",
                str(s3_worker_addr),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            env=clean_worker_env,
        )
        worker_url = ""
        try:
            deadline = time.time() + 10.0
            while time.time() < deadline:
                if s3_worker_addr.is_file():
                    candidate = s3_worker_addr.read_text().strip()
                    if candidate:
                        st_h, body_h = http_json("GET", f"{candidate}/health")
                        if st_h == 200 and body_h.get("ok"):
                            worker_url = candidate
                            break
                time.sleep(0.03)
            assert worker_url, "timed out starting mock rf-llm-worker for Scenario 3"
            with BrokerHandle(dataset_root, s3_out, scratch / "s3-etl.db") as broker:
                gate_id = "tech-gate-s3-cloud"
                submit_tech_ack(broker.base_url, gate_id, "MS-DEV-00002")
                inp = load_device_input(
                    dataset_root,
                    "MS-DEV-00002",
                    broker_url=broker.base_url,
                    run_id="run-s3-cloud",
                    online=True,
                    technician_gate_id=gate_id,
                )
                f = scratch / "s3-input.json"
                f.write_text(json.dumps(inp))
                t0 = time.perf_counter()
                rep = parse_json_output(
                    run_cmd(
                        [
                            str(RIPPFLOW),
                            "dev",
                            "workflow.yaml",
                            "--handlers",
                            "handlers.json",
                            "--input",
                            str(f),
                            "--json",
                        ],
                        env={"RF_MOCK_LLM_WORKER_URL": worker_url},
                    ).stdout
                )
                s3_ms = round((time.perf_counter() - t0) * 1000, 2)
                assert rep["status"] == "completed"
                rec = read_service_record(s3_out)
                assert rec["deviceId"] == "MS-DEV-00002"
                assert rec["faultCode"] == "E-VAC-204"
                assert rec["resolutionRoute"] == "cloud_assisted"
                assert rec["cloudAnalysisUsed"] is True
                assert rec["deferredSyncQueued"] is False
                assert rec["finalStatus"] == "resolved"
                assert rec["escalated"] is False
                assert rec["llmProviderMode"] == "deterministic_mock"
                _, w_stats = http_json("GET", f"{worker_url}/v1/worker/stats")
                budget_snap = w_stats["budgetSnapshot"]
                assert w_stats["providerSubmissions"] == 1
                assert budget_snap["committedMicroUsd"] > 0
                assert budget_snap["outstandingReservedMicroUsd"] == 0
                harness = verify_diagnostics_harness(s3_out)
                results["scenario3_cloud_assisted_diagnosis"] = {
                    "passed": True,
                    "elapsedMs": s3_ms,
                    "cloudAnalysisUsed": True,
                    "llmFreshCalls": w_stats["providerSubmissions"],
                    "budgetCommittedMicroUsd": budget_snap["committedMicroUsd"],
                    "budgetEnforcementScope": budget_snap["enforcementScope"],
                    "finalStatus": rec["finalStatus"],
                    "harnessPassed": harness["passed"],
                }
                print(
                    f"    PASS ({s3_ms} ms): cloud async LLM invoked (cost={budget_snap['committedMicroUsd']} micro-USD), verified & resolved"
                )
        finally:
            worker_proc.terminate()
            try:
                worker_proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                worker_proc.kill()
                worker_proc.wait(timeout=3)

        # ── Scenario 4: Network outage before cloud analysis (online: false -> deferredSyncQueued) ──
        print("==> [4/9] Scenario 4: Network outage before cloud analysis (graceful offline degradation)")
        s4_out = scratch / "s4-out"
        with BrokerHandle(dataset_root, s4_out, scratch / "s4-etl.db") as broker:
            # Part A: payload online=false
            gate_id_a = "tech-gate-s4a"
            submit_tech_ack(broker.base_url, gate_id_a, "MS-DEV-00002")
            inp_a = load_device_input(
                dataset_root,
                "MS-DEV-00002",
                broker_url=broker.base_url,
                run_id="run-s4a-offline",
                online=False,
                technician_gate_id=gate_id_a,
            )
            fa = scratch / "s4a-input.json"
            fa.write_text(json.dumps(inp_a))
            rep_a = parse_json_output(
                run_cmd(
                    [str(RIPPFLOW), "dev", "workflow.json", "--handlers", "handlers.json", "--input", str(fa), "--json"]
                ).stdout
            )
            assert rep_a["status"] == "completed"
            rec_a = read_service_record(s4_out)
            assert rec_a["cloudAnalysisUsed"] is False
            assert rec_a["deferredSyncQueued"] is True
            assert rec_a["deferredReason"] == "network_offline_before_cloud_analysis"
            assert rec_a["mode"] == "degraded_offline_interim"
            assert len(rec_a["recommendedProcedure"]) >= 3
            harness_a = verify_diagnostics_harness(s4_out)

            # Part B: payload online=true, but broker connectivity toggled offline
            http_json("POST", f"{broker.base_url}/v1/devices/connectivity", {"deviceId": "MS-DEV-00002", "online": False})
            gate_id_b = "tech-gate-s4b"
            submit_tech_ack(broker.base_url, gate_id_b, "MS-DEV-00002")
            inp_b = load_device_input(
                dataset_root,
                "MS-DEV-00002",
                broker_url=broker.base_url,
                run_id="run-s4b-broker-offline",
                online=True,
                technician_gate_id=gate_id_b,
            )
            fb = scratch / "s4b-input.json"
            fb.write_text(json.dumps(inp_b))
            rep_b = parse_json_output(
                run_cmd(
                    [str(RIPPFLOW), "dev", "workflow.json", "--handlers", "handlers.json", "--input", str(fb), "--json"]
                ).stdout
            )
            assert rep_b["status"] == "completed"
            rec_b = read_service_record(s4_out)
            assert rec_b["cloudAnalysisUsed"] is False
            assert rec_b["deferredSyncQueued"] is True
            assert rec_b["deferredReason"] == "broker_reported_offline"
            _, llm_stats = http_json("GET", f"{broker.base_url}/v1/llm/stats")
            assert llm_stats["totalFreshCalls"] == 0
            harness_b = verify_diagnostics_harness(s4_out)
            results["scenario4_network_outage_before_cloud"] = {
                "passed": True,
                "payloadOfflineDeferred": True,
                "brokerOfflineDeferred": True,
                "llmFreshCalls": 0,
                "harnessPassed": harness_a["passed"] and harness_b["passed"],
            }
            print("    PASS: both payload-offline and broker-offline degraded safely with deferredSyncQueued=true & 0 LLM calls")

        # ── Scenario 5: Network outage during workflow execution (injected HTTP 503 during cloud LLM) ──
        print("==> [5/9] Scenario 5: Network outage during workflow execution (injected HTTP 503)")
        s5_out = scratch / "s5-out"
        with BrokerHandle(dataset_root, s5_out, scratch / "s5-etl.db") as broker:
            # Part A: Transient 1-hit HTTP 503 -> automatic retry recovery
            http_json(
                "POST",
                f"{broker.base_url}/v1/faults/add",
                {
                    "ruleId": "s5-transient-503",
                    "boundary": "during_guest",
                    "targetPattern": "equipment_diagnose",
                    "triggerHits": [1],
                    "action": "http503_outage",
                },
            )
            gate_5a = "tech-gate-s5a"
            submit_tech_ack(broker.base_url, gate_5a, "MS-DEV-00002")
            inp_5a = load_device_input(
                dataset_root,
                "MS-DEV-00002",
                broker_url=broker.base_url,
                run_id="run-s5a-503-retry",
                online=True,
                strict_cloud_required=True,
                technician_gate_id=gate_5a,
            )
            f5a = scratch / "s5a-input.json"
            f5a.write_text(json.dumps(inp_5a))
            rep_5a = parse_json_output(
                run_cmd(
                    [str(RIPPFLOW), "dev", "workflow.json", "--handlers", "handlers.json", "--input", str(f5a), "--json"]
                ).stdout
            )
            assert rep_5a["status"] == "completed"
            rec_5a = read_service_record(s5_out)
            assert rec_5a["cloudAnalysisUsed"] is True
            assert rec_5a["finalStatus"] == "resolved"
            _, fault_events_a = http_json("GET", f"{broker.base_url}/v1/faults/events")
            assert len(fault_events_a["events"]) == 1
            retry_events = [e for e in rep_5a["events"] if e.get("event") == "handler_attempt_failed"]
            assert len(retry_events) == 1, f"expected 1 retry event, got {retry_events}"
            harness_5a = verify_diagnostics_harness(s5_out)

            # Part B: Persistent 503 -> safe offline degradation after retry
            http_json("POST", f"{broker.base_url}/v1/faults/clear", {})
            http_json(
                "POST",
                f"{broker.base_url}/v1/faults/add",
                {
                    "ruleId": "s5-sustained-503",
                    "boundary": "during_guest",
                    "targetPattern": "equipment_diagnose",
                    "triggerHits": [1, 2, 3],
                    "action": "http503_outage",
                },
            )
            gate_5b = "tech-gate-s5b"
            submit_tech_ack(broker.base_url, gate_5b, "MS-DEV-00002")
            inp_5b = load_device_input(
                dataset_root,
                "MS-DEV-00002",
                broker_url=broker.base_url,
                run_id="run-s5b-503-degrade",
                online=True,
                strict_cloud_required=False,
                technician_gate_id=gate_5b,
            )
            f5b = scratch / "s5b-input.json"
            f5b.write_text(json.dumps(inp_5b))
            rep_5b = parse_json_output(
                run_cmd(
                    [str(RIPPFLOW), "dev", "workflow.json", "--handlers", "handlers.json", "--input", str(f5b), "--json"]
                ).stdout
            )
            assert rep_5b["status"] == "completed"
            rec_5b = read_service_record(s5_out)
            assert rec_5b["cloudAnalysisUsed"] is False
            assert rec_5b["deferredSyncQueued"] is True
            assert rec_5b["mode"] == "degraded_offline_interim"
            harness_5b = verify_diagnostics_harness(s5_out)
            results["scenario5_network_outage_during_execution"] = {
                "passed": True,
                "transient503RecoveredOnRetry": True,
                "sustained503DegradedGracefully": True,
                "harnessPassed": harness_5a["passed"] and harness_5b["passed"],
            }
            print("    PASS: transient HTTP 503 recovered via retry AND sustained HTTP 503 degraded safely")

        # ── Scenario 6: Device restart (edge run --db interrupted -> edge recover --db) ──
        print("==> [6/9] Scenario 6: Device restart (SQLite WAL checkpoint -> rippflow edge recover --db)")
        s6_out = scratch / "s6-out"
        s6_db = scratch / "s6-device.db"
        with BrokerHandle(dataset_root, s6_out, scratch / "s6-etl.db") as broker:
            gate_6 = "tech-gate-s6-restart"
            submit_tech_ack(broker.base_url, gate_6, "MS-DEV-00002")
            # Inject sustained 503 so cloud-assisted-analysis fails AFTER local-threshold-triage commits to SQLite WAL
            http_json(
                "POST",
                f"{broker.base_url}/v1/faults/add",
                {
                    "ruleId": "s6-pre-reboot-outage",
                    "boundary": "during_guest",
                    "targetPattern": "equipment_diagnose",
                    "triggerHits": [1, 2, 3],
                    "action": "http503_outage",
                },
            )
            inp_6 = load_device_input(
                dataset_root,
                "MS-DEV-00002",
                broker_url=broker.base_url,
                run_id="run-s6-restart",
                online=True,
                strict_cloud_required=True,
                technician_gate_id=gate_6,
            )
            f6 = scratch / "s6-input.json"
            f6.write_text(json.dumps(inp_6))
            pre_reboot = run_cmd(
                [
                    str(RIPPFLOW),
                    "edge",
                    "run",
                    "--workflow-def",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--db",
                    str(s6_db),
                    "--input",
                    str(f6),
                    "--json",
                ],
                check=False,
            )
            assert pre_reboot.returncode != 0, "expected pre-reboot edge run to halt on sustained 503"
            assert s6_db.is_file(), "expected SQLite checkpoint database to exist"

            # Verify local-threshold-triage is durably checkpointed in SQLite before reboot
            conn = sqlite3.connect(str(s6_db))
            tables = [r[0] for r in conn.execute("SELECT name FROM sqlite_master WHERE type='table'").fetchall()]
            pre_tasks = conn.execute("SELECT task_status, stage FROM rippflow_tasks").fetchall()
            checkpoint_rows = conn.execute("SELECT phase, status FROM rippflow_barriers").fetchall()
            conn.close()
            assert pre_tasks == [("processing", "cloud-assisted-analysis")], (
                f"expected interrupted processing task at cloud-assisted-analysis, got {pre_tasks}"
            )
            assert checkpoint_rows == [("local-threshold-triage", "completed")], (
                f"expected durable checkpoint for local-threshold-triage, got {checkpoint_rows}"
            )

            # Simulate device restart + restored connectivity
            http_json("POST", f"{broker.base_url}/v1/faults/clear", {})
            t0 = time.perf_counter()
            rec_proc = run_cmd(
                [
                    str(RIPPFLOW),
                    "edge",
                    "recover",
                    "--workflow-def",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--db",
                    str(s6_db),
                    "--tenant",
                    "edge-local",
                    "--json",
                ]
            )
            s6_recover_ms = round((time.perf_counter() - t0) * 1000, 2)
            rec_summary = parse_json_output(rec_proc.stdout)
            assert rec_summary["recoveredTasksCount"] == 1, f"expected 1 recovered task, got {rec_summary}"
            resumed_report = rec_summary["reports"][0]
            assert resumed_report["resumed"] is True
            assert resumed_report["status"] == "completed"
            resumed_ev = next(e for e in resumed_report["events"] if e.get("event") == "workflow_resumed")
            assert resumed_ev["restoredShardCheckpoints"] >= 1
            invoked_phases_on_resume = [
                e["phase"] for e in resumed_report["events"] if e.get("event") == "phase_invoking"
            ]
            assert "local-threshold-triage" not in invoked_phases_on_resume, (
                f"checkpointed phase should NOT re-run on recovery! invoked={invoked_phases_on_resume}"
            )
            assert "cloud-assisted-analysis" in invoked_phases_on_resume
            assert "verify-and-publish" in invoked_phases_on_resume

            rec = read_service_record(s6_out)
            assert rec["cloudAnalysisUsed"] is True
            assert rec["finalStatus"] == "resolved"
            conn = sqlite3.connect(str(s6_db))
            post_tasks = conn.execute("SELECT task_status FROM rippflow_tasks").fetchall()
            post_barriers = sorted(conn.execute("SELECT phase, status FROM rippflow_barriers").fetchall())
            conn.close()
            assert post_tasks == [("completed",)], f"expected completed task in SQLite, got {post_tasks}"
            assert post_barriers == [
                ("cloud-assisted-analysis", "completed"),
                ("local-threshold-triage", "completed"),
                ("verify-and-publish", "completed"),
            ], f"unexpected post-recovery barriers: {post_barriers}"
            harness = verify_diagnostics_harness(s6_out)
            results["scenario6_device_restart_sqlite_recovery"] = {
                "passed": True,
                "recoverElapsedMs": s6_recover_ms,
                "recoveredTasksCount": rec_summary["recoveredTasksCount"],
                "restoredShardCheckpoints": resumed_ev["restoredShardCheckpoints"],
                "invokedPhasesOnResume": invoked_phases_on_resume,
                "sqliteCheckpointTables": tables,
                "sqlitePreRebootCheckpoints": checkpoint_rows,
                "harnessPassed": harness["passed"],
            }
            print(
                f"    PASS ({s6_recover_ms} ms): resumed 1 interrupted task from SQLite WAL ({resumed_ev['restoredShardCheckpoints']} checkpoint restored; skipped local-threshold-triage)"
            )

        # ── Scenario 7: Delayed technician acknowledgement (authenticated async_tool callback) ──
        print("==> [7/9] Scenario 7: Delayed technician acknowledgement (authenticated async_tool callback)")
        s7_out = scratch / "s7-out"
        with BrokerHandle(dataset_root, s7_out, scratch / "s7-etl.db") as broker:
            gate_7 = "tech-gate-s7-async"
            inp_7 = load_device_input(
                dataset_root,
                "MS-DEV-00002",
                broker_url=broker.base_url,
                run_id="run-s7-async-ack",
                online=True,
                technician_gate_id=gate_7,
                technician_delay_ms=1200,
            )
            f7 = scratch / "s7-input.json"
            f7.write_text(json.dumps(inp_7))
            t0 = time.perf_counter()
            rep_7 = parse_json_output(
                run_cmd(
                    [
                        str(RIPPFLOW),
                        "dev",
                        "workflow.async.yaml",
                        "--handlers",
                        "handlers.json",
                        "--input",
                        str(f7),
                        "--json",
                    ]
                ).stdout
            )
            s7_ms = round((time.perf_counter() - t0) * 1000, 2)
            assert rep_7["status"] == "completed"
            suspended = [e for e in rep_7["events"] if e.get("event") == "async_tool_suspended"]
            assert len(suspended) == 1 and suspended[0]["workerCapacityReleased"] is True
            assert s7_ms >= 1000.0, f"expected delayed callback wait >= 1000ms, got {s7_ms}ms"
            rec = read_service_record(s7_out)
            assert rec["technicianAck"]["found"] is True
            assert rec["technicianAck"]["decision"] == "acknowledged"
            assert rec["technicianAck"]["deliveryCount"] == 1
            assert rec["finalStatus"] == "resolved"
            harness = verify_diagnostics_harness(s7_out)
            results["scenario7_delayed_technician_ack"] = {
                "passed": True,
                "elapsedMs": s7_ms,
                "workerCapacityReleased": True,
                "technicianDecision": rec["technicianAck"]["decision"],
                "finalStatus": rec["finalStatus"],
                "harnessPassed": harness["passed"],
            }
            print(f"    PASS ({s7_ms} ms): authenticated async_tool callback resumed workflow after technician delay")

        # ── Scenario 8: Duplicate technician event ──
        print("==> [8/9] Scenario 8: Duplicate technician event (idempotent dedup, single service history record)")
        s8_out = scratch / "s8-out"
        with BrokerHandle(dataset_root, s8_out, scratch / "s8-etl.db") as broker:
            gate_8 = "tech-gate-s8-dup"
            first_sub = submit_tech_ack(broker.base_url, gate_8, "MS-DEV-00001", callback_id="tech-dup-1")
            second_sub = submit_tech_ack(broker.base_url, gate_8, "MS-DEV-00001", callback_id="tech-dup-1")
            assert first_sub["duplicateCallback"] is False and first_sub["deliveryCount"] == 1
            assert second_sub["duplicateCallback"] is True and second_sub["deliveryCount"] == 2

            inp_8 = load_device_input(
                dataset_root,
                "MS-DEV-00001",
                broker_url=broker.base_url,
                run_id="run-s8-dup",
                online=True,
                technician_gate_id=gate_8,
            )
            f8 = scratch / "s8-input.json"
            f8.write_text(json.dumps(inp_8))
            rep_8 = parse_json_output(
                run_cmd(
                    [str(RIPPFLOW), "dev", "workflow.json", "--handlers", "handlers.json", "--input", str(f8), "--json"]
                ).stdout
            )
            assert rep_8["status"] == "completed"
            rec = read_service_record(s8_out)
            assert rec["technicianAck"]["deliveryCount"] == 2
            assert rec["technicianAck"]["duplicateEventsObserved"] == 1
            assert rec["finalStatus"] == "resolved"
            _, hist = http_json("GET", f"{broker.base_url}/v1/devices/service-history")
            assert len(hist["records"]) == 1, f"expected single service history record, got {len(hist['records'])}"
            harness = verify_diagnostics_harness(s8_out)
            results["scenario8_duplicate_technician_event"] = {
                "passed": True,
                "duplicateCallbackDetected": True,
                "deliveryCount": rec["technicianAck"]["deliveryCount"],
                "duplicateEventsObserved": rec["technicianAck"]["duplicateEventsObserved"],
                "serviceHistoryRecords": len(hist["records"]),
                "harnessPassed": harness["passed"],
            }
            print("    PASS: duplicateCallback=true detected (deliveryCount=2), single service history record published")

        # ── Scenario 9: Unresolved fault escalation ──
        print("==> [9/9] Scenario 9: Unresolved fault escalation (post-service telemetry still out of tolerance)")
        s9_out = scratch / "s9-out"
        with BrokerHandle(dataset_root, s9_out, scratch / "s9-etl.db") as broker:
            gate_9 = "tech-gate-s9-escalate"
            submit_tech_ack(broker.base_url, gate_9, "MS-DEV-00002")
            st, body = http_json(
                "POST",
                f"{broker.base_url}/v1/devices/post-service-state",
                {"deviceId": "MS-DEV-00002", "resolved": False},
            )
            assert st == 200 and body["resolved"] is False

            inp_9 = load_device_input(
                dataset_root,
                "MS-DEV-00002",
                broker_url=broker.base_url,
                run_id="run-s9-unresolved",
                online=True,
                technician_gate_id=gate_9,
            )
            f9 = scratch / "s9-input.json"
            f9.write_text(json.dumps(inp_9))
            rep_9 = parse_json_output(
                run_cmd(
                    [str(RIPPFLOW), "dev", "workflow.json", "--handlers", "handlers.json", "--input", str(f9), "--json"]
                ).stdout
            )
            assert rep_9["status"] == "completed"
            rec = read_service_record(s9_out)
            assert rec["finalStatus"] == "escalated_unresolved", f"expected escalated_unresolved, got {rec['finalStatus']}"
            assert rec["escalated"] is True
            assert rec["postServiceValidation"]["passed"] is False
            assert len(rec["postServiceValidation"]["violations"]) >= 2
            assert rec["autonomousActuationAttempted"] is False
            harness = verify_diagnostics_harness(s9_out)
            results["scenario9_unresolved_fault_escalation"] = {
                "passed": True,
                "finalStatus": rec["finalStatus"],
                "escalated": rec["escalated"],
                "violationCount": len(rec["postServiceValidation"]["violations"]),
                "autonomousActuationAttempted": False,
                "harnessPassed": harness["passed"],
            }
            print(
                f"    PASS: persistent telemetry breach escalated ({rec['finalStatus']}, {len(rec['postServiceValidation']['violations'])} violations)"
            )

        summary = {
            "app": "ai/equipment-diagnostics",
            "allPassed": True,
            "scenariosPassed": 9,
            "scenariosTotal": 9,
            "results": results,
        }
        print("\n=== ALL 9 SCENARIOS + STATIC VALIDATIONS + RF-CERT-HARNESS PASSED ===")
        print(json.dumps(summary, indent=2))
        return 0
    finally:
        shutil.rmtree(scratch, ignore_errors=True)
        shutil.rmtree(APP_DIR / ".outputs", ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
