#!/usr/bin/env python3
"""End-to-end, failure-injection, and independent certification suite for
Rippflow Reference Application 03 — Insurance Claims Processing (Polyglot Rust + TypeScript WASM).

Executes all static CLI/WASM validations plus all 10 required enterprise scenarios against
real `rippflow dev`, `rippflow edge run --db` / `edge recover --db`, `rf-broker`, and
`rf-cert-harness verify-claims`. All temporary artifacts are created strictly inside `/tmp`.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request

APP_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = APP_DIR.parent.parent
WORKTREE_ROOT = REPO_ROOT.parent

RIPPFLOW_BIN = Path(
    os.environ.get(
        "RIPPFLOW_BIN",
        str(WORKTREE_ROOT / "rippflow-cli/target/release/rippflow"),
    )
)
MERIDIAN_GEN = Path(
    os.environ.get(
        "MERIDIAN_GEN_BIN",
        str(REPO_ROOT / "shared/target/release/meridian-gen"),
    )
)
RF_BROKER = Path(
    os.environ.get(
        "RF_BROKER_BIN",
        str(REPO_ROOT / "shared/target/release/rf-broker"),
    )
)
RF_CERT_HARNESS = Path(
    os.environ.get(
        "RF_CERT_HARNESS_BIN",
        str(REPO_ROOT / "shared/target/release/rf-cert-harness"),
    )
)


def run_cmd(cmd, cwd=None, check=True, timeout=120):
    t0 = time.monotonic()
    proc = subprocess.run(
        [str(c) for c in cmd],
        cwd=str(cwd) if cwd else None,
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    elapsed_ms = round((time.monotonic() - t0) * 1000.0, 2)
    if check and proc.returncode != 0:
        raise RuntimeError(
            f"command failed (rc={proc.returncode}): {' '.join(str(c) for c in cmd)}\n"
            f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return proc, elapsed_ms


def http_json(method: str, url: str, payload=None, timeout: float = 5.0):
    data = None
    headers = {"Accept": "application/json"}
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8")
            return resp.status, json.loads(raw) if raw else {}
    except urllib.error.HTTPError as exc:
        raw = exc.read().decode("utf-8") if exc.fp else ""
        try:
            parsed = json.loads(raw) if raw else {}
        except Exception:
            parsed = {"raw": raw}
        return exc.code, parsed


class BrokerSession:
    def __init__(
        self,
        dataset_root: Path,
        scratch_dir: Path,
        budget_micro_usd: int = 5_000_000,
        budget_tokens: int = 1_000_000,
    ):
        self.dataset_root = dataset_root
        self.output_root = scratch_dir / "output"
        self.output_root.mkdir(parents=True, exist_ok=True)
        self.etl_db = scratch_dir / "etl.db"
        self.addr_file = scratch_dir / "broker.addr"
        self.budget_micro_usd = budget_micro_usd
        self.budget_tokens = budget_tokens
        self.proc = None
        self.base_url = ""

    def __enter__(self):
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
                str(self.budget_tokens),
                "--addr-file",
                str(self.addr_file),
            ],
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
                    break
            if self.proc.poll() is not None:
                err = self.proc.stderr.read() if self.proc.stderr else ""
                raise RuntimeError(f"rf-broker exited early: {err}")
            time.sleep(0.02)
        if not self.base_url:
            raise RuntimeError("timed out waiting for rf-broker addr_file")
        status, health = http_json("GET", f"{self.base_url}/health")
        assert status == 200 and health.get("ok") is True, f"unhealthy broker: {status} {health}"
        return self

    def __exit__(self, exc_type, exc, tb):
        if self.proc is not None and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=3)


def verify_claims_independent(dataset_root: Path, output_root: Path):
    proc, _ = run_cmd(
        [
            RF_CERT_HARNESS,
            "verify-claims",
            "--dataset",
            dataset_root,
            "--output",
            output_root,
        ],
        check=True,
    )
    res = json.loads(proc.stdout)
    assert res.get("passed") is True, f"rf-cert-harness verify-claims failed: {res}"
    return res


def submit_approval(broker_url: str, gate_id: str, decision: str, actor: str, callback_id: str, payload=None):
    status, body = http_json(
        "POST",
        f"{broker_url}/v1/approvals/submit",
        {
            "gateId": gate_id,
            "decision": decision,
            "actor": actor,
            "callbackId": callback_id,
            "payload": payload if payload is not None else {},
        },
    )
    assert status == 200 and body.get("ok") is True, f"approval submit failed: {status} {body}"
    return body


def write_input(path: Path, data: dict) -> Path:
    path.write_text(json.dumps(data, indent=2), encoding="utf-8")
    return path


def parse_last_json_object(raw: str) -> dict:
    raw = raw.strip()
    if not raw:
        return {}
    try:
        return json.loads(raw)
    except json.JSONDecodeError:
        for line in reversed(raw.splitlines()):
            line = line.strip()
            if line.startswith("{") and line.endswith("}"):
                try:
                    return json.loads(line)
                except json.JSONDecodeError:
                    continue
        raise


def run_static_validations():
    checks = {}
    for wf in ("workflow.yaml", "workflow.json", "workflow.edge.json"):
        proc, ms = run_cmd(
            [RIPPFLOW_BIN, "validate", wf, "--handlers", "handlers.json", "--json"],
            cwd=APP_DIR,
        )
        out = json.loads(proc.stdout)
        assert out.get("ok") is True, f"validate {wf} failed: {out}"
        checks[f"validate:{wf}"] = {"ok": True, "elapsedMs": ms, "phases": out["phases"]}

    proc, ms = run_cmd(
        [RIPPFLOW_BIN, "controls", "validate", "workflow.yaml", "--json"],
        cwd=APP_DIR,
    )
    ctrl = json.loads(proc.stdout)
    assert ctrl.get("ok") is True and ctrl.get("hasControls") is True, f"controls validate failed: {ctrl}"
    checks["controls_validate:workflow.yaml"] = {
        "ok": True,
        "elapsedMs": ms,
        "policyDigest": ctrl["policyDigest"],
    }

    proc, ms = run_cmd(
        [RIPPFLOW_BIN, "edge", "validate", "--workflow-def", "workflow.edge.json", "--handlers", "handlers.json", "--json"],
        cwd=APP_DIR,
    )
    edge_val = json.loads(proc.stdout)
    assert edge_val.get("valid") is True, f"edge validate failed: {edge_val}"
    checks["edge_validate:workflow.edge.json"] = {"ok": True, "elapsedMs": ms}

    proc, ms = run_cmd([RIPPFLOW_BIN, "doctor", "--handlers", "handlers.json"], cwd=APP_DIR)
    doc_out = proc.stdout + proc.stderr
    assert "claims.rust" in doc_out and "claims.policy_ts" in doc_out, f"unexpected doctor output: {doc_out}"
    checks["doctor:handlers.json"] = {"ok": True, "elapsedMs": ms}

    for wasm_rel in ("dist/claims_rust.wasm", "dist/policy_ts.wasm"):
        proc, ms = run_cmd([RIPPFLOW_BIN, "wasm", "validate", wasm_rel, "--json"], cwd=APP_DIR)
        wv = json.loads(proc.stdout)
        assert wv.get("ok") is True, f"wasm validate {wasm_rel} failed: {wv}"
        checks[f"wasm_validate:{wasm_rel}"] = {
            "ok": True,
            "sha256": wv["sha256"],
            "sizeBytes": wv["sizeBytes"],
            "compileLatencyUs": wv["compileLatencyUs"],
        }
    return checks


def main():
    for binary in (RIPPFLOW_BIN, MERIDIAN_GEN, RF_BROKER, RF_CERT_HARNESS):
        if not binary.is_file():
            raise FileNotFoundError(f"required binary not found: {binary}")

    report = {
        "app": "ai/insurance-claims",
        "staticValidations": run_static_validations(),
        "scenarios": {},
    }

    with tempfile.TemporaryDirectory(prefix="rf-claims-scenarios-") as tmp_root_str:
        tmp_root = Path(tmp_root_str)
        dataset_dir = tmp_root / "dataset"
        run_cmd(
            [
                MERIDIAN_GEN,
                "generate",
                "--profile",
                "smoke",
                "--domains",
                "claims",
                "--seed",
                "20261203",
                "--out",
                dataset_dir,
            ]
        )

        # ── Scenario 1: Straightforward claim (CLM-2026-00001) ───────────────
        s1_dir = tmp_root / "s01"
        s1_dir.mkdir()
        with BrokerSession(dataset_dir, s1_dir) as broker:
            run_id = "run-s01"
            adj_gate = f"adjuster-{run_id}"
            submit_approval(broker.base_url, adj_gate, "approved", "adjuster-senior-01", "cb-s01")
            inp = write_input(
                s1_dir / "input.json",
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "claimIds": ["CLM-2026-00001"],
                    "adjusterGateId": adj_gate,
                },
            )
            proc, ms = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "dev",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--shards",
                    "CLM-2026-00001",
                    "--input",
                    inp,
                    "--json",
                ],
                cwd=APP_DIR,
            )
            dev_out = parse_last_json_object(proc.stdout)
            assert dev_out.get("status") == "completed", f"s01 failed: {dev_out}"
            summary = json.loads((broker.output_root / "claims-completion-summary.json").read_text())
            c = summary["processedClaims"][0]
            assert c["claimId"] == "CLM-2026-00001"
            assert c["ruleOutcome"] == "eligible_for_adjuster_approval"
            assert c["payoutAuthorized"] is True
            assert c["authorizedPayoutCents"] == c["recommendedPayoutCents"]
            assert c["llmMadeBindingDecision"] is False
            assert c["policyEngineRuntime"] == "typescript-wasm-micro"
            cert = verify_claims_independent(dataset_dir, broker.output_root)
            report["scenarios"]["01_straightforward_claim"] = {
                "passed": True,
                "elapsedMs": ms,
                "recommendedPayoutCents": c["recommendedPayoutCents"],
                "certPassed": cert["passed"],
            }

        # ── Scenario 2: Missing evidence (CLM-2026-00002) pause & resume ─────
        s2_dir = tmp_root / "s02"
        s2_dir.mkdir()
        with BrokerSession(dataset_dir, s2_dir) as broker:
            run_id = "run-s02"
            ev_gate = f"evidence-{run_id}"
            adj_gate = f"adjuster-{run_id}"
            edge_db = s2_dir / "s02.db"
            inp = write_input(
                s2_dir / "input.json",
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "claimIds": ["CLM-2026-00002"],
                    "evidenceGateId": ev_gate,
                    "adjusterGateId": adj_gate,
                    "enforceEvidenceGate": True,
                },
            )
            # First pass halts at TypeScript policy rules waiting for supplemental evidence
            p1, ms1 = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "edge",
                    "run",
                    "--workflow-def",
                    "workflow.edge.json",
                    "--handlers",
                    "handlers.json",
                    "--db",
                    edge_db,
                    "--shards",
                    "CLM-2026-00002",
                    "--input",
                    inp,
                    "--json",
                ],
                cwd=APP_DIR,
                check=False,
            )
            assert p1.returncode != 0, "s02 pass 1 should halt waiting for missing evidence"
            combined1 = p1.stdout + p1.stderr
            assert "EVIDENCE_WAIT_REQUIRED" in combined1, f"expected EVIDENCE_WAIT_REQUIRED, got: {combined1}"
            paused_assess = json.loads(
                (broker.output_root / f"claims-work/{run_id}/policy-assessments.json").read_text()
            )
            a0 = paused_assess["assessments"][0]
            assert a0["ruleOutcome"] == "needs_additional_evidence"
            assert a0["missingEvidence"] == ["repair_invoice"]
            assert a0["needsEvidenceWait"] is True

            _, llm_before = http_json("GET", f"{broker.base_url}/v1/llm/stats")
            assert llm_before["totalFreshCalls"] == 1

            # Deliver supplemental evidence event + human adjuster approval, then recover!
            submit_approval(
                broker.base_url,
                ev_gate,
                "evidence_received",
                "claimant-portal-02",
                "cb-ev-s02",
                {"claimId": "CLM-2026-00002", "documentKind": "repair_invoice"},
            )
            submit_approval(broker.base_url, adj_gate, "approved", "adjuster-senior-02", "cb-adj-s02")

            p2, ms2 = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "edge",
                    "recover",
                    "--workflow-def",
                    "workflow.edge.json",
                    "--handlers",
                    "handlers.json",
                    "--db",
                    edge_db,
                    "--shards",
                    "CLM-2026-00002",
                    "--json",
                ],
                cwd=APP_DIR,
            )
            rec = parse_last_json_object(p2.stdout)
            assert rec.get("recoveredTasksCount") == 1, f"expected 1 recovered task: {rec}"
            _, llm_after = http_json("GET", f"{broker.base_url}/v1/llm/stats")
            assert llm_after["totalFreshCalls"] == 1, f"LLM call duplicated across evidence resume! {llm_after}"
            summary = json.loads((broker.output_root / "claims-completion-summary.json").read_text())
            c = summary["processedClaims"][0]
            assert c["ruleOutcome"] == "needs_additional_evidence"
            assert c["evidenceProvenance"]["supplementalEvidenceReceived"] is True
            assert c["llmMadeBindingDecision"] is False
            cert = verify_claims_independent(dataset_dir, broker.output_root)
            report["scenarios"]["02_missing_evidence"] = {
                "passed": True,
                "pauseMs": ms1,
                "resumeMs": ms2,
                "llmFreshCallsAfterResume": llm_after["totalFreshCalls"],
                "certPassed": cert["passed"],
            }

        # ── Scenario 3: Contradictory documentation (CLM-2026-00003) ─────────
        s3_dir = tmp_root / "s03"
        s3_dir.mkdir()
        with BrokerSession(dataset_dir, s3_dir) as broker:
            run_id = "run-s03"
            adj_gate = f"adjuster-{run_id}"
            submit_approval(broker.base_url, adj_gate, "approved", "adjuster-review-03", "cb-s03")
            inp = write_input(
                s3_dir / "input.json",
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "claimIds": ["CLM-2026-00003"],
                    "adjusterGateId": adj_gate,
                },
            )
            proc, ms = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "dev",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--shards",
                    "CLM-2026-00003",
                    "--input",
                    inp,
                    "--json",
                ],
                cwd=APP_DIR,
            )
            dev_out = parse_last_json_object(proc.stdout)
            assert dev_out.get("status") == "completed"
            summary = json.loads((broker.output_root / "claims-completion-summary.json").read_text())
            c = summary["processedClaims"][0]
            assert c["ruleOutcome"] == "flagged_contradiction_adjuster_review"
            assert c["contradictionDeltaCents"] == 1_850_000, f"unexpected delta: {c}"
            assert "INVOICE_AMOUNT_CONTRADICTION" in c["ruleFlags"]
            assert c["llmMadeBindingDecision"] is False
            cert = verify_claims_independent(dataset_dir, broker.output_root)
            report["scenarios"]["03_contradictory_documentation"] = {
                "passed": True,
                "elapsedMs": ms,
                "contradictionDeltaCents": c["contradictionDeltaCents"],
                "certPassed": cert["passed"],
            }

        # ── Scenario 4: LLM extraction failure (HTTP 503 -> retry recovers) ──
        s4_dir = tmp_root / "s04"
        s4_dir.mkdir()
        with BrokerSession(dataset_dir, s4_dir) as broker:
            run_id = "run-s04"
            adj_gate = f"adjuster-{run_id}"
            submit_approval(broker.base_url, adj_gate, "approved", "adjuster-senior-04", "cb-s04")
            st, f_res = http_json(
                "POST",
                f"{broker.base_url}/v1/faults/add",
                {
                    "ruleId": "claims-extract-503-once",
                    "boundary": "during_guest",
                    "targetPattern": "claims_extract",
                    "triggerHits": [1],
                    "action": "http503_outage",
                },
            )
            assert st == 200 and f_res.get("ok") is True
            inp = write_input(
                s4_dir / "input.json",
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "claimIds": ["CLM-2026-00001"],
                    "adjusterGateId": adj_gate,
                },
            )
            proc, ms = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "dev",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--shards",
                    "CLM-2026-00001",
                    "--input",
                    inp,
                    "--json",
                ],
                cwd=APP_DIR,
            )
            dev_out = parse_last_json_object(proc.stdout)
            assert dev_out.get("status") == "completed"
            retry_events = [e for e in dev_out.get("events", []) if e.get("event") == "handler_attempt_failed"]
            assert len(retry_events) == 1, f"expected 1 retryable attempt failure event: {retry_events}"
            _, fired = http_json("GET", f"{broker.base_url}/v1/faults/events")
            assert len(fired.get("events", [])) == 1
            cert = verify_claims_independent(dataset_dir, broker.output_root)
            report["scenarios"]["04_llm_extraction_503_retry"] = {
                "passed": True,
                "elapsedMs": ms,
                "firedFaults": len(fired["events"]),
                "retryEvents": len(retry_events),
                "certPassed": cert["passed"],
            }

        # ── Scenario 5: Budget exhaustion (fails cleanly with BUDGET_EXHAUSTED)
        s5_dir = tmp_root / "s05"
        s5_dir.mkdir()
        with BrokerSession(dataset_dir, s5_dir, budget_micro_usd=10) as broker:
            run_id = "run-s05"
            adj_gate = f"adjuster-{run_id}"
            submit_approval(broker.base_url, adj_gate, "approved", "adjuster-senior-05", "cb-s05")
            inp = write_input(
                s5_dir / "input.json",
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "claimIds": ["CLM-2026-00001"],
                    "adjusterGateId": adj_gate,
                },
            )
            proc, ms = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "dev",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--shards",
                    "CLM-2026-00001",
                    "--input",
                    inp,
                    "--json",
                ],
                cwd=APP_DIR,
                check=False,
            )
            assert proc.returncode != 0, "s05 should fail cleanly when budget is exhausted"
            combined = proc.stdout + proc.stderr
            assert "BUDGET_EXHAUSTED" in combined, f"expected BUDGET_EXHAUSTED: {combined}"
            _, snap = http_json("GET", f"{broker.base_url}/v1/budget/snapshot")
            assert snap["deniedAdmissions"] >= 1 and snap["committedMicroUsd"] == 0, f"bad budget snap: {snap}"
            assert not (broker.output_root / "claims-completion-summary.json").exists()
            report["scenarios"]["05_budget_exhaustion"] = {
                "passed": True,
                "elapsedMs": ms,
                "deniedAdmissions": snap["deniedAdmissions"],
                "committedMicroUsd": snap["committedMicroUsd"],
            }

        # ── Scenario 6: Delayed adjuster approval (async_tool callback wait) ─
        s6_dir = tmp_root / "s06"
        s6_dir.mkdir()
        with BrokerSession(dataset_dir, s6_dir) as broker:
            run_id = "run-s06"
            adj_gate = f"adjuster-{run_id}"
            ready_marker = s6_dir / "gate_polling.ready"
            inp = write_input(
                s6_dir / "input.json",
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "claimIds": ["CLM-2026-00001"],
                    "adjusterGateId": adj_gate,
                    "adjusterAdapterConfig": {
                        "pollTimeoutMs": 10000,
                        "pollIntervalMs": 40,
                        "readyMarkerFile": str(ready_marker),
                    },
                },
            )

            def delayed_human_approval():
                # Wait until adjuster-approval-gate worker is actively polling (workflow suspended),
                # then simulate a 500 ms delayed human adjuster approval.
                wait_deadline = time.monotonic() + 15.0
                while not ready_marker.is_file() and time.monotonic() < wait_deadline:
                    time.sleep(0.02)
                time.sleep(0.5)
                submit_approval(broker.base_url, adj_gate, "approved", "adjuster-delayed-06", "cb-s06")

            t = threading.Thread(target=delayed_human_approval, daemon=True)
            t.start()
            proc, ms = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "dev",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--shards",
                    "CLM-2026-00001",
                    "--input",
                    inp,
                    "--json",
                ],
                cwd=APP_DIR,
            )
            t.join(timeout=5)
            dev_out = parse_last_json_object(proc.stdout)
            assert dev_out.get("status") == "completed"
            suspended = [e for e in dev_out.get("events", []) if e.get("event") == "async_tool_suspended"]
            assert len(suspended) == 1, f"expected async_tool_suspended event: {dev_out.get('events')}"
            timeline = [p for p in dev_out.get("phaseTimeline", []) if p.get("phase") == "adjuster-approval-gate"]
            wait_ms = timeline[0].get("callbackWaitMs", 0) if timeline else 0
            assert wait_ms >= 150, f"expected measurable delayed callbackWaitMs, got {wait_ms}"
            cert = verify_claims_independent(dataset_dir, broker.output_root)
            report["scenarios"]["06_delayed_adjuster_approval"] = {
                "passed": True,
                "elapsedMs": ms,
                "callbackWaitMs": wait_ms,
                "certPassed": cert["passed"],
            }

        # ── Scenario 7: Duplicate external callbacks (deduplicated) ──────────
        s7_dir = tmp_root / "s07"
        s7_dir.mkdir()
        with BrokerSession(dataset_dir, s7_dir) as broker:
            run_id = "run-s07"
            adj_gate = f"adjuster-{run_id}"
            probe_file = s7_dir / "dup_probe.json"
            submit_approval(broker.base_url, adj_gate, "approved", "adjuster-senior-07", "cb-s07-first")
            inp = write_input(
                s7_dir / "input.json",
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "claimIds": ["CLM-2026-00001"],
                    "adjusterGateId": adj_gate,
                    "adjusterAdapterConfig": {
                        "simulateDuplicateCallback": True,
                        "duplicateProbeFile": str(probe_file),
                    },
                },
            )
            proc, ms = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "dev",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--shards",
                    "CLM-2026-00001",
                    "--input",
                    inp,
                    "--json",
                ],
                cwd=APP_DIR,
            )
            dev_out = parse_last_json_object(proc.stdout)
            assert dev_out.get("status") == "completed"
            # Give worker brief moment to flush post-callback duplicate probe file
            deadline = time.monotonic() + 2.0
            while not probe_file.is_file() and time.monotonic() < deadline:
                time.sleep(0.02)
            assert probe_file.is_file(), "duplicate callback probe file not written"
            probe = json.loads(probe_file.read_text())
            broker_dup = probe["brokerDuplicateSubmission"]["body"]
            assert broker_dup["duplicateCallback"] is True
            assert broker_dup["committedDecision"] == "approved"
            assert broker_dup["deliveryCount"] == 2
            rogue = probe["rogueCallbackRejection"]
            assert rogue["httpStatus"] == 403, f"expected 403 for forged duplicate callback: {rogue}"
            assert len(dev_out.get("callbackRejections", [])) >= 1
            summary = json.loads((broker.output_root / "claims-completion-summary.json").read_text())
            assert summary["adjusterDecision"] == "approved"
            assert summary["callbackDeliveryCount"] == 2
            assert summary["duplicateCallbacksRejected"] >= 1
            assert summary["payoutPackageApproved"] is True
            cert = verify_claims_independent(dataset_dir, broker.output_root)
            report["scenarios"]["07_duplicate_external_callbacks"] = {
                "passed": True,
                "elapsedMs": ms,
                "committedDecision": summary["adjusterDecision"],
                "callbackDeliveryCount": summary["callbackDeliveryCount"],
                "duplicatesRejected": summary["duplicateCallbacksRejected"],
                "rogueCallbackHttpStatus": rogue["httpStatus"],
                "rippflowCallbackRejectionsRecorded": len(dev_out.get("callbackRejections", [])),
                "certPassed": cert["passed"],
            }

        # ── Scenario 8: Restart during long-running wait (edge SQLite recover)
        s8_dir = tmp_root / "s08"
        s8_dir.mkdir()
        with BrokerSession(dataset_dir, s8_dir) as broker:
            run_id = "run-s08"
            adj_gate = f"adjuster-{run_id}"
            edge_db = s8_dir / "s08.db"
            inp = write_input(
                s8_dir / "input.json",
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "claimIds": ["CLM-2026-00001", "CLM-2026-00004"],
                    "adjusterGateId": adj_gate,
                },
            )
            # First run halts fail-closed at assemble-audit-package while prior 3 phases commit to SQLite
            p1, ms1 = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "edge",
                    "run",
                    "--workflow-def",
                    "workflow.edge.json",
                    "--handlers",
                    "handlers.json",
                    "--db",
                    edge_db,
                    "--shards",
                    "CLM-2026-00001,CLM-2026-00004",
                    "--input",
                    inp,
                    "--json",
                ],
                cwd=APP_DIR,
                check=False,
            )
            assert p1.returncode != 0, "s08 pass 1 must fail closed without human adjuster decision"
            assert "ADJUSTER_APPROVAL_REQUIRED" in (p1.stdout + p1.stderr)
            _, llm_before = http_json("GET", f"{broker.base_url}/v1/llm/stats")
            assert llm_before["totalFreshCalls"] == 2

            # Record human adjuster approval after simulated runtime restart
            submit_approval(broker.base_url, adj_gate, "approved", "adjuster-recovery-08", "cb-s08")

            p2, ms2 = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "edge",
                    "recover",
                    "--workflow-def",
                    "workflow.edge.json",
                    "--handlers",
                    "handlers.json",
                    "--db",
                    edge_db,
                    "--shards",
                    "CLM-2026-00001,CLM-2026-00004",
                    "--json",
                ],
                cwd=APP_DIR,
            )
            rec = parse_last_json_object(p2.stdout)
            assert rec.get("recoveredTasksCount") == 1, f"expected 1 recovered task: {rec}"
            _, llm_after = http_json("GET", f"{broker.base_url}/v1/llm/stats")
            assert llm_after["totalFreshCalls"] == 2, f"LLM re-invoked during edge recover! {llm_after}"
            summary = json.loads((broker.output_root / "claims-completion-summary.json").read_text())
            by_id = {c["claimId"]: c for c in summary["processedClaims"]}
            assert by_id["CLM-2026-00004"]["ruleOutcome"] == "capped_to_policy_limit_adjuster_review"
            assert by_id["CLM-2026-00004"]["overLimitExcessCents"] == 2_500_000
            cert = verify_claims_independent(dataset_dir, broker.output_root)
            report["scenarios"]["08_restart_during_long_wait_edge_recover"] = {
                "passed": True,
                "haltMs": ms1,
                "recoverMs": ms2,
                "llmFreshCallsBefore": llm_before["totalFreshCalls"],
                "llmFreshCallsAfter": llm_after["totalFreshCalls"],
                "certPassed": cert["passed"],
            }

        # ── Scenario 9: Claim cancellation prevents payout package approval ──
        s9_dir = tmp_root / "s09"
        s9_dir.mkdir()
        with BrokerSession(dataset_dir, s9_dir) as broker:
            run_id = "run-s09"
            adj_gate = f"adjuster-{run_id}"
            submit_approval(
                broker.base_url,
                adj_gate,
                "cancelled",
                "claims-ops-cancel-09",
                "cb-s09",
                {"reason": "claimant_withdrew_claim"},
            )
            inp = write_input(
                s9_dir / "input.json",
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "claimIds": ["CLM-2026-00001"],
                    "adjusterGateId": adj_gate,
                },
            )
            proc, ms = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "dev",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--shards",
                    "CLM-2026-00001",
                    "--input",
                    inp,
                    "--json",
                ],
                cwd=APP_DIR,
            )
            dev_out = parse_last_json_object(proc.stdout)
            assert dev_out.get("status") == "completed"
            summary = json.loads((broker.output_root / "claims-completion-summary.json").read_text())
            c = summary["processedClaims"][0]
            assert summary["adjusterDecision"] == "cancelled"
            assert summary["payoutPackageApproved"] is False
            assert c["payoutAuthorized"] is False
            assert c["authorizedPayoutCents"] == 0
            assert c["finalDisposition"] == "cancelled_no_payout"
            assert c["llmMadeBindingDecision"] is False
            report["scenarios"]["09_claim_cancellation"] = {
                "passed": True,
                "elapsedMs": ms,
                "payoutPackageApproved": summary["payoutPackageApproved"],
                "finalDisposition": c["finalDisposition"],
            }

        # ── Scenario 10: Timeout escalation (no autonomous approval!) ────────
        s10_dir = tmp_root / "s10"
        s10_dir.mkdir()
        with BrokerSession(dataset_dir, s10_dir) as broker:
            run_id = "run-s10"
            adj_gate = f"adjuster-{run_id}"
            inp = write_input(
                s10_dir / "input.json",
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "claimIds": ["CLM-2026-00001"],
                    "adjusterGateId": adj_gate,
                    "adjusterAdapterConfig": {"pollTimeoutMs": 400, "pollIntervalMs": 40},
                },
            )
            proc, ms = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "dev",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--shards",
                    "CLM-2026-00001",
                    "--input",
                    inp,
                    "--json",
                ],
                cwd=APP_DIR,
            )
            dev_out = parse_last_json_object(proc.stdout)
            assert dev_out.get("status") == "completed"
            summary = json.loads((broker.output_root / "claims-completion-summary.json").read_text())
            c = summary["processedClaims"][0]
            assert summary["adjusterDecision"] == "escalated_timeout"
            assert summary["adjusterActor"] == "system:sla-escalation-timer"
            assert summary["payoutPackageApproved"] is False
            assert summary["autonomousApprovalAttempted"] is False
            assert c["payoutAuthorized"] is False
            assert c["authorizedPayoutCents"] == 0
            assert c["finalDisposition"] == "escalated_timeout"
            assert c["llmMadeBindingDecision"] is False
            report["scenarios"]["10_timeout_escalation"] = {
                "passed": True,
                "elapsedMs": ms,
                "adjusterDecision": summary["adjusterDecision"],
                "payoutPackageApproved": summary["payoutPackageApproved"],
                "finalDisposition": c["finalDisposition"],
            }

        # ── Full 10-Claim Smoke Batch Verification ───────────────────────────
        batch_dir = tmp_root / "smoke10"
        batch_dir.mkdir()
        with BrokerSession(dataset_dir, batch_dir) as broker:
            run_id = "run-smoke10"
            adj_gate = f"adjuster-{run_id}"
            all_ids = [f"CLM-2026-{i:05d}" for i in range(1, 11)]
            submit_approval(broker.base_url, adj_gate, "approved", "adjuster-batch-lead", "cb-smoke10")
            inp = write_input(
                batch_dir / "input.json",
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "claimIds": all_ids,
                    "adjusterGateId": adj_gate,
                    "enforceEvidenceGate": False,
                },
            )
            proc, ms = run_cmd(
                [
                    RIPPFLOW_BIN,
                    "dev",
                    "workflow.json",
                    "--handlers",
                    "handlers.json",
                    "--shards",
                    ",".join(all_ids),
                    "--input",
                    inp,
                    "--json",
                ],
                cwd=APP_DIR,
            )
            dev_out = parse_last_json_object(proc.stdout)
            assert dev_out.get("status") == "completed"
            cert = verify_claims_independent(dataset_dir, broker.output_root)
            assert cert["details"]["processedCount"] == 10
            _, budget_snap = http_json("GET", f"{broker.base_url}/v1/budget/snapshot")
            report["smokeBatch10Claims"] = {
                "passed": True,
                "elapsedMs": ms,
                "invocations": dev_out.get("invocations"),
                "processedCount": cert["details"]["processedCount"],
                "committedMicroUsd": budget_snap["committedMicroUsd"],
                "committedTokens": budget_snap["committedTokens"],
                "certPassed": cert["passed"],
            }

    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
