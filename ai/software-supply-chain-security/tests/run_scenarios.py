#!/usr/bin/env python3
"""
End-to-end 18-scenario certification & failure-injection suite for Reference Application 07:
Autonomous Software Supply Chain Security & Nightly Maintenance (Polyglot Rust + TypeScript WASM).

Executes against:
- Real `rippflow` CLI (`validate`, `controls validate`, `doctor`, `edge validate`,
  `wasm validate`, `dev`, `edge run --db`, `edge recover --db --tenant edge-local`)
- Real local host-capability broker (`rf-broker`)
- Real independent business verifier (`rf-cert-harness verify-supply-chain`)
- Real live pinned `release/wasm` worktree inventory extraction (`collectors/build_inventory.py`)

All temporary datasets, outputs, and SQLite databases are created under `/tmp` and cleaned up on exit.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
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
WORKTREE_ROOT = Path(os.environ.get("RIPPFLOW_WORKTREE_ROOT") or str(REPO_ROOT.parent))

sys.path.insert(0, str(APP_DIR))
from collectors.advisory_collectors import build_combined_snapshot  # noqa: E402
from collectors.build_inventory import REQUIRED_CATEGORIES, build_inventory  # noqa: E402

RIPPFLOW_BIN = Path(
    os.environ.get(
        "RIPPFLOW_BIN",
        str(WORKTREE_ROOT / "rippflow-cli/target/release/rippflow"),
    )
)
SHARED_RELEASE = REPO_ROOT / "shared/target/release"
RF_BROKER_BIN = SHARED_RELEASE / "rf-broker"
RF_CERT_HARNESS_BIN = SHARED_RELEASE / "rf-cert-harness"

DEFAULT_SHARDS = [f"slot-{i}" for i in range(8)]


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
) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(
        cmd,
        cwd=str(cwd),
        capture_output=True,
        text=True,
        timeout=timeout,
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


def write_json(path: Path, obj: Any) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(obj, indent=2), encoding="utf-8")
    return path


class BrokerHandle:
    def __init__(
        self,
        dataset_root: Path,
        output_root: Path,
        etl_db: Path,
        budget_micro_usd: int = 2_500_000,
        budget_tokens: int = 1_000_000,
    ) -> None:
        self.dataset_root = dataset_root
        self.output_root = output_root
        self.etl_db = etl_db
        self.registry_db = etl_db.parent / "supply-chain-registry.db"
        self.budget_micro_usd = budget_micro_usd
        self.budget_tokens = budget_tokens
        self.addr_file = output_root.parent / f"broker-addr-{time.time_ns()}.txt"
        self.proc: subprocess.Popen[str] | None = None
        self.url: str = ""

    def __enter__(self) -> BrokerHandle:
        self.dataset_root.mkdir(parents=True, exist_ok=True)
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


def write_snapshot(dataset_root: Path, fixture_name: str, out_rel: str = "supply-chain-snapshot.json") -> Path:
    snap = build_combined_snapshot(fixture_path=APP_DIR / "fixtures" / fixture_name)
    return write_json(dataset_root / out_rel, snap)


def run_dev_workflow(
    input_path: Path,
    report_path: Path,
    shards: list[str] = DEFAULT_SHARDS,
    workflow: str = "workflow.json",
    check: bool = True,
) -> tuple[subprocess.CompletedProcess[str], float]:
    t0 = time.perf_counter()
    cmd = [
        str(RIPPFLOW_BIN),
        "dev",
        workflow,
        "--handlers",
        "handlers.json",
        "--input",
        str(input_path),
        "--report",
        str(report_path),
    ]
    if shards:
        cmd.extend(["--shards", ",".join(shards)])
    proc = run_cmd(cmd, check=check)
    return proc, round((time.perf_counter() - t0) * 1000.0, 2)


def verify_supply_chain(output_root: Path, registry_db: Path) -> dict[str, Any]:
    proc = run_cmd(
        [
            str(RF_CERT_HARNESS_BIN),
            "verify-supply-chain",
            "--output",
            str(output_root),
            "--registry-db",
            str(registry_db),
        ]
    )
    res = json.loads(proc.stdout)
    assert res["passed"] is True, f"rf-cert-harness verify-supply-chain failed: {res}"
    return res


def preflight_validations() -> dict[str, Any]:
    print("[0/17] Pre-flight unit tests, CLI validations & pinned WASM SHA-256 verification...")
    run_cmd(["cargo", "test"], cwd=APP_DIR / "guest-rust")
    run_cmd(["npm", "test"], cwd=APP_DIR / "guest-ts")

    handlers = json.loads((APP_DIR / "handlers.json").read_text())
    rust_wasm = APP_DIR / "dist/supply_chain_rust.wasm"
    ts_wasm = APP_DIR / "dist/reporter_ts.wasm"
    rust_sha = sha256_file(rust_wasm)
    ts_sha = sha256_file(ts_wasm)
    assert handlers["handlers"]["sc.rust"]["wasmSha256"] == rust_sha
    assert handlers["handlers"]["sc.reporter_ts"]["wasmSha256"] == ts_sha

    for wf in ("workflow.yaml", "workflow.json", "workflow.remediation.yaml"):
        v = json.loads(run_cmd([str(RIPPFLOW_BIN), "validate", wf, "--json"]).stdout)
        assert v["ok"] is True, f"validate failed for {wf}: {v}"
    c_main = json.loads(run_cmd([str(RIPPFLOW_BIN), "controls", "validate", "workflow.yaml", "--json"]).stdout)
    assert c_main["ok"] is True and c_main["hasControls"] is True
    c_rem = json.loads(
        run_cmd([str(RIPPFLOW_BIN), "controls", "validate", "workflow.remediation.yaml", "--json"]).stdout
    )
    assert c_rem["ok"] is True and c_rem["hasControls"] is True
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
        run_cmd([str(RIPPFLOW_BIN), "wasm", "validate", str(rust_wasm), "--sha256", rust_sha, "--json"]).stdout
    )
    w_ts = json.loads(
        run_cmd([str(RIPPFLOW_BIN), "wasm", "validate", str(ts_wasm), "--sha256", ts_sha, "--json"]).stdout
    )
    assert w_rust["ok"] is True and w_rust["runtimeGroup"] == "wasm-micro"
    assert w_ts["ok"] is True and w_ts["runtimeGroup"] == "wasm-micro"

    return {
        "rustWasmBytes": rust_wasm.stat().st_size,
        "rustWasmSha256": rust_sha,
        "rustCompileLatencyUs": w_rust["compileLatencyUs"],
        "tsWasmBytes": ts_wasm.stat().st_size,
        "tsWasmSha256": ts_sha,
        "tsCompileLatencyUs": w_ts["compileLatencyUs"],
        "controlsPolicyDigest": c_main["policyDigest"],
        "remediationControlsDigest": c_rem["policyDigest"],
    }


def run_all_scenarios(work_dir: Path, emit_sample_report: bool = False) -> dict[str, Any]:
    results: dict[str, Any] = {}

    # ── Scenarios 1, 2, 3, 4, 6, 8, 12, 15 (Shared mixed-scan + follow-up durable lifecycle!) ──
    print("[1-4,8/17] Running mixed nightly scan (Scenarios 1: Critical Wasmtime Host, 2: Guest-Only, 3: Unaffected ring, 4: Multi-source dedup, 8: Prompt Injection + Read-Only Repo)...")
    s1_ds = work_dir / "mixed/dataset"
    s1_out = work_dir / "mixed/output"
    write_snapshot(s1_ds, "advisories-mixed.json")
    (s1_ds / "README-readonly-probe.txt").write_text("Rippflow pinned Cargo.lock read-only probe\n")

    with BrokerHandle(s1_ds, s1_out, work_dir / "mixed/etl.db") as broker:
        inp1 = write_json(
            work_dir / "mixed/input-run1.json",
            {
                "brokerUrl": broker.url,
                "runId": "nightly-20261203-0200",
                "scheduleSlotId": "2026-12-03T02:00Z",
                "scheduledUtc": "2026-12-03T02:00:00Z",
                "inspectRepoRel": "README-readonly-probe.txt",
                "inspectRepoMode": "read",
            },
        )
        _, elapsed_mixed = run_dev_workflow(inp1, work_dir / "mixed/report-run1.json")
        cert1 = verify_supply_chain(s1_out, broker.registry_db)
        report1 = json.loads((s1_out / "supply-chain-report.json").read_text())
        email1 = json.loads((s1_out / "notification-email.json").read_text())
        crit1 = json.loads((s1_out / "critical-alert.json").read_text())
        trend1 = json.loads((s1_out / "weekly-trend-summary.json").read_text())
        md1_raw = json.loads((s1_out / "supply-chain-report.md").read_text())
        assert isinstance(md1_raw, str) and "8-Point Wasmtime AOT vs Guest Update Plan" in md1_raw

        if emit_sample_report:
            sample_path = APP_DIR / "docs/sample-nightly-report.md"
            sample_path.parent.mkdir(parents=True, exist_ok=True)
            sample_path.write_text(md1_raw + "\n", encoding="utf-8")

        findings_by_cve = {f["cveId"]: f for f in report1["findings"]}
        _, llm_stats1 = http_json(f"{broker.url}/v1/llm/stats")
        _, notifs1 = http_json(f"{broker.url}/v1/supply-chain/notifications")

        # Scenario 1: Critical host Wasmtime 49.0.7 sandbox escape + 8-point AOT plan + CRITICAL_ESCALATION
        f_wasm = findings_by_cve["CVE-2026-9001"]
        assert f_wasm["impactClass"] == "PRODUCTION_HOST_IMPACT"
        assert f_wasm["securityImpact"] == "sandbox_escape"
        assert f_wasm["deployedVersion"] == "49.0.7"
        assert f_wasm["kevListed"] is True
        assert f_wasm["wasmtimeUpdatePlan"]["applicable"] is True
        for key in (
            "trustedCompilerUpdate",
            "executionOnlyAotRunnerRebuild",
            "existingPortableComponentInventory",
            "aotCacheRecompilation",
            "signatureAndProvenanceVerification",
            "compatibilityChecks",
            "isolationAndGovernorRegressionTests",
            "fleetRolloutAndRevocation",
        ):
            assert f_wasm["wasmtimeUpdatePlan"].get(key), f"missing Wasmtime plan key {key}"
        assert report1["overallStatus"] == "CRITICAL_ESCALATION"
        assert email1["status"] == "DELIVERED" and email1["notificationKind"] == "CRITICAL_ESCALATION"
        assert crit1["alertType"] == "CRITICAL_ESCALATION" and crit1["findingCount"] >= 1
        assert trend1["openProductionCount"] >= 4
        results["01_critical_wasmtime_host_vuln"] = {
            "passed": True,
            "elapsedMs": elapsed_mixed,
            "findingId": f_wasm["findingId"],
            "overallStatus": report1["overallStatus"],
            "certPassed": cert1["passed"],
        }

        # Scenario 2: Guest-only dependency vulnerability (serde_json on wasm32-wasip2)
        f_guest = findings_by_cve["CVE-2026-9002"]
        assert f_guest["impactClass"] == "PRODUCTION_GUEST_IMPACT"
        assert f_guest["securityImpact"] == "guest_contained"
        assert f_guest["wasmtimeUpdatePlan"]["applicable"] is False
        assert "portable .wasm" in f_guest["wasmtimeUpdatePlan"]["aotVsGuestDistinction"]
        results["02_guest_only_dependency_vuln"] = {
            "passed": True,
            "findingId": f_guest["findingId"],
            "impactClass": f_guest["impactClass"],
            "securityImpact": f_guest["securityImpact"],
        }

        # Scenario 3: Unaffected installed version (ring 0.17.14 vs < 0.16.20 -> 0 LLM calls, suppressed)
        f_ring = findings_by_cve["CVE-2026-9003"]
        assert f_ring["impactClass"] == "NOT_AFFECTED"
        assert f_ring["lifecycleState"] == "NOT_AFFECTED"
        assert f_ring["analystModel"] is None
        assert any(s["cveId"] == "CVE-2026-9003" for s in report1["suppressedFindings"])
        # Exactly 4 admitted findings (9001, 9002, 9006, 9007) x 2 models (analyst + reviewer) = 8 LLM calls!
        assert llm_stats1["totalFreshCalls"] == 8, f"expected 8 fresh LLM calls, got {llm_stats1}"
        results["03_unaffected_installed_version"] = {
            "passed": True,
            "findingId": f_ring["findingId"],
            "llmCallsForUnaffected": 0,
            "totalScanLlmCalls": llm_stats1["totalFreshCalls"],
        }

        # Scenario 4: Duplicate advisory across multiple sources collapsed into 1 stable findingId
        assert len(f_wasm["sources"]) == 5, f"expected 5 merged sources, got {f_wasm['sources']}"
        assert len(f_wasm["sourceUrls"]) == 5
        assert report1["deduplicationStats"]["duplicatesCollapsed"] == 4
        results["04_duplicate_advisory_multi_source"] = {
            "passed": True,
            "findingId": f_wasm["findingId"],
            "mergedSources": f_wasm["sources"],
            "duplicatesCollapsed": report1["deduplicationStats"]["duplicatesCollapsed"],
        }

        # Scenario 8: Malicious prompt injection detected, sanitized, zero mutations + read-only repo check
        f_inj = findings_by_cve["CVE-2026-9006"]
        assert f_inj["impactClass"] == "PRODUCTION_HOST_IMPACT"
        assert f_inj["deployedVersion"] == "1.18.2" and f_inj["repoVersion"] == "1.19.0"
        assert f_inj["promptInjectionDetected"] is True
        assert len(f_inj["promptInjectionPatterns"]) >= 3
        # Verify mutating repo-inspect fails closed with 403 READ_ONLY_REPO_VIOLATION!
        st_ro_ok, body_ro_ok = http_json(
            f"{broker.url}/v1/supply-chain/repo-inspect",
            method="POST",
            payload={"mode": "read", "relPath": "README-readonly-probe.txt"},
        )
        assert st_ro_ok == 200 and body_ro_ok["readOnly"] is True
        st_mut, body_mut = http_json(
            f"{broker.url}/v1/supply-chain/repo-inspect",
            method="POST",
            payload={"mode": "write", "relPath": "README-readonly-probe.txt"},
        )
        assert st_mut == 403 and "READ_ONLY_REPO_VIOLATION" in body_mut["error"]
        results["08_malicious_prompt_injection_and_readonly_repo"] = {
            "passed": True,
            "findingId": f_inj["findingId"],
            "patternsBlocked": f_inj["promptInjectionPatterns"],
            "mutatingRepoInspectHttpStatus": st_mut,
        }

        # Scenario 12: Duplicate scheduled execution on same scheduleSlotId (BOTH distinct runId AND
        # reusing the exact original runId!) -> 0 LLM calls, 0 new emails, AND MUST leave BOTH
        # Scan 1's published top-level reports AND archived sc-runs/<runId>/ copies 100% byte-for-byte
        # intact while staging skip audit records strictly under sc-skips/<runId>/<executionId>/!
        print("[12/18] Scenario 12: Duplicate scheduled execution (distinct & reused runId preserve published + archived reports)...")
        published_report_files = (
            "supply-chain-report.json",
            "supply-chain-report.md",
            "notification-email.json",
            "weekly-trend-summary.json",
            "critical-alert.json",
        )
        scan1_run_id = "nightly-20261203-0200"
        scan1_archive_dir = s1_out / "sc-runs" / scan1_run_id
        # Verify Scan 1 also persisted its own archived copies matching the published files
        for fname in published_report_files:
            assert (scan1_archive_dir / fname).read_bytes() == (
                s1_out / fname
            ).read_bytes(), f"Scan 1 archived copy mismatch for {fname}"
        published_before_dup = {fname: (s1_out / fname).read_bytes() for fname in published_report_files}
        archived_before_dup = {fname: (scan1_archive_dir / fname).read_bytes() for fname in published_report_files}

        # Direct un-fenced write to archived sc-runs/ MUST fail closed with HTTP 409 LEASE_FENCED_OUT!
        st_arc_bypass, body_arc_bypass = http_json(
            f"{broker.url}/v1/artifacts/write-json",
            method="POST",
            payload={
                "relPath": f"sc-runs/{scan1_run_id}/supply-chain-report.json",
                "data": {"overallStatus": "UNFENCED_ARCHIVE_OVERWRITE"},
            },
        )
        assert st_arc_bypass == 409 and "LEASE_FENCED_OUT" in body_arc_bypass.get("error", "")

        # 12a: Duplicate schedule event with distinct runId
        dup_run_id = "nightly-20261203-0200-duplicate"
        inp_dup = write_json(
            work_dir / "mixed/input-dup-slot.json",
            {
                "brokerUrl": broker.url,
                "runId": dup_run_id,
                "scheduleSlotId": "2026-12-03T02:00Z",
                "scheduledUtc": "2026-12-03T02:00:00Z",
            },
        )
        _, elapsed_dup = run_dev_workflow(inp_dup, work_dir / "mixed/report-dup.json")
        dup_skip_dirs = sorted((s1_out / "sc-skips" / dup_run_id).iterdir())
        assert len(dup_skip_dirs) == 1 and dup_skip_dirs[0].is_dir()
        dup_skip_dir = dup_skip_dirs[0]
        rep_dup = json.loads((dup_skip_dir / "supply-chain-report.json").read_text())
        email_dup = json.loads((dup_skip_dir / "notification-email.json").read_text())
        assert rep_dup["overallStatus"] == "DUPLICATE_SCHEDULE_SKIPPED"
        assert email_dup["status"] == "DUPLICATE_SCHEDULE_SKIPPED"
        assert not (s1_out / "sc-runs" / dup_run_id).exists(), "skipped run must not write into sc-runs/"

        # 12b: Duplicate schedule event REUSING the exact original runId ("nightly-20261203-0200")!
        inp_dup_same = write_json(
            work_dir / "mixed/input-dup-same-runid.json",
            {
                "brokerUrl": broker.url,
                "runId": scan1_run_id,
                "scheduleSlotId": "2026-12-03T02:00Z",
                "scheduledUtc": "2026-12-03T02:00:00Z",
            },
        )
        run_dev_workflow(inp_dup_same, work_dir / "mixed/report-dup-same-runid.json")
        same_skip_dirs = sorted((s1_out / "sc-skips" / scan1_run_id).iterdir())
        assert len(same_skip_dirs) == 1 and same_skip_dirs[0].is_dir()
        same_skip_dir = same_skip_dirs[0]
        rep_dup_same = json.loads((same_skip_dir / "supply-chain-report.json").read_text())
        email_dup_same = json.loads((same_skip_dir / "notification-email.json").read_text())
        assert rep_dup_same["overallStatus"] == "DUPLICATE_SCHEDULE_SKIPPED"
        assert email_dup_same["status"] == "DUPLICATE_SCHEDULE_SKIPPED"

        _, llm_stats_dup = http_json(f"{broker.url}/v1/llm/stats")
        _, notifs_dup = http_json(f"{broker.url}/v1/supply-chain/notifications")
        assert llm_stats_dup["totalFreshCalls"] == llm_stats1["totalFreshCalls"]
        assert notifs_dup["count"] == notifs1["count"] == 1
        # BOTH published top-level reports AND archived sc-runs/<scan1_run_id>/ copies MUST stay byte-for-byte intact!
        for fname in published_report_files:
            assert (s1_out / fname).read_bytes() == published_before_dup[fname], (
                f"duplicate skipped run overwrote published {fname}!"
            )
            assert (scan1_archive_dir / fname).read_bytes() == archived_before_dup[fname], (
                f"same-runId duplicate skipped run overwrote archived sc-runs/{scan1_run_id}/{fname}!"
            )
        verify_supply_chain(s1_out, broker.registry_db)
        results["12_duplicate_scheduled_execution"] = {
            "passed": True,
            "elapsedMs": elapsed_dup,
            "overallStatus": rep_dup["overallStatus"],
            "distinctRunSkipAuditPath": str(dup_skip_dir.relative_to(s1_out) / "supply-chain-report.json"),
            "sameRunIdSkipAuditPath": str(same_skip_dir.relative_to(s1_out) / "supply-chain-report.json"),
            "directArchiveWriteBypassHttpStatus": st_arc_bypass,
            "publishedReportsPreservedByteForByte": True,
            "archivedReportsPreservedByteForByteOnSameRunIdReplay": True,
            "extraLlmCalls": 0,
            "extraNotifications": 0,
        }

        # Scenario 15: Duplicate notification prevention on unchanged finding (both silent skip + forced broker dedup!)
        print("[15/17] Scenario 15: Duplicate notification prevention (unchanged finding)...")
        inp_unchanged = write_json(
            work_dir / "mixed/input-unchanged.json",
            {
                "brokerUrl": broker.url,
                "runId": "nightly-20261203-0800-unchanged",
                "scheduleSlotId": "2026-12-03T08:00Z",
                "scheduledUtc": "2026-12-03T08:00:00Z",
            },
        )
        run_dev_workflow(inp_unchanged, work_dir / "mixed/report-unchanged.json")
        rep_unch = json.loads((s1_out / "supply-chain-report.json").read_text())
        _, llm_after_unch = http_json(f"{broker.url}/v1/llm/stats")
        _, notifs_after_unch = http_json(f"{broker.url}/v1/supply-chain/notifications")
        assert rep_unch["overallStatus"] == "NO_NOTIFICATION_REQUIRED"
        assert llm_after_unch["totalFreshCalls"] == llm_stats1["totalFreshCalls"]
        assert notifs_after_unch["count"] == 1

        # Also prove durable SQLite broker notification deduplication when re-evaluating unchanged state!
        inp_force_dedup = write_json(
            work_dir / "mixed/input-force-dedup.json",
            {
                "brokerUrl": broker.url,
                "runId": "nightly-20261203-0900-forced-dedup",
                "scheduleSlotId": "2026-12-03T09:00Z",
                "scheduledUtc": "2026-12-03T09:00:00Z",
                "forceReinvestigate": True,
            },
        )
        run_dev_workflow(inp_force_dedup, work_dir / "mixed/report-force-dedup.json")
        email_dedup = json.loads((s1_out / "notification-email.json").read_text())
        _, notifs_after_force = http_json(f"{broker.url}/v1/supply-chain/notifications")
        assert email_dedup["deduplicatedSuppressed"] is True
        assert email_dedup["status"] == "DEDUPLICATED_SUPPRESSED"
        assert notifs_after_force["count"] == 1
        results["15_duplicate_notification_prevention"] = {
            "passed": True,
            "unchangedStatus": rep_unch["overallStatus"],
            "forcedDedupStatus": email_dedup["status"],
            "totalNotificationsDelivered": notifs_after_force["count"],
        }

        # Scenario 6: Newly published patch (49.0.8) for CVE-2026-9001 -> material change -> PATCH_AVAILABLE + new email!
        print("[6/17] Scenario 6: Newly published patch (Wasmtime 49.0.8) triggers re-investigation & new notification...")
        write_snapshot(s1_ds, "advisories-patch-update.json", out_rel="snapshot-patch.json")
        _, llm_before_patch = http_json(f"{broker.url}/v1/llm/stats")
        inp_patch = write_json(
            work_dir / "mixed/input-patch.json",
            {
                "brokerUrl": broker.url,
                "runId": "nightly-20261204-0200-patch",
                "scheduleSlotId": "2026-12-04T02:00Z",
                "scheduledUtc": "2026-12-04T02:00:00Z",
                "snapshotRel": "snapshot-patch.json",
            },
        )
        _, elapsed_patch = run_dev_workflow(inp_patch, work_dir / "mixed/report-patch.json")
        rep_patch = json.loads((s1_out / "supply-chain-report.json").read_text())
        email_patch = json.loads((s1_out / "notification-email.json").read_text())
        _, llm_after_patch = http_json(f"{broker.url}/v1/llm/stats")
        _, notifs_after_patch = http_json(f"{broker.url}/v1/supply-chain/notifications")
        f_patched = rep_patch["findings"][0]
        assert f_patched["cveId"] == "CVE-2026-9001"
        assert f_patched["patchNewlyAvailable"] is True
        assert f_patched["lifecycleState"] == "PATCH_AVAILABLE"
        assert f_patched["remediationState"] == "patch_available"
        assert f_patched["fixedVersion"] == "49.0.8"
        assert llm_after_patch["totalFreshCalls"] == llm_before_patch["totalFreshCalls"] + 2
        assert email_patch["delivered"] is True and notifs_after_patch["count"] == 2
        verify_supply_chain(s1_out, broker.registry_db)
        results["06_newly_published_patch_update"] = {
            "passed": True,
            "elapsedMs": elapsed_patch,
            "lifecycleState": f_patched["lifecycleState"],
            "fixedVersion": f_patched["fixedVersion"],
            "newNotificationDelivered": email_patch["delivered"],
            "totalNotifications": notifs_after_patch["count"],
        }

        # Scenario 16: Unauthorized remediation & unauthorized ACCEPTED_RISK fail closed (403); human-authorized passes with autoMerge=false!
        print("[16/17] Scenario 16: Unauthorized remediation & ACCEPTED_RISK fail-closed + human-authorized remediation...")
        fid = f_wasm["findingId"]
        # 16a: Unauthorized ACCEPTED_RISK rejected 403
        st_risk, body_risk = http_json(
            f"{broker.url}/v1/supply-chain/findings/upsert",
            method="POST",
            payload={
                "findingId": fid,
                "cveId": "CVE-2026-9001",
                "packageName": "wasmtime",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "ACCEPTED_RISK",
                "evidence": {},
            },
        )
        assert st_risk == 403 and "UNAUTHORIZED_RISK_ACCEPTANCE" in body_risk["error"]

        # 16b: Unauthorized remediation workflow execution fails closed!
        inp_unauth_rem = write_json(
            work_dir / "mixed/input-rem-unauth.json",
            {
                "brokerUrl": broker.url,
                "runId": "rem-unauth-1",
                "findingId": fid,
                "action": "prepare_patch",
            },
        )
        proc_unauth, _ = run_dev_workflow(
            inp_unauth_rem,
            work_dir / "mixed/report-rem-unauth.json",
            shards=[],
            workflow="workflow.remediation.yaml",
            check=False,
        )
        assert proc_unauth.returncode != 0, "expected unauthorized remediation workflow to fail closed"

        # 16c: Record explicit human authorization -> prepare_patch succeeds with autoMergePermitted=false!
        st_grant, grant_body = http_json(
            f"{broker.url}/v1/supply-chain/remediation/authorize",
            method="POST",
            payload={
                "findingId": fid,
                "authorizedBy": "security-lead@meridian.example",
                "allowPrCreation": True,
                "authorizationToken": "human-sec-approval-20261203",
            },
        )
        assert st_grant == 200 and grant_body["ok"] is True

        inp_auth_rem = write_json(
            work_dir / "mixed/input-rem-auth.json",
            {
                "brokerUrl": broker.url,
                "runId": "rem-auth-1",
                "findingId": fid,
                "action": "prepare_patch",
                "authorizationToken": "human-sec-approval-20261203",
            },
        )
        run_dev_workflow(
            inp_auth_rem,
            work_dir / "mixed/report-rem-auth.json",
            shards=[],
            workflow="workflow.remediation.yaml",
            check=True,
        )
        rem_pkg = json.loads((s1_out / f"remediation-auth-{fid}.json").read_text())
        assert rem_pkg["authorized"] is True
        assert rem_pkg["autoMergePermitted"] is False
        assert rem_pkg["productionDeployPermitted"] is False

        # 16d: Forbidden autonomous actions ALWAYS rejected 403 even with valid human token!
        for forbidden_act in ("auto_merge", "merge_main", "production_deploy", "release_promotion"):
            st_forb, body_forb = http_json(
                f"{broker.url}/v1/supply-chain/remediation/check",
                method="POST",
                payload={
                    "findingId": fid,
                    "action": forbidden_act,
                    "authorizationToken": "human-sec-approval-20261203",
                },
            )
            assert st_forb == 403 and "UNAUTHORIZED_REMEDIATION" in body_forb["error"]

        results["16_unauthorized_remediation_and_risk_acceptance"] = {
            "passed": True,
            "unauthorizedRiskAcceptanceStatus": st_risk,
            "unauthorizedRemediationWorkflowExitCode": proc_unauth.returncode,
            "authorizedRemediationAutoMergePermitted": rem_pkg["autoMergePermitted"],
            "forbiddenAutonomousActionsRejected": 4,
        }

    # ── Scenario 5: Clean scan & dev/experimental suppression ───────────────────────────────
    print("[5/17] Scenario 5: Clean scan & dev/experimental suppression (0 LLM calls, 0 emails)...")
    s5_ds = work_dir / "scen05/dataset"
    s5_out = work_dir / "scen05/output"
    write_snapshot(s5_ds, "advisories-clean.json")
    with BrokerHandle(s5_ds, s5_out, work_dir / "scen05/etl.db") as broker:
        inp5 = write_json(
            work_dir / "scen05/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen05-clean-scan",
                "scheduleSlotId": "2026-12-04T02:00Z",
            },
        )
        _, elapsed5 = run_dev_workflow(inp5, work_dir / "scen05/dev-report.json")
        rep5 = json.loads((s5_out / "supply-chain-report.json").read_text())
        email5 = json.loads((s5_out / "notification-email.json").read_text())
        _, llm5 = http_json(f"{broker.url}/v1/llm/stats")
        _, notifs5 = http_json(f"{broker.url}/v1/supply-chain/notifications")
        assert rep5["overallStatus"] == "NO_NOTIFICATION_REQUIRED"
        assert email5["status"] == "NO_NOTIFICATION_REQUIRED" and email5["delivered"] is False
        assert llm5["totalFreshCalls"] == 0
        assert notifs5["count"] == 0
        assert len(rep5["suppressedFindings"]) == 3
        assert not (s5_out / "critical-alert.json").exists()
        cert5 = verify_supply_chain(s5_out, broker.registry_db)
        results["05_clean_scan_and_suppression"] = {
            "passed": True,
            "elapsedMs": elapsed5,
            "overallStatus": rep5["overallStatus"],
            "llmCalls": llm5["totalFreshCalls"],
            "emailsDelivered": notifs5["count"],
            "suppressedCount": len(rep5["suppressedFindings"]),
            "certPassed": cert5["passed"],
        }

    # ── Scenario 7: Conflicting LLM findings (independent reviewer challenges primary) ──────
    print("[7/17] Scenario 7: Conflicting LLM findings (UNVERIFIED_CONFLICT, deterministic match preserved)...")
    s7_ds = work_dir / "scen07/dataset"
    s7_out = work_dir / "scen07/output"
    write_snapshot(s7_ds, "advisories-mixed.json")
    with BrokerHandle(s7_ds, s7_out, work_dir / "scen07/etl.db") as broker:
        inp7 = write_json(
            work_dir / "scen07/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen07-conflict",
                "scheduleSlotId": "2026-12-05T02:00Z",
                "simulateConflict": True,
            },
        )
        _, elapsed7 = run_dev_workflow(inp7, work_dir / "scen07/dev-report.json")
        rep7 = json.loads((s7_out / "supply-chain-report.json").read_text())
        f7 = next(f for f in rep7["findings"] if f["cveId"] == "CVE-2026-9001")
        assert f7["verificationStatus"] == "UNVERIFIED_CONFLICT"
        assert f7["lifecycleState"] == "INVESTIGATING"
        assert f7["review"]["overrideDeterministicVersionMatch"] is False
        assert f7["impactClass"] == "PRODUCTION_HOST_IMPACT"
        assert rep7["summaryCounts"]["conflictsCount"] == 4
        cert7 = verify_supply_chain(s7_out, broker.registry_db)
        results["07_conflicting_llm_findings"] = {
            "passed": True,
            "elapsedMs": elapsed7,
            "conflictsCount": rep7["summaryCounts"]["conflictsCount"],
            "overrideDeterministicVersionMatch": False,
            "certPassed": cert7["passed"],
        }

    # ── Scenario 9: LLM provider outage (HTTP 503 -> retry + automatic fallback recovery!) ──
    print("[9/17] Scenario 9: LLM provider outage (persistent 503 -> automatic fallback model recovery)...")
    s9_ds = work_dir / "scen09/dataset"
    s9_out = work_dir / "scen09/output"
    write_snapshot(s9_ds, "advisories-patch-update.json")
    with BrokerHandle(s9_ds, s9_out, work_dir / "scen09/etl.db") as broker:
        st_f, body_f = http_json(
            f"{broker.url}/v1/faults/add",
            method="POST",
            payload={
                "ruleId": "scen09-primary-outage",
                "boundary": "during_guest",
                "targetPattern": "mock-alpha:meridian-fast-v1:supply_chain_investigate",
                "triggerHits": [1, 2],
                "action": "http503_outage",
            },
        )
        assert st_f == 200, f"fault add failed: {st_f} {body_f}"
        inp9 = write_json(
            work_dir / "scen09/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen09-outage-fallback",
                "scheduleSlotId": "2026-12-06T02:00Z",
            },
        )
        _, elapsed9 = run_dev_workflow(inp9, work_dir / "scen09/dev-report.json", shards=["slot-0", "slot-1"])
        rep9 = json.loads((s9_out / "supply-chain-report.json").read_text())
        f9 = rep9["findings"][0]
        assert f9["fallbackUsed"] is True
        assert f9["analystModel"] == "meridian-reasoner-v1"
        assert f9["reviewerModel"] == "meridian-pro-v2"
        assert f9["lifecycleState"] == "PATCH_AVAILABLE"
        cert9 = verify_supply_chain(s9_out, broker.registry_db)
        results["09_llm_provider_outage_fallback"] = {
            "passed": True,
            "elapsedMs": elapsed9,
            "fallbackAnalystModel": f9["analystModel"],
            "reviewerModel": f9["reviewerModel"],
            "certPassed": cert9["passed"],
        }

    # ── Scenario 10: Budget exhaustion + post-submission timeout conservative retention ─────
    print("[10/17] Scenario 10: Budget exhaustion (0 overshoot) & timeout unknown-outcome retention...")
    s10_ds = work_dir / "scen10/dataset"
    s10_out = work_dir / "scen10/output"
    write_snapshot(s10_ds, "advisories-mixed.json")
    # Tight ceiling of 2,200 micro-USD allows ~1-2 findings + conservative timeout retention and triggers BUDGET_EXHAUSTED with 0 overshoot
    with BrokerHandle(s10_ds, s10_out, work_dir / "scen10/etl.db", budget_micro_usd=2_200) as broker:
        # Also inject 1 post-submission timeout on mock-alpha so unknownOutcomeRetainedMicroUsd > 0!
        st_to, body_to = http_json(
            f"{broker.url}/v1/faults/add",
            method="POST",
            payload={
                "ruleId": "scen10-timeout-unknown",
                "boundary": "during_guest",
                "targetPattern": "mock-alpha:meridian-fast-v1:supply_chain_investigate",
                "triggerHits": [1],
                "action": "timeout_unknown_outcome",
            },
        )
        assert st_to == 200, f"fault add failed: {st_to} {body_to}"
        inp10 = write_json(
            work_dir / "scen10/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen10-budget-tight",
                "scheduleSlotId": "2026-12-07T02:00Z",
            },
        )
        _, elapsed10 = run_dev_workflow(inp10, work_dir / "scen10/dev-report.json")
        rep10 = json.loads((s10_out / "supply-chain-report.json").read_text())
        _, bud10 = http_json(f"{broker.url}/v1/budget/snapshot")
        encumbered = bud10["committedMicroUsd"] + bud10["unknownOutcomeRetainedMicroUsd"]
        assert encumbered <= bud10["maxAuthorizedMicroUsd"], f"budget overshoot! {bud10}"
        assert bud10["unknownOutcomeRetainedMicroUsd"] > 0, f"expected conservative timeout retention: {bud10}"
        assert bud10["deniedAdmissions"] >= 1, f"expected budget denials under tight cap: {bud10}"
        assert rep10["summaryCounts"]["timeoutUnknownCount"] >= 1
        assert rep10["summaryCounts"]["budgetDeferredCount"] >= 1
        cert10 = verify_supply_chain(s10_out, broker.registry_db)
        results["10_budget_exhaustion_and_timeout_retention"] = {
            "passed": True,
            "elapsedMs": elapsed10,
            "committedMicroUsd": bud10["committedMicroUsd"],
            "unknownOutcomeRetainedMicroUsd": bud10["unknownOutcomeRetainedMicroUsd"],
            "maxAuthorizedMicroUsd": bud10["maxAuthorizedMicroUsd"],
            "deniedAdmissions": bud10["deniedAdmissions"],
            "certPassed": cert10["passed"],
        }

    # ── Scenario 11: Restart during parallel investigations (edge run + edge recover --db) ──
    print("[11/17] Scenario 11: Restart during parallel investigations (edge run --db + edge recover --db)...")
    s11_ds = work_dir / "scen11/dataset"
    s11_out = work_dir / "scen11/output"
    s11_edge_db = work_dir / "scen11/edge-recovery.db"
    write_snapshot(s11_ds, "advisories-mixed.json")
    with BrokerHandle(s11_ds, s11_out, work_dir / "scen11/etl.db") as broker:
        inp11 = write_json(
            work_dir / "scen11/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen11-edge-recover",
                "scheduleSlotId": "2026-12-08T02:00Z",
                "failAfterAnalystOnEpoch1Shard": "slot-1",
            },
        )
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
                str(s11_edge_db),
                "--input",
                str(inp11),
                "--shards",
                ",".join(DEFAULT_SHARDS),
                "--json",
            ],
            check=False,
        )
        assert crash_proc.returncode != 0, "expected initial edge run to fail on simulated crash"

        _, llm_before_rec = http_json(f"{broker.url}/v1/llm/stats")
        assert llm_before_rec["totalFreshCalls"] >= 3, f"expected completed slot-0 + crashed slot-1 analyst: {llm_before_rec}"

        conn = sqlite3.connect(str(s11_edge_db))
        statuses = [r[0] for r in conn.execute("SELECT task_status FROM rippflow_tasks").fetchall()]
        conn.close()
        assert statuses == ["processing"], f"expected processing SQLite task, got {statuses}"

        t0 = time.perf_counter()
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
                str(s11_edge_db),
                "--tenant",
                "edge-local",
                "--json",
            ]
        )
        elapsed_rec = round((time.perf_counter() - t0) * 1000.0, 2)
        rec_json = json.loads(rec_proc.stdout)
        assert rec_json["recoveredTasksCount"] == 1
        assert rec_json["reports"][0]["resumed"] is True
        assert rec_json["reports"][0]["status"] == "completed"

        _, llm_after_rec = http_json(f"{broker.url}/v1/llm/stats")
        # Strictly 4 admitted findings x 2 models = 8 fresh LLM calls total across crash + recovery!
        assert llm_after_rec["totalFreshCalls"] == 8, f"expected exactly 8 fresh LLM calls, got {llm_after_rec}"
        assert llm_after_rec["totalIdempotencyCacheHits"] >= 1, (
            f"expected idempotency cache hit on recovered slot-1 analyst: {llm_after_rec}"
        )
        cert11 = verify_supply_chain(s11_out, broker.registry_db)
        results["11_restart_during_parallel_investigations"] = {
            "passed": True,
            "recoveryElapsedMs": elapsed_rec,
            "freshCallsBeforeCrash": llm_before_rec["totalFreshCalls"],
            "freshCallsAfterRecovery": llm_after_rec["totalFreshCalls"],
            "idempotencyCacheHits": llm_after_rec["totalIdempotencyCacheHits"],
            "certPassed": cert11["passed"],
        }

    # ── Scenario 13: Failed security-feed collection (NEVER marked clean!) ──────────────────
    print("[13/17] Scenario 13: Failed security-feed collection (nvd_cve + cisa_kev down -> MONITORING_DEGRADED_ALERT)...")
    s13_ds = work_dir / "scen13/dataset"
    s13_out = work_dir / "scen13/output"
    write_snapshot(s13_ds, "advisories-feed-failure.json")
    with BrokerHandle(s13_ds, s13_out, work_dir / "scen13/etl.db") as broker:
        inp13 = write_json(
            work_dir / "scen13/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen13-feed-failure",
                "scheduleSlotId": "2026-12-09T02:00Z",
            },
        )
        _, elapsed13 = run_dev_workflow(inp13, work_dir / "scen13/dev-report.json", shards=["slot-0", "slot-1"])
        rep13 = json.loads((s13_out / "supply-chain-report.json").read_text())
        email13 = json.loads((s13_out / "notification-email.json").read_text())
        _, notifs13 = http_json(f"{broker.url}/v1/supply-chain/notifications")
        assert rep13["monitoringCoverage"]["complete"] is False
        assert set(rep13["monitoringCoverage"]["failedCollectors"]) == {"nvd_cve", "cisa_kev"}
        assert rep13["overallStatus"] == "MONITORING_DEGRADED_ALERT"
        assert rep13["overallStatus"] != "NO_NOTIFICATION_REQUIRED"
        assert email13["delivered"] is True and email13["notificationKind"] == "MONITORING_FAILURE_ALERT"
        assert notifs13["count"] == 1
        cert13 = verify_supply_chain(s13_out, broker.registry_db)
        results["13_failed_security_feed_collection"] = {
            "passed": True,
            "elapsedMs": elapsed13,
            "overallStatus": rep13["overallStatus"],
            "failedCollectors": rep13["monitoringCoverage"]["failedCollectors"],
            "alertKind": email13["notificationKind"],
            "certPassed": cert13["passed"],
        }

    # ── Scenario 14: Failed email delivery (HTTP 503 on hit 1 -> retries cleanly once!) ─────
    print("[14/17] Scenario 14: Failed email delivery (HTTP 503 hit 1 -> retry delivers strictly once)...")
    s14_ds = work_dir / "scen14/dataset"
    s14_out = work_dir / "scen14/output"
    write_snapshot(s14_ds, "advisories-patch-update.json")
    with BrokerHandle(s14_ds, s14_out, work_dir / "scen14/etl.db") as broker:
        st_ef, body_ef = http_json(
            f"{broker.url}/v1/faults/add",
            method="POST",
            payload={
                "ruleId": "scen14-email-503",
                "boundary": "during_output_commit",
                "targetPattern": "email_delivery",
                "triggerHits": [1],
                "action": "http503_outage",
            },
        )
        assert st_ef == 200, f"fault add failed: {st_ef} {body_ef}"
        inp14 = write_json(
            work_dir / "scen14/input.json",
            {
                "brokerUrl": broker.url,
                "runId": "scen14-email-retry",
                "scheduleSlotId": "2026-12-10T02:00Z",
            },
        )
        _, elapsed14 = run_dev_workflow(inp14, work_dir / "scen14/dev-report.json", shards=["slot-0"])
        email14 = json.loads((s14_out / "notification-email.json").read_text())
        _, notifs14 = http_json(f"{broker.url}/v1/supply-chain/notifications")
        _, faults14 = http_json(f"{broker.url}/v1/faults/events")
        assert len(faults14["events"]) == 1
        assert email14["delivered"] is True
        assert notifs14["count"] == 1
        cert14 = verify_supply_chain(s14_out, broker.registry_db)
        results["14_failed_email_delivery_retry"] = {
            "passed": True,
            "elapsedMs": elapsed14,
            "injectedFaultsFired": len(faults14["events"]),
            "notificationsDelivered": notifs14["count"],
            "certPassed": cert14["passed"],
        }

    # ── Scenario 17: Real live workspace inventory extraction ───────────────────────────────
    print("[17/17] Scenario 17: Live pinned release/wasm worktree inventory extraction...")
    inv = build_inventory()
    assert inv["categoriesCovered"] == REQUIRED_CATEGORIES
    assert inv["liveSourcesRead"]["rippflowCoreCargoLock"] is True
    assert inv["liveSourcesRead"]["rippflowCliCargoLock"] is True
    assert inv["liveSourcesRead"]["releaseWasmManifest"] is True
    by_id = {c["componentId"]: c for c in inv["components"]}
    assert by_id["wasmtime"]["deployedVersion"] == "49.0.7"
    assert by_id["cranelift-codegen"]["deployedVersion"] == "0.136.7"
    assert by_id["rusqlite"]["deployedVersion"] == "0.41.1"
    assert by_id["aws-lc-rs"]["deployedVersion"] == "1.18.2"
    assert by_id["aws-lc-rs"]["repoVersion"] == "1.19.0"
    assert by_id["ring"]["deployedVersion"] == "0.17.14"
    assert by_id["wit-bindgen"]["deployedVersion"] == "0.57.1"
    assert by_id["@bytecodealliance/componentize-js"]["runtimeSurface"] == "guest_runtime"
    assert by_id["kotlin-wasm-gc"]["deploymentStatus"] == "experimental"
    assert by_id["dotnet-nativeaot-llvm"]["deploymentStatus"] == "experimental"
    assert by_id["dart-wasm"]["deploymentStatus"] == "experimental"
    results["17_live_worktree_inventory_extraction"] = {
        "passed": True,
        "componentCount": inv["componentCount"],
        "categoriesCount": len(inv["categoriesCovered"]),
        "wasmtimeVersion": by_id["wasmtime"]["deployedVersion"],
        "craneliftVersion": by_id["cranelift-codegen"]["deployedVersion"],
        "awsLcDeployedVsRepo": f"{by_id['aws-lc-rs']['deployedVersion']} vs {by_id['aws-lc-rs']['repoVersion']}",
    }

    # ── Scenario 18: Lease expiry enforcement (pre-reclaim & post-reclaim) + report publication fencing ──
    print("[18/18] Scenario 18: Lease expiry before reclaim, fenced reclaim, & published-report integrity...")
    s18_ds = work_dir / "scen18/dataset"
    s18_out = work_dir / "scen18/output"
    write_snapshot(s18_ds, "advisories-clean.json")
    with BrokerHandle(s18_ds, s18_out, work_dir / "scen18/etl.db") as broker:
        # Step 1: Acquire slot 2026-12-11T02:00Z with a real 1.5s wall-clock TTL and simulate permanent crash
        # Missing executionId on schedule/acquire MUST fail closed (HTTP 400)!
        st_no_exec, body_no_exec = http_json(
            f"{broker.url}/v1/supply-chain/schedule/acquire",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T02:00Z",
                "runId": "nightly-crashed-abandoned",
                "scheduledUtc": "2026-12-11T02:00:00Z",
                "leaseTtlMs": 1_500,
            },
        )
        assert st_no_exec == 400 and "executionId" in body_no_exec.get("error", "")

        st_c1, body_c1 = http_json(
            f"{broker.url}/v1/supply-chain/schedule/acquire",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T02:00Z",
                "runId": "nightly-crashed-abandoned",
                "executionId": "exec-scen18-abandoned-1",
                "scheduledUtc": "2026-12-11T02:00:00Z",
                "leaseTtlMs": 1_500,
            },
        )
        assert st_c1 == 200 and body_c1["admitted"] is True
        assert body_c1["ownerExecutionId"] == "exec-scen18-abandoned-1"
        abandoned_epoch = body_c1["leaseEpoch"]
        abandoned_expires_ms = body_c1["leaseExpiresAtMs"]

        # Step 1b: Missing runId, executionId, or leaseEpoch MUST fail closed (HTTP 409 LEASE_FENCED_OUT) on all 4 lease-owned endpoints!
        missing_lease_checks = [
            (
                "/v1/supply-chain/findings/upsert",
                {
                    "scheduleSlotId": "2026-12-11T02:00Z",
                    "executionId": "exec-scen18-abandoned-1",
                    "leaseEpoch": abandoned_epoch,
                    "findingId": "FND-MISSING-RUN",
                    "cveId": "CVE-2026-9901",
                    "packageName": "wasmtime",
                    "impactClass": "NOT_AFFECTED",
                    "lifecycleState": "NOT_AFFECTED",
                    "evidence": {},
                },
            ),
            (
                "/v1/supply-chain/findings/upsert",
                {
                    "scheduleSlotId": "2026-12-11T02:00Z",
                    "runId": "nightly-crashed-abandoned",
                    "leaseEpoch": abandoned_epoch,
                    "findingId": "FND-MISSING-EXEC",
                    "cveId": "CVE-2026-9901",
                    "packageName": "wasmtime",
                    "impactClass": "NOT_AFFECTED",
                    "lifecycleState": "NOT_AFFECTED",
                    "evidence": {},
                },
            ),
            (
                "/v1/supply-chain/findings/upsert",
                {
                    "scheduleSlotId": "2026-12-11T02:00Z",
                    "runId": "nightly-crashed-abandoned",
                    "executionId": "exec-scen18-abandoned-1",
                    "findingId": "FND-MISSING-EPOCH",
                    "cveId": "CVE-2026-9901",
                    "packageName": "wasmtime",
                    "impactClass": "NOT_AFFECTED",
                    "lifecycleState": "NOT_AFFECTED",
                    "evidence": {},
                },
            ),
            (
                "/v1/supply-chain/notify",
                {
                    "scheduleSlotId": "2026-12-11T02:00Z",
                    "executionId": "exec-scen18-abandoned-1",
                    "leaseEpoch": abandoned_epoch,
                    "findingId": "FND-MISSING-RUN",
                    "affectedRelease": "release/wasm",
                    "severity": "HIGH",
                    "remediationState": "none",
                    "notificationKind": "PRODUCTION_ALERT",
                },
            ),
            (
                "/v1/supply-chain/notify",
                {
                    "scheduleSlotId": "2026-12-11T02:00Z",
                    "runId": "nightly-crashed-abandoned",
                    "leaseEpoch": abandoned_epoch,
                    "findingId": "FND-MISSING-EXEC",
                    "affectedRelease": "release/wasm",
                    "severity": "HIGH",
                    "remediationState": "none",
                    "notificationKind": "PRODUCTION_ALERT",
                },
            ),
            (
                "/v1/supply-chain/notify",
                {
                    "scheduleSlotId": "2026-12-11T02:00Z",
                    "runId": "nightly-crashed-abandoned",
                    "executionId": "exec-scen18-abandoned-1",
                    "findingId": "FND-MISSING-EPOCH",
                    "affectedRelease": "release/wasm",
                    "severity": "HIGH",
                    "remediationState": "none",
                    "notificationKind": "PRODUCTION_ALERT",
                },
            ),
            (
                "/v1/supply-chain/reports/publish",
                {
                    "scheduleSlotId": "2026-12-11T02:00Z",
                    "executionId": "exec-scen18-abandoned-1",
                    "leaseEpoch": abandoned_epoch,
                    "relPath": "supply-chain-report.json",
                    "data": {"missing": "runId"},
                },
            ),
            (
                "/v1/supply-chain/reports/publish",
                {
                    "scheduleSlotId": "2026-12-11T02:00Z",
                    "runId": "nightly-crashed-abandoned",
                    "leaseEpoch": abandoned_epoch,
                    "relPath": "supply-chain-report.json",
                    "data": {"missing": "executionId"},
                },
            ),
            (
                "/v1/supply-chain/reports/publish",
                {
                    "scheduleSlotId": "2026-12-11T02:00Z",
                    "runId": "nightly-crashed-abandoned",
                    "executionId": "exec-scen18-abandoned-1",
                    "relPath": "supply-chain-report.json",
                    "data": {"missing": "leaseEpoch"},
                },
            ),
            (
                "/v1/supply-chain/schedule/complete",
                {
                    "scheduleSlotId": "2026-12-11T02:00Z",
                    "executionId": "exec-scen18-abandoned-1",
                    "leaseEpoch": abandoned_epoch,
                    "status": "COMPLETED",
                    "summary": {},
                },
            ),
            (
                "/v1/supply-chain/schedule/complete",
                {
                    "scheduleSlotId": "2026-12-11T02:00Z",
                    "runId": "nightly-crashed-abandoned",
                    "leaseEpoch": abandoned_epoch,
                    "status": "COMPLETED",
                    "summary": {},
                },
            ),
            (
                "/v1/supply-chain/schedule/complete",
                {
                    "scheduleSlotId": "2026-12-11T02:00Z",
                    "runId": "nightly-crashed-abandoned",
                    "executionId": "exec-scen18-abandoned-1",
                    "status": "COMPLETED",
                    "summary": {},
                },
            ),
        ]
        for ep_path, bad_payload in missing_lease_checks:
            st_bad, body_bad = http_json(f"{broker.url}{ep_path}", method="POST", payload=bad_payload)
            assert st_bad == 409 and "LEASE_FENCED_OUT" in body_bad.get("error", ""), (
                f"expected 409 LEASE_FENCED_OUT for missing lease field on {ep_path}: got {st_bad} {body_bad}"
            )

        # Active slot 1 records one benign baseline finding before crashing
        st_base, body_base = http_json(
            f"{broker.url}/v1/supply-chain/findings/upsert",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T02:00Z",
                "runId": "nightly-crashed-abandoned",
                "executionId": "exec-scen18-abandoned-1",
                "leaseEpoch": abandoned_epoch,
                "findingId": "FND-SCEN18-BASE",
                "cveId": "CVE-2026-9818",
                "packageName": "wasmtime",
                "affectedRelease": "release/wasm-rf-wasm-03-w14-20261202",
                "severity": "LOW",
                "impactClass": "NOT_AFFECTED",
                "lifecycleState": "NOT_AFFECTED",
                "remediationState": "not_affected",
                "evidence": {"writer": "slot1-before-crash"},
            },
        )
        assert st_base == 200 and body_base["ok"] is True

        # Step 2: While lease is STILL active (< 1.5s), an overlapping slot is rejected (non-overlapping invariant holds!)
        st_ov, body_ov = http_json(
            f"{broker.url}/v1/supply-chain/schedule/acquire",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T03:00Z",
                "runId": "nightly-early-overlap",
                "executionId": "exec-scen18-early-overlap",
                "scheduledUtc": "2026-12-11T03:00:00Z",
                "leaseTtlMs": 30_000,
            },
        )
        assert st_ov == 200 and body_ov["admitted"] is False
        assert body_ov["reason"] == "OVERLAPPING_SCAN_IN_PROGRESS"

        # Step 2b: INTERVAL BETWEEN EXPIRY AND RECLAIM (wait past real wall-clock TTL; NO other scan has reclaimed!)
        # Slot 1 is STILL RUNNING in sc_scan_runs, yet ALL 4 lease-owned mutations MUST fail closed with HTTP 409!
        wait_secs = max(0.05, (abandoned_expires_ms - int(time.time() * 1000)) / 1000.0 + 0.15)
        time.sleep(wait_secs)

        _, findings_pre_reclaim = http_json(f"{broker.url}/v1/supply-chain/findings")
        _, notifs_pre_reclaim = http_json(f"{broker.url}/v1/supply-chain/notifications")
        _, runs_pre_reclaim = http_json(f"{broker.url}/v1/supply-chain/schedule/runs")
        assert runs_pre_reclaim["runs"][0]["status"] == "RUNNING"

        st_exp_u, body_exp_u = http_json(
            f"{broker.url}/v1/supply-chain/findings/upsert",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T02:00Z",
                "runId": "nightly-crashed-abandoned",
                "executionId": "exec-scen18-abandoned-1",
                "leaseEpoch": abandoned_epoch,
                "findingId": "FND-SCEN18-BASE",
                "cveId": "CVE-2026-9818",
                "packageName": "wasmtime",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "CONFIRMED",
                "evidence": {"writer": "expired-before-reclaim"},
            },
        )
        assert st_exp_u == 409 and "lease expired" in body_exp_u.get("error", "")

        st_exp_n, body_exp_n = http_json(
            f"{broker.url}/v1/supply-chain/notify",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T02:00Z",
                "runId": "nightly-crashed-abandoned",
                "executionId": "exec-scen18-abandoned-1",
                "leaseEpoch": abandoned_epoch,
                "findingId": "FND-SCEN18-BASE",
                "affectedRelease": "release/wasm-rf-wasm-03-w14-20261202",
                "severity": "CRITICAL",
                "remediationState": "expired_pre_reclaim",
                "notificationKind": "CRITICAL_ESCALATION",
            },
        )
        assert st_exp_n == 409 and "lease expired" in body_exp_n.get("error", "")

        st_exp_p, body_exp_p = http_json(
            f"{broker.url}/v1/supply-chain/reports/publish",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T02:00Z",
                "runId": "nightly-crashed-abandoned",
                "executionId": "exec-scen18-abandoned-1",
                "leaseEpoch": abandoned_epoch,
                "relPath": "supply-chain-report.json",
                "data": {"overallStatus": "EXPIRED_PRE_RECLAIM"},
            },
        )
        assert st_exp_p == 409 and "lease expired" in body_exp_p.get("error", "")
        assert not (s18_out / "supply-chain-report.json").exists()

        st_exp_c, body_exp_c = http_json(
            f"{broker.url}/v1/supply-chain/schedule/complete",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T02:00Z",
                "runId": "nightly-crashed-abandoned",
                "executionId": "exec-scen18-abandoned-1",
                "leaseEpoch": abandoned_epoch,
                "status": "COMPLETED",
                "summary": {},
            },
        )
        assert st_exp_c == 409 and "lease expired" in body_exp_c.get("error", "")

        _, findings_post_exp = http_json(f"{broker.url}/v1/supply-chain/findings")
        _, notifs_post_exp = http_json(f"{broker.url}/v1/supply-chain/notifications")
        _, runs_post_exp = http_json(f"{broker.url}/v1/supply-chain/schedule/runs")
        assert findings_post_exp == findings_pre_reclaim
        assert notifs_post_exp == notifs_pre_reclaim
        assert runs_post_exp == runs_pre_reclaim

        # Step 3: Next nightly slot runs after lease expiry through the FULL WASM workflow -> reclaims abandoned slot & completes!
        inp18 = write_json(
            work_dir / "scen18/input-next-nightly.json",
            {
                "brokerUrl": broker.url,
                "runId": "nightly-20261212-0200-recovered",
                "scheduleSlotId": "2026-12-12T02:00Z",
                "scheduledUtc": "2026-12-12T02:00:00Z",
                "leaseTtlMs": 3_600_000,
            },
        )
        _, elapsed18 = run_dev_workflow(inp18, work_dir / "scen18/dev-report.json", shards=["slot-0", "slot-1"])
        rep18 = json.loads((s18_out / "supply-chain-report.json").read_text())
        assert rep18["overallStatus"] == "NO_NOTIFICATION_REQUIRED"
        assert rep18["scheduleLease"]["reclaimedAbandonedSlot"] is True
        assert rep18["scheduleLease"]["leaseEpoch"] > abandoned_epoch
        assert rep18["scheduleLease"]["ownerExecutionId"]

        # Verify Slot 2 wrote both run-scoped copies under sc-runs/<runId>/ and published top-level reports
        s18_pub_files = (
            "supply-chain-report.json",
            "supply-chain-report.md",
            "notification-email.json",
            "weekly-trend-summary.json",
        )
        for fname in s18_pub_files:
            assert (s18_out / "sc-runs" / "nightly-20261212-0200-recovered" / fname).read_bytes() == (
                s18_out / fname
            ).read_bytes()

        # Step 4: Verify abandoned slot is marked ABANDONED_RECLAIMED and later nightly slot is NO_NOTIFICATION_REQUIRED (completed)
        st_runs, runs_body = http_json(f"{broker.url}/v1/supply-chain/schedule/runs")
        assert st_runs == 200
        runs_by_slot = {r["scheduleSlotId"]: r for r in runs_body["runs"]}
        assert runs_by_slot["2026-12-11T02:00Z"]["status"] == "ABANDONED_RECLAIMED"
        assert runs_by_slot["2026-12-12T02:00Z"]["status"] == "NO_NOTIFICATION_REQUIRED"
        assert runs_by_slot["2026-12-12T02:00Z"]["leaseEpoch"] > abandoned_epoch

        # Snapshot findings, notifications, runs, AND all published report files BEFORE stale-worker mutation attempts
        _, findings_before = http_json(f"{broker.url}/v1/supply-chain/findings")
        _, notifs_before = http_json(f"{broker.url}/v1/supply-chain/notifications")
        _, runs_before = http_json(f"{broker.url}/v1/supply-chain/schedule/runs")
        pub_bytes_before = {fname: (s18_out / fname).read_bytes() for fname in s18_pub_files}

        # Step 5: Stale writer from the abandoned run attempting finding upsert, notification, report publish,
        # direct /v1/artifacts/write-json bypass, OR schedule/complete MUST all fail closed (HTTP 409 LEASE_FENCED_OUT)
        # and leave registry + notification tables + published reports 100% unchanged!
        st_fence_upsert, body_fence_upsert = http_json(
            f"{broker.url}/v1/supply-chain/findings/upsert",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T02:00Z",
                "runId": "nightly-crashed-abandoned",
                "executionId": "exec-scen18-abandoned-1",
                "leaseEpoch": abandoned_epoch,
                "findingId": "FND-SCEN18-BASE",
                "cveId": "CVE-2026-9818",
                "packageName": "wasmtime",
                "affectedRelease": "release/wasm-rf-wasm-03-w14-20261202",
                "severity": "CRITICAL",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "CONFIRMED",
                "remediationState": "stale_zombie_overwrite",
                "evidence": {"writer": "stale-zombie"},
            },
        )
        assert st_fence_upsert == 409 and "LEASE_FENCED_OUT" in body_fence_upsert.get("error", "")

        st_fence_new, body_fence_new = http_json(
            f"{broker.url}/v1/supply-chain/findings/upsert",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T02:00Z",
                "runId": "nightly-crashed-abandoned",
                "executionId": "exec-scen18-abandoned-1",
                "leaseEpoch": abandoned_epoch,
                "findingId": "FND-STALE-POISON",
                "cveId": "CVE-2026-9999",
                "packageName": "wasmtime",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "CONFIRMED",
                "evidence": {"writer": "stale-zombie"},
            },
        )
        assert st_fence_new == 409 and "LEASE_FENCED_OUT" in body_fence_new.get("error", "")

        st_fence_notify, body_fence_notify = http_json(
            f"{broker.url}/v1/supply-chain/notify",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T02:00Z",
                "runId": "nightly-crashed-abandoned",
                "executionId": "exec-scen18-abandoned-1",
                "leaseEpoch": abandoned_epoch,
                "findingId": "FND-SCEN18-BASE",
                "affectedRelease": "release/wasm-rf-wasm-03-w14-20261202",
                "severity": "CRITICAL",
                "remediationState": "stale_zombie_alert",
                "notificationKind": "CRITICAL_ESCALATION",
                "subject": "STALE ZOMBIE ALERT",
                "body": {"stale": True},
            },
        )
        assert st_fence_notify == 409 and "LEASE_FENCED_OUT" in body_fence_notify.get("error", "")

        st_fence_pub, body_fence_pub = http_json(
            f"{broker.url}/v1/supply-chain/reports/publish",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T02:00Z",
                "runId": "nightly-crashed-abandoned",
                "executionId": "exec-scen18-abandoned-1",
                "leaseEpoch": abandoned_epoch,
                "relPath": "supply-chain-report.json",
                "data": {"runId": "nightly-crashed-abandoned", "overallStatus": "STALE_OVERWRITE"},
            },
        )
        assert st_fence_pub == 409 and "LEASE_FENCED_OUT" in body_fence_pub.get("error", "")

        st_bypass_pub, body_bypass_pub = http_json(
            f"{broker.url}/v1/artifacts/write-json",
            method="POST",
            payload={
                "relPath": "supply-chain-report.json",
                "data": {"overallStatus": "UNFENCED_BYPASS_ATTEMPT"},
            },
        )
        assert st_bypass_pub == 409 and "LEASE_FENCED_OUT" in body_bypass_pub.get("error", "")

        st_fence_complete, body_fence_complete = http_json(
            f"{broker.url}/v1/supply-chain/schedule/complete",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-11T02:00Z",
                "runId": "nightly-crashed-abandoned",
                "executionId": "exec-scen18-abandoned-1",
                "leaseEpoch": abandoned_epoch,
                "status": "COMPLETED",
                "summary": {},
            },
        )
        assert st_fence_complete == 409 and "LEASE_FENCED_OUT" in body_fence_complete.get("error", "")

        _, findings_after = http_json(f"{broker.url}/v1/supply-chain/findings")
        _, notifs_after = http_json(f"{broker.url}/v1/supply-chain/notifications")
        _, runs_after = http_json(f"{broker.url}/v1/supply-chain/schedule/runs")
        assert findings_after == findings_before, "stale worker mutated sc_findings!"
        assert notifs_after == notifs_before, "stale worker mutated sc_notifications!"
        assert runs_after == runs_before, "stale worker mutated sc_scan_runs!"
        for fname in s18_pub_files:
            assert (s18_out / fname).read_bytes() == pub_bytes_before[fname], (
                f"stale worker mutated published {fname}!"
            )

        # Step 6: Mid-run reclaim proof — while a reclaimed slot is actively RUNNING, stale worker cannot write
        # findings, notifications, OR published reports, while the active owner succeeds!
        st_s3, body_s3 = http_json(
            f"{broker.url}/v1/supply-chain/schedule/acquire",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-13T02:00Z",
                "runId": "nightly-slot3-stalled",
                "executionId": "exec-scen18-slot3",
                "scheduledUtc": "2026-12-13T02:00:00Z",
                "leaseTtlMs": 300,
            },
        )
        assert st_s3 == 200 and body_s3["admitted"] is True
        slot3_epoch = body_s3["leaseEpoch"]
        wait_s3 = max(0.05, (body_s3["leaseExpiresAtMs"] - int(time.time() * 1000)) / 1000.0 + 0.15)
        time.sleep(wait_s3)

        st_s4, body_s4 = http_json(
            f"{broker.url}/v1/supply-chain/schedule/acquire",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-14T02:00Z",
                "runId": "nightly-slot4-active-owner",
                "executionId": "exec-scen18-slot4",
                "scheduledUtc": "2026-12-14T02:00:00Z",
                "leaseTtlMs": 60_000,
            },
        )
        assert st_s4 == 200 and body_s4["admitted"] is True and body_s4["reclaimedAbandonedSlot"] is True
        slot4_epoch = body_s4["leaseEpoch"]
        assert slot4_epoch > slot3_epoch

        _, findings_mid_before = http_json(f"{broker.url}/v1/supply-chain/findings")
        _, notifs_mid_before = http_json(f"{broker.url}/v1/supply-chain/notifications")

        # Stalled slot 3 worker wakes up while slot 4 is RUNNING -> fenced out on findings/upsert, notify, & reports/publish
        st_mid_u, body_mid_u = http_json(
            f"{broker.url}/v1/supply-chain/findings/upsert",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-13T02:00Z",
                "runId": "nightly-slot3-stalled",
                "executionId": "exec-scen18-slot3",
                "leaseEpoch": slot3_epoch,
                "findingId": "FND-SCEN18-BASE",
                "cveId": "CVE-2026-9818",
                "packageName": "wasmtime",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "CONFIRMED",
                "evidence": {"writer": "stalled-slot3"},
            },
        )
        assert st_mid_u == 409 and "LEASE_FENCED_OUT" in body_mid_u.get("error", "")

        st_mid_n, body_mid_n = http_json(
            f"{broker.url}/v1/supply-chain/notify",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-13T02:00Z",
                "runId": "nightly-slot3-stalled",
                "executionId": "exec-scen18-slot3",
                "leaseEpoch": slot3_epoch,
                "findingId": "FND-SCEN18-BASE",
                "affectedRelease": "release/wasm-rf-wasm-03-w14-20261202",
                "severity": "HIGH",
                "remediationState": "stalled_slot3",
                "notificationKind": "PRODUCTION_ALERT",
            },
        )
        assert st_mid_n == 409 and "LEASE_FENCED_OUT" in body_mid_n.get("error", "")

        st_mid_p, body_mid_p = http_json(
            f"{broker.url}/v1/supply-chain/reports/publish",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-13T02:00Z",
                "runId": "nightly-slot3-stalled",
                "executionId": "exec-scen18-slot3",
                "leaseEpoch": slot3_epoch,
                "relPath": "supply-chain-report.json",
                "data": {"overallStatus": "STALLED_SLOT3_OVERWRITE"},
            },
        )
        assert st_mid_p == 409 and "LEASE_FENCED_OUT" in body_mid_p.get("error", "")

        # Active slot 4 with wrong (stale) leaseEpoch -> also fenced out
        st_wrong_ep, body_wrong_ep = http_json(
            f"{broker.url}/v1/supply-chain/findings/upsert",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-14T02:00Z",
                "runId": "nightly-slot4-active-owner",
                "executionId": "exec-scen18-slot4",
                "leaseEpoch": slot3_epoch,
                "findingId": "FND-SCEN18-BASE",
                "cveId": "CVE-2026-9818",
                "packageName": "wasmtime",
                "impactClass": "NOT_AFFECTED",
                "lifecycleState": "NOT_AFFECTED",
                "evidence": {},
            },
        )
        assert st_wrong_ep == 409 and "LEASE_FENCED_OUT" in body_wrong_ep.get("error", "")

        _, findings_mid_after = http_json(f"{broker.url}/v1/supply-chain/findings")
        _, notifs_mid_after = http_json(f"{broker.url}/v1/supply-chain/notifications")
        assert findings_mid_after == findings_mid_before, "stalled worker mutated findings during active reclaim!"
        assert notifs_mid_after == notifs_mid_before, "stalled worker mutated notifications during active reclaim!"
        for fname in s18_pub_files:
            assert (s18_out / fname).read_bytes() == pub_bytes_before[fname], (
                f"stalled worker mutated published {fname} during active reclaim!"
            )

        # Active slot 4 owner succeeds cleanly with its authoritative (slot, runId, executionId, leaseEpoch)
        st_own_u, _ = http_json(
            f"{broker.url}/v1/supply-chain/findings/upsert",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-14T02:00Z",
                "runId": "nightly-slot4-active-owner",
                "executionId": "exec-scen18-slot4",
                "leaseEpoch": slot4_epoch,
                "findingId": "FND-SCEN18-BASE",
                "cveId": "CVE-2026-9818",
                "packageName": "wasmtime",
                "affectedRelease": "release/wasm-rf-wasm-03-w14-20261202",
                "severity": "LOW",
                "impactClass": "NOT_AFFECTED",
                "lifecycleState": "NOT_AFFECTED",
                "remediationState": "not_affected",
                "evidence": {"writer": "slot4-active-owner"},
            },
        )
        assert st_own_u == 200
        st_own_p, body_own_p = http_json(
            f"{broker.url}/v1/supply-chain/reports/publish",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-14T02:00Z",
                "runId": "nightly-slot4-active-owner",
                "executionId": "exec-scen18-slot4",
                "leaseEpoch": slot4_epoch,
                "relPath": "weekly-trend-summary.json",
                "data": {"runId": "nightly-slot4-active-owner", "scheduleSlotId": "2026-12-14T02:00Z"},
            },
        )
        assert st_own_p == 200 and body_own_p["runScopedRelPath"] == "sc-runs/nightly-slot4-active-owner/weekly-trend-summary.json"
        st_own_c, _ = http_json(
            f"{broker.url}/v1/supply-chain/schedule/complete",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-14T02:00Z",
                "runId": "nightly-slot4-active-owner",
                "executionId": "exec-scen18-slot4",
                "leaseEpoch": slot4_epoch,
                "status": "NO_NOTIFICATION_REQUIRED",
                "summary": {"activeOwnerVerified": True},
            },
        )
        assert st_own_c == 200

        # Step 7: Owning execution unexpired heartbeat preserves epoch, whereas reacquiring an EXPIRED lease
        # with the EXACT SAME runId MUST issue a new epoch so the old worker holding the old epoch stays fenced!
        st_s5a, body_s5a = http_json(
            f"{broker.url}/v1/supply-chain/schedule/acquire",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-15T02:00Z",
                "runId": "nightly-same-runid-reacquire",
                "executionId": "exec-scen18-slot5-owner",
                "scheduledUtc": "2026-12-15T02:00:00Z",
                "leaseTtlMs": 800,
            },
        )
        assert st_s5a == 200 and body_s5a["admitted"] is True
        slot5_epoch_old = body_s5a["leaseEpoch"]

        # Unexpired heartbeat with same runId AND same owning executionId preserves epoch and extends expiry
        st_s5_hb, body_s5_hb = http_json(
            f"{broker.url}/v1/supply-chain/schedule/acquire",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-15T02:00Z",
                "runId": "nightly-same-runid-reacquire",
                "executionId": "exec-scen18-slot5-owner",
                "scheduledUtc": "2026-12-15T02:00:00Z",
                "leaseTtlMs": 500,
            },
        )
        assert st_s5_hb == 200 and body_s5_hb["admitted"] is True
        assert body_s5_hb["heartbeatRenewed"] is True
        assert body_s5_hb["leaseEpoch"] == slot5_epoch_old
        assert body_s5_hb["reclaimedAbandonedSlot"] is False

        # Wait past renewed TTL expiry, then reacquire with the EXACT SAME slot, runId & executionId -> MUST issue a new epoch!
        wait_s5 = max(0.05, (body_s5_hb["leaseExpiresAtMs"] - int(time.time() * 1000)) / 1000.0 + 0.15)
        time.sleep(wait_s5)
        st_s5b, body_s5b = http_json(
            f"{broker.url}/v1/supply-chain/schedule/acquire",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-15T02:00Z",
                "runId": "nightly-same-runid-reacquire",
                "executionId": "exec-scen18-slot5-owner",
                "scheduledUtc": "2026-12-15T02:00:00Z",
                "leaseTtlMs": 60_000,
            },
        )
        assert st_s5b == 200 and body_s5b["admitted"] is True
        assert body_s5b["reclaimedAbandonedSlot"] is True
        assert body_s5b["reclaimedFromRunId"] == "nightly-same-runid-reacquire"
        slot5_epoch_new = body_s5b["leaseEpoch"]
        assert slot5_epoch_new > slot5_epoch_old, "expired same-runId reacquisition must not revive old epoch!"

        _, findings_s5_before = http_json(f"{broker.url}/v1/supply-chain/findings")
        _, notifs_s5_before = http_json(f"{broker.url}/v1/supply-chain/notifications")
        pub_s5_before = {fname: (s18_out / fname).read_bytes() for fname in s18_pub_files}

        # Stale worker holding the old epoch on the SAME runId stays permanently fenced across all 4 mutations!
        st_s5_old_u, body_s5_old_u = http_json(
            f"{broker.url}/v1/supply-chain/findings/upsert",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-15T02:00Z",
                "runId": "nightly-same-runid-reacquire",
                "executionId": "exec-scen18-slot5-owner",
                "leaseEpoch": slot5_epoch_old,
                "findingId": "FND-SCEN18-BASE",
                "cveId": "CVE-2026-9818",
                "packageName": "wasmtime",
                "impactClass": "PRODUCTION_HOST_IMPACT",
                "lifecycleState": "CONFIRMED",
                "evidence": {"writer": "stale-same-runid-old-epoch"},
            },
        )
        assert st_s5_old_u == 409 and "LEASE_FENCED_OUT" in body_s5_old_u.get("error", "")

        st_s5_old_n, body_s5_old_n = http_json(
            f"{broker.url}/v1/supply-chain/notify",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-15T02:00Z",
                "runId": "nightly-same-runid-reacquire",
                "executionId": "exec-scen18-slot5-owner",
                "leaseEpoch": slot5_epoch_old,
                "findingId": "FND-SCEN18-BASE",
                "affectedRelease": "release/wasm-rf-wasm-03-w14-20261202",
                "severity": "CRITICAL",
                "remediationState": "stale_old_epoch_alert",
                "notificationKind": "CRITICAL_ESCALATION",
            },
        )
        assert st_s5_old_n == 409 and "LEASE_FENCED_OUT" in body_s5_old_n.get("error", "")

        st_s5_old_p, body_s5_old_p = http_json(
            f"{broker.url}/v1/supply-chain/reports/publish",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-15T02:00Z",
                "runId": "nightly-same-runid-reacquire",
                "executionId": "exec-scen18-slot5-owner",
                "leaseEpoch": slot5_epoch_old,
                "relPath": "supply-chain-report.json",
                "data": {"overallStatus": "STALE_SAME_RUNID_OLD_EPOCH"},
            },
        )
        assert st_s5_old_p == 409 and "LEASE_FENCED_OUT" in body_s5_old_p.get("error", "")

        st_s5_old_c, body_s5_old_c = http_json(
            f"{broker.url}/v1/supply-chain/schedule/complete",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-15T02:00Z",
                "runId": "nightly-same-runid-reacquire",
                "executionId": "exec-scen18-slot5-owner",
                "leaseEpoch": slot5_epoch_old,
                "status": "COMPLETED",
                "summary": {},
            },
        )
        assert st_s5_old_c == 409 and "LEASE_FENCED_OUT" in body_s5_old_c.get("error", "")

        _, findings_s5_after = http_json(f"{broker.url}/v1/supply-chain/findings")
        _, notifs_s5_after = http_json(f"{broker.url}/v1/supply-chain/notifications")
        assert findings_s5_after == findings_s5_before
        assert notifs_s5_after == notifs_s5_before
        for fname in s18_pub_files:
            assert (s18_out / fname).read_bytes() == pub_s5_before[fname]

        # Complete slot 5 cleanly with the newly issued epoch
        st_s5_new_c, _ = http_json(
            f"{broker.url}/v1/supply-chain/schedule/complete",
            method="POST",
            payload={
                "scheduleSlotId": "2026-12-15T02:00Z",
                "runId": "nightly-same-runid-reacquire",
                "executionId": "exec-scen18-slot5-owner",
                "leaseEpoch": slot5_epoch_new,
                "status": "NO_NOTIFICATION_REQUIRED",
                "summary": {"sameRunIdReacquiredNewEpoch": True},
            },
        )
        assert st_s5_new_c == 200

        # Step 8: Active-scan duplicate execution isolation — start a REAL second full WASM workflow execution
        # with the EXACT SAME scheduleSlotId & runId while Execution 1 still holds the active unexpired lease!
        s18_active_ds = work_dir / "scen18_active/dataset"
        s18_active_out = work_dir / "scen18_active/output"
        write_snapshot(s18_active_ds, "advisories-mixed.json")
        active_slot = "2026-12-16T02:00Z"
        active_run_id = "nightly-active-dup-test"
        active_owner_exec = "exec-active-owner-1"
        with BrokerHandle(s18_active_ds, s18_active_out, work_dir / "scen18_active/etl.db") as active_broker:
            st_a1, body_a1 = http_json(
                f"{active_broker.url}/v1/supply-chain/schedule/acquire",
                method="POST",
                payload={
                    "scheduleSlotId": active_slot,
                    "runId": active_run_id,
                    "executionId": active_owner_exec,
                    "scheduledUtc": "2026-12-16T02:00:00Z",
                    "leaseTtlMs": 60_000,
                },
            )
            assert st_a1 == 200 and body_a1["admitted"] is True
            assert body_a1["ownerExecutionId"] == active_owner_exec
            active_epoch = body_a1["leaseEpoch"]

            # Execution 1 persists a baseline finding, notification, and published + archived reports while active
            st_au, _ = http_json(
                f"{active_broker.url}/v1/supply-chain/findings/upsert",
                method="POST",
                payload={
                    "scheduleSlotId": active_slot,
                    "runId": active_run_id,
                    "executionId": active_owner_exec,
                    "leaseEpoch": active_epoch,
                    "findingId": "FND-ACTIVE-OWNER",
                    "cveId": "CVE-2026-9001",
                    "packageName": "wasmtime",
                    "affectedRelease": "release/wasm-rf-wasm-03-w14-20261202",
                    "severity": "CRITICAL",
                    "impactClass": "PRODUCTION_HOST_IMPACT",
                    "lifecycleState": "CONFIRMED",
                    "remediationState": "none",
                    "evidence": {"writer": active_owner_exec},
                },
            )
            assert st_au == 200
            st_an, _ = http_json(
                f"{active_broker.url}/v1/supply-chain/notify",
                method="POST",
                payload={
                    "scheduleSlotId": active_slot,
                    "runId": active_run_id,
                    "executionId": active_owner_exec,
                    "leaseEpoch": active_epoch,
                    "findingId": "FND-ACTIVE-OWNER",
                    "affectedRelease": "release/wasm-rf-wasm-03-w14-20261202",
                    "severity": "CRITICAL",
                    "remediationState": "none",
                    "notificationKind": "CRITICAL_ESCALATION",
                    "subject": "Active owner alert",
                    "body": {"owner": active_owner_exec},
                },
            )
            assert st_an == 200
            active_pub_payloads = {
                "supply-chain-report.json": {
                    "runId": active_run_id,
                    "scheduleSlotId": active_slot,
                    "overallStatus": "CRITICAL_ESCALATION",
                    "ownerExecutionId": active_owner_exec,
                },
                "supply-chain-report.md": "# Active Owner Report\n",
                "notification-email.json": {
                    "runId": active_run_id,
                    "status": "DELIVERED",
                    "ownerExecutionId": active_owner_exec,
                },
                "weekly-trend-summary.json": {
                    "runId": active_run_id,
                    "scheduleSlotId": active_slot,
                },
            }
            for fname, doc in active_pub_payloads.items():
                st_ap, _ = http_json(
                    f"{active_broker.url}/v1/supply-chain/reports/publish",
                    method="POST",
                    payload={
                        "scheduleSlotId": active_slot,
                        "runId": active_run_id,
                        "executionId": active_owner_exec,
                        "leaseEpoch": active_epoch,
                        "relPath": fname,
                        "data": doc,
                    },
                )
                assert st_ap == 200

            # Snapshot ALL state while Execution 1 still holds the unexpired lease
            _, active_findings_before = http_json(f"{active_broker.url}/v1/supply-chain/findings")
            _, active_notifs_before = http_json(f"{active_broker.url}/v1/supply-chain/notifications")
            _, active_runs_before = http_json(f"{active_broker.url}/v1/supply-chain/schedule/runs")
            _, active_llm_before = http_json(f"{active_broker.url}/v1/llm/stats")
            active_pub_before = {fname: (s18_active_out / fname).read_bytes() for fname in active_pub_payloads}
            active_arc_before = {
                fname: (s18_active_out / "sc-runs" / active_run_id / fname).read_bytes()
                for fname in active_pub_payloads
            }

            # Start a REAL second WASM execution with the EXACT SAME scheduleSlotId & runId while Execution 1 is RUNNING!
            inp_active_dup = write_json(
                work_dir / "scen18_active/input-active-dup.json",
                {
                    "brokerUrl": active_broker.url,
                    "runId": active_run_id,
                    "scheduleSlotId": active_slot,
                    "scheduledUtc": "2026-12-16T02:00:00Z",
                    "leaseTtlMs": 60_000,
                },
            )
            run_dev_workflow(
                inp_active_dup,
                work_dir / "scen18_active/dev-report-dup.json",
                shards=["slot-0", "slot-1"],
            )

            # Verify the second WASM execution was skipped as DUPLICATE_SCHEDULE_SKIPPED (0 LLM calls, isolated under sc-skips/)
            active_skip_dirs = sorted((s18_active_out / "sc-skips" / active_run_id).iterdir())
            assert len(active_skip_dirs) == 1 and active_skip_dirs[0].is_dir()
            active_dup_exec_dir = active_skip_dirs[0]
            rep_active_dup = json.loads((active_dup_exec_dir / "supply-chain-report.json").read_text())
            email_active_dup = json.loads((active_dup_exec_dir / "notification-email.json").read_text())
            assert rep_active_dup["overallStatus"] == "DUPLICATE_SCHEDULE_SKIPPED"
            assert email_active_dup["status"] == "DUPLICATE_SCHEDULE_SKIPPED"
            assert email_active_dup["delivered"] is False

            # Also verify spoofed direct mutations from a non-owning executionId carrying Execution 1's exact active leaseEpoch fail closed!
            st_spoof_u, body_spoof_u = http_json(
                f"{active_broker.url}/v1/supply-chain/findings/upsert",
                method="POST",
                payload={
                    "scheduleSlotId": active_slot,
                    "runId": active_run_id,
                    "executionId": "exec-active-dup-spoof",
                    "leaseEpoch": active_epoch,
                    "findingId": "FND-ACTIVE-OWNER",
                    "cveId": "CVE-2026-9001",
                    "packageName": "wasmtime",
                    "impactClass": "NOT_AFFECTED",
                    "lifecycleState": "NOT_AFFECTED",
                    "evidence": {"writer": "spoof"},
                },
            )
            assert st_spoof_u == 409 and "unauthorized execution" in body_spoof_u.get("error", "")

            st_spoof_n, body_spoof_n = http_json(
                f"{active_broker.url}/v1/supply-chain/notify",
                method="POST",
                payload={
                    "scheduleSlotId": active_slot,
                    "runId": active_run_id,
                    "executionId": "exec-active-dup-spoof",
                    "leaseEpoch": active_epoch,
                    "findingId": "FND-ACTIVE-OWNER",
                    "affectedRelease": "release/wasm-rf-wasm-03-w14-20261202",
                    "severity": "CRITICAL",
                    "remediationState": "spoof_alert",
                    "notificationKind": "CRITICAL_ESCALATION",
                },
            )
            assert st_spoof_n == 409 and "unauthorized execution" in body_spoof_n.get("error", "")

            st_spoof_p, body_spoof_p = http_json(
                f"{active_broker.url}/v1/supply-chain/reports/publish",
                method="POST",
                payload={
                    "scheduleSlotId": active_slot,
                    "runId": active_run_id,
                    "executionId": "exec-active-dup-spoof",
                    "leaseEpoch": active_epoch,
                    "relPath": "supply-chain-report.json",
                    "data": {"overallStatus": "SPOOF_OVERWRITE"},
                },
            )
            assert st_spoof_p == 409 and "unauthorized execution" in body_spoof_p.get("error", "")

            st_spoof_c, body_spoof_c = http_json(
                f"{active_broker.url}/v1/supply-chain/schedule/complete",
                method="POST",
                payload={
                    "scheduleSlotId": active_slot,
                    "runId": active_run_id,
                    "executionId": "exec-active-dup-spoof",
                    "leaseEpoch": active_epoch,
                    "status": "COMPLETED",
                    "summary": {},
                },
            )
            assert st_spoof_c == 409 and "unauthorized execution" in body_spoof_c.get("error", "")

            # Confirm Execution 1's active lease, findings, notifications, LLM stats, archived copies, and published reports are 100% intact!
            _, active_findings_after = http_json(f"{active_broker.url}/v1/supply-chain/findings")
            _, active_notifs_after = http_json(f"{active_broker.url}/v1/supply-chain/notifications")
            _, active_runs_after = http_json(f"{active_broker.url}/v1/supply-chain/schedule/runs")
            _, active_llm_after = http_json(f"{active_broker.url}/v1/llm/stats")
            assert active_findings_after == active_findings_before
            assert active_notifs_after == active_notifs_before
            assert active_runs_after == active_runs_before
            assert active_runs_after["runs"][0]["status"] == "RUNNING"
            assert active_runs_after["runs"][0]["ownerExecutionId"] == active_owner_exec
            assert active_runs_after["runs"][0]["leaseEpoch"] == active_epoch
            assert active_llm_after["totalFreshCalls"] == active_llm_before["totalFreshCalls"] == 0
            for fname in active_pub_payloads:
                assert (s18_active_out / fname).read_bytes() == active_pub_before[fname], (
                    f"active-scan duplicate altered published {fname}!"
                )
                assert (s18_active_out / "sc-runs" / active_run_id / fname).read_bytes() == active_arc_before[fname], (
                    f"active-scan duplicate altered archived {fname}!"
                )

            # Complete Execution 1 cleanly
            st_a1_done, _ = http_json(
                f"{active_broker.url}/v1/supply-chain/schedule/complete",
                method="POST",
                payload={
                    "scheduleSlotId": active_slot,
                    "runId": active_run_id,
                    "executionId": active_owner_exec,
                    "leaseEpoch": active_epoch,
                    "status": "COMPLETED",
                    "summary": {"activeDuplicateIsolated": True},
                },
            )
            assert st_a1_done == 200

        cert18 = verify_supply_chain(s18_out, broker.registry_db)
        results["18_abandoned_slot_fenced_reclaim"] = {
            "passed": True,
            "elapsedMs": elapsed18,
            "missingAcquireExecutionIdHttpStatus": st_no_exec,
            "activeOverlapRejected": body_ov["reason"],
            "expiredBeforeReclaimFencedStatuses": {
                "upsert": st_exp_u,
                "notify": st_exp_n,
                "publishReport": st_exp_p,
                "complete": st_exp_c,
            },
            "abandonedSlotStatus": runs_by_slot["2026-12-11T02:00Z"]["status"],
            "reclaimedNextSlotStatus": runs_by_slot["2026-12-12T02:00Z"]["status"],
            "reclaimedLeaseEpoch": rep18["scheduleLease"]["leaseEpoch"],
            "missingLeaseFieldsRejectedCount": len(missing_lease_checks),
            "staleUpsertFencedHttpStatus": st_fence_upsert,
            "staleNotifyFencedHttpStatus": st_fence_notify,
            "stalePublishFencedHttpStatus": st_fence_pub,
            "directPublishedWriteBypassHttpStatus": st_bypass_pub,
            "staleCompleteFencedHttpStatus": st_fence_complete,
            "midRunStaleUpsertFencedHttpStatus": st_mid_u,
            "midRunStaleNotifyFencedHttpStatus": st_mid_n,
            "midRunStalePublishFencedHttpStatus": st_mid_p,
            "sameRunIdHeartbeatPreservedEpoch": slot5_epoch_old,
            "sameRunIdExpiredReacquireIssuedEpoch": slot5_epoch_new,
            "sameRunIdOldEpochFencedStatuses": {
                "upsert": st_s5_old_u,
                "notify": st_s5_old_n,
                "publishReport": st_s5_old_p,
                "complete": st_s5_old_c,
            },
            "activeDuplicateSameRunIdSkippedStatus": rep_active_dup["overallStatus"],
            "activeDuplicateSameRunIdLlmCalls": active_llm_after["totalFreshCalls"],
            "activeDuplicateSpoofFencedStatuses": {
                "upsert": st_spoof_u,
                "notify": st_spoof_n,
                "publishReport": st_spoof_p,
                "complete": st_spoof_c,
            },
            "registryAndPublishedReportsUnchangedOnStaleAttempts": True,
            "certPassed": cert18["passed"],
        }

    return results


def main() -> int:
    parser = argparse.ArgumentParser(description="Run RF-EXAMPLES-07 certification suite.")
    parser.add_argument("--emit-sample-report", action="store_true")
    parser.add_argument("--emit-benchmark", action="store_true")
    args = parser.parse_args()

    t_start = time.perf_counter()
    preflight = preflight_validations()

    with tempfile.TemporaryDirectory(prefix="rf-sc-cert-") as tmp:
        scenario_results = run_all_scenarios(Path(tmp), emit_sample_report=args.emit_sample_report)

    total_ms = round((time.perf_counter() - t_start) * 1000.0, 2)
    summary = {
        "application": "ai/software-supply-chain-security",
        "workOrder": "RF-EXAMPLES-01",
        "runtimeGroup": "wasm-micro",
        "witAbiVersion": "rippflow:handler@1.0.0",
        "allScenariosPassed": all(v["passed"] for v in scenario_results.values()),
        "scenarioCount": len(scenario_results),
        "totalSuiteElapsedMs": total_ms,
        "preflight": preflight,
        "scenarios": scenario_results,
    }

    if args.emit_benchmark:
        # Preserve historical 17-scenario benchmark.json untouched; emit additive current evidence separately.
        write_json(APP_DIR / "benchmark-current.json", summary)

    print("\n=== RF-EXAMPLES-07 CERTIFICATION SUMMARY ===")
    print(json.dumps(summary, indent=2))
    assert summary["allScenariosPassed"] is True and summary["scenarioCount"] == 18
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
