#!/usr/bin/env python3
"""
End-to-end scenario, failure-injection, SQLite crash-recovery, concurrency saturation,
and independent verification suite for Reference Application 02 — Million-File Processing Pipeline.

Executes REAL `rippflow dev`, `rippflow edge run --db`, `rippflow edge recover --db`,
`meridian-gen`, `rf-broker`, and `rf-cert-harness verify-million-file` inside an ephemeral
`/tmp` scratch directory cleaned up on exit.
"""

from __future__ import annotations

import argparse
import hashlib
import http.server
import json
import os
import platform
import shutil
import socketserver
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

APP_DIR = Path(__file__).resolve().parent.parent
EXAMPLES_ROOT = APP_DIR.parent.parent
WORKTREE_ROOT = EXAMPLES_ROOT.parent

RIPPFLOW_BIN = Path(
    os.environ.get(
        "RIPPFLOW_BIN",
        str(WORKTREE_ROOT / "rippflow-cli" / "target" / "release" / "rippflow"),
    )
)
SHARED_BIN_DIR = EXAMPLES_ROOT / "shared" / "target" / "release"
MERIDIAN_GEN_BIN = SHARED_BIN_DIR / "meridian-gen"
RF_BROKER_BIN = SHARED_BIN_DIR / "rf-broker"
RF_CERT_HARNESS_BIN = SHARED_BIN_DIR / "rf-cert-harness"

WORKFLOW_JSON = APP_DIR / "workflow.json"
WORKFLOW_YAML = APP_DIR / "workflow.yaml"
HANDLERS_JSON = APP_DIR / "handlers.json"
WASM_ARTIFACT = APP_DIR / "dist" / "handler.wasm"


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def run_cmd(
    cmd: List[str],
    *,
    cwd: Optional[Path] = None,
    expect_ok: bool = True,
    timeout: int = 120,
) -> Tuple[int, str, str, float]:
    t0 = time.perf_counter()
    proc = subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        capture_output=True,
        text=True,
        timeout=timeout,
    )
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    if expect_ok and proc.returncode != 0:
        raise AssertionError(
            f"Command failed (rc={proc.returncode}): {' '.join(cmd)}\n"
            f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return proc.returncode, proc.stdout, proc.stderr, elapsed_ms


def parse_last_json(stdout: str) -> Any:
    text = stdout.strip()
    if not text:
        raise AssertionError("Expected JSON stdout, got empty output")
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        # Handle multi-line or streaming output by scanning from the last '{'
        idx = text.rfind("\n{")
        if idx != -1:
            return json.loads(text[idx + 1 :])
        raise


def http_json(method: str, url: str, body: Optional[Dict[str, Any]] = None) -> Tuple[int, Any]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {"Content-Type": "application/json"} if data is not None else {}
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=10) as resp:
            raw = resp.read().decode("utf-8")
            return resp.status, json.loads(raw) if raw else {}
    except urllib.error.HTTPError as e:
        raw = e.read().decode("utf-8", errors="replace")
        try:
            parsed = json.loads(raw)
        except Exception:
            parsed = {"raw": raw}
        return e.code, parsed


class BrokerProcess:
    """Manages an isolated `rf-broker` instance bound to an ephemeral loopback port."""

    def __init__(self, dataset_root: Path, output_root: Path, work_dir: Path) -> None:
        self.dataset_root = dataset_root
        self.output_root = output_root
        self.work_dir = work_dir
        self.work_dir.mkdir(parents=True, exist_ok=True)
        self.output_root.mkdir(parents=True, exist_ok=True)
        self.addr_file = self.work_dir / "broker.addr"
        self.etl_db = self.work_dir / "etl.db"
        self.proc: Optional[subprocess.Popen[str]] = None
        self.url: str = ""

    def __enter__(self) -> "BrokerProcess":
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
                raise RuntimeError(f"rf-broker exited early: {out}\n{err}")
            if self.addr_file.is_file():
                raw = self.addr_file.read_text().strip()
                if raw.startswith("http://127.0.0.1:"):
                    self.url = raw
                    break
            time.sleep(0.02)
        if not self.url:
            raise RuntimeError("Timed out waiting for rf-broker --addr-file")

        # Confirm /health
        status, health = http_json("GET", f"{self.url}/health")
        assert status == 200 and health.get("ok") is True, f"Broker health failed: {status} {health}"
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if self.proc is not None and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=3)

    def add_fault(self, rule: Dict[str, Any]) -> None:
        status, resp = http_json("POST", f"{self.url}/v1/faults/add", rule)
        assert status == 200 and resp.get("ok") is True, f"add_fault failed: {status} {resp}"

    def clear_faults(self) -> None:
        status, resp = http_json("POST", f"{self.url}/v1/faults/clear", {})
        assert status == 200 and resp.get("ok") is True, f"clear_faults failed: {status} {resp}"

    def fault_events(self) -> List[Dict[str, Any]]:
        status, resp = http_json("GET", f"{self.url}/v1/faults/events")
        assert status == 200
        return resp.get("events", [])

    def artifact_stats(self) -> Dict[str, Any]:
        status, resp = http_json("GET", f"{self.url}/v1/artifacts/stats")
        assert status == 200
        return resp


class FanInInterruptProxy:
    """
    Lightweight loopback HTTP proxy in front of `rf-broker` that can deterministically inject
    HTTP 503 strictly on `POST /v1/artifacts/list-json` (fan-in reconciliation boundary) so
    `edge run --db` fails after all `process-partition` shards commit to SQLite and before
    `reconcile-manifest` commits, enabling zero-flake SQLite fan-in recovery verification.
    """

    def __init__(self, upstream_url: str) -> None:
        self.upstream_url = upstream_url.rstrip("/")
        self.fail_list_json = True
        self.list_json_blocked_hits = 0
        self._server: Optional[socketserver.TCPServer] = None
        self._thread: Optional[threading.Thread] = None
        self.url = ""

    def __enter__(self) -> "FanInInterruptProxy":
        proxy = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, format: str, *args: Any) -> None:
                return

            def do_POST(self) -> None:
                length = int(self.headers.get("Content-Length", "0"))
                body = self.rfile.read(length) if length > 0 else b""
                if self.path == "/v1/artifacts/list-json" and proxy.fail_list_json:
                    proxy.list_json_blocked_hits += 1
                    payload = json.dumps(
                        {"error": "INJECTED_FAN_IN_INTERRUPTION: simulated runtime restart before reconcile"}
                    ).encode("utf-8")
                    self.send_response(503)
                    self.send_header("Content-Type", "application/json")
                    self.send_header("Content-Length", str(len(payload)))
                    self.send_header("Connection", "close")
                    self.end_headers()
                    self.wfile.write(payload)
                    return

                req = urllib.request.Request(
                    f"{proxy.upstream_url}{self.path}",
                    data=body,
                    headers={"Content-Type": "application/json"},
                    method="POST",
                )
                try:
                    with urllib.request.urlopen(req, timeout=10) as resp:
                        resp_bytes = resp.read()
                        code = resp.status
                except urllib.error.HTTPError as e:
                    resp_bytes = e.read()
                    code = e.code

                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(resp_bytes)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(resp_bytes)

        class ReusableTCPServer(socketserver.ThreadingTCPServer):
            allow_reuse_address = True

        self._server = ReusableTCPServer(("127.0.0.1", 0), Handler)
        port = self._server.server_address[1]
        self.url = f"http://127.0.0.1:{port}"
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()
        if self._thread is not None:
            self._thread.join(timeout=3)


def make_shards(count: int) -> str:
    return ",".join(f"p{i:03d}" for i in range(count))


def generate_meridian_dataset(profile: str, out_dir: Path, seed: int = 20261203) -> Dict[str, Any]:
    _, stdout, _, _ = run_cmd(
        [
            str(MERIDIAN_GEN_BIN),
            "generate",
            "--profile",
            profile,
            "--domains",
            "files",
            "--seed",
            str(seed),
            "--out",
            str(out_dir),
        ]
    )
    return parse_last_json(stdout)


def verify_million_file(dataset_dir: Path, output_dir: Path) -> Dict[str, Any]:
    _, stdout, _, _ = run_cmd(
        [
            str(RF_CERT_HARNESS_BIN),
            "verify-million-file",
            "--dataset",
            str(dataset_dir),
            "--output",
            str(output_dir),
        ]
    )
    res = parse_last_json(stdout)
    assert res.get("passed") is True, f"rf-cert-harness verification failed: {json.dumps(res, indent=2)}"
    return res


def run_dev(
    workflow_path: Path,
    shards_csv: str,
    input_payload: Dict[str, Any],
    work_dir: Path,
    *,
    expect_ok: bool = True,
) -> Tuple[int, Any, str, float]:
    input_path = work_dir / f"input-{time.time_ns()}.json"
    input_path.write_text(json.dumps(input_payload))
    rc, stdout, stderr, elapsed_ms = run_cmd(
        [
            str(RIPPFLOW_BIN),
            "dev",
            str(workflow_path),
            "--handlers",
            str(HANDLERS_JSON),
            "--shards",
            shards_csv,
            "--input",
            str(input_path),
            "--json",
        ],
        cwd=work_dir,
        expect_ok=expect_ok,
    )
    parsed = parse_last_json(stdout) if (rc == 0 and stdout.strip()) else stdout
    return rc, parsed, stderr, elapsed_ms


def run_edge(
    workflow_path: Path,
    db_path: Path,
    shards_csv: str,
    input_payload: Dict[str, Any],
    work_dir: Path,
    *,
    expect_ok: bool = True,
) -> Tuple[int, Any, str, float]:
    input_path = work_dir / f"edge-input-{time.time_ns()}.json"
    input_path.write_text(json.dumps(input_payload))
    rc, stdout, stderr, elapsed_ms = run_cmd(
        [
            str(RIPPFLOW_BIN),
            "edge",
            "run",
            "--workflow-def",
            str(workflow_path),
            "--handlers",
            str(HANDLERS_JSON),
            "--db",
            str(db_path),
            "--shards",
            shards_csv,
            "--input",
            str(input_path),
            "--json",
        ],
        cwd=work_dir,
        expect_ok=expect_ok,
    )
    parsed = parse_last_json(stdout) if (rc == 0 and stdout.strip()) else stdout
    return rc, parsed, stderr, elapsed_ms


def run_edge_recover(
    workflow_path: Path,
    db_path: Path,
    *,
    expect_ok: bool = True,
) -> Tuple[int, Any, str, float]:
    rc, stdout, stderr, elapsed_ms = run_cmd(
        [
            str(RIPPFLOW_BIN),
            "edge",
            "recover",
            "--workflow-def",
            str(workflow_path),
            "--handlers",
            str(HANDLERS_JSON),
            "--db",
            str(db_path),
            "--tenant",
            "edge-local",
            "--json",
        ],
        cwd=APP_DIR,
        expect_ok=expect_ok,
    )
    parsed = parse_last_json(stdout) if (rc == 0 and stdout.strip()) else stdout
    return rc, parsed, stderr, elapsed_ms


def query_sqlite_state(db_path: Path) -> Dict[str, Any]:
    conn = sqlite3.connect(str(db_path))
    try:
        tasks = conn.execute(
            "SELECT tenant_id, request_id, task_status, stage, invocations, retries, ownership_epoch FROM rippflow_tasks"
        ).fetchall()
        barriers = conn.execute(
            "SELECT phase, shard, status, outcome, attempts FROM rippflow_barriers ORDER BY phase, shard"
        ).fetchall()
        return {
            "tasks": [
                {
                    "tenantId": r[0],
                    "requestId": r[1],
                    "taskStatus": r[2],
                    "stage": r[3],
                    "invocations": r[4],
                    "retries": r[5],
                    "ownershipEpoch": r[6],
                }
                for r in tasks
            ],
            "barriers": [
                {
                    "phase": r[0],
                    "shard": r[1],
                    "status": r[2],
                    "outcome": r[3],
                    "attempts": r[4],
                }
                for r in barriers
            ],
        }
    finally:
        conn.close()


def collect_msz_hashes(output_root: Path) -> Dict[str, str]:
    parts = output_root / "partitions"
    hashes: Dict[str, str] = {}
    for p in sorted(parts.rglob("*.msz")):
        rel = str(p.relative_to(parts))
        hashes[rel] = sha256_file(p)
    return hashes


def main() -> int:
    parser = argparse.ArgumentParser(description="Run App 02 Million-File Processing scenarios")
    parser.add_argument(
        "--write-benchmark",
        type=Path,
        default=None,
        help="Optional path to write measured benchmark summary JSON",
    )
    args = parser.parse_args()

    for required in [RIPPFLOW_BIN, MERIDIAN_GEN_BIN, RF_BROKER_BIN, RF_CERT_HARNESS_BIN, WASM_ARTIFACT]:
        if not required.is_file():
            raise FileNotFoundError(f"Required binary/artifact not found: {required}")

    scratch = Path(tempfile.mkdtemp(prefix="rf-app02-scenarios-"))
    results: List[Dict[str, Any]] = []
    bench_metrics: Dict[str, Any] = {}

    try:
        # Generate shared Smoke dataset (100 files: 91 completed, 6 failed, 3 excluded)
        smoke_ds = scratch / "dataset-smoke"
        smoke_gen = generate_meridian_dataset("smoke", smoke_ds)
        assert smoke_gen["filesGenerated"] == 100
        assert smoke_gen["filesExpectedCompleted"] == 91
        assert smoke_gen["filesExpectedFailed"] == 6
        assert smoke_gen["filesExpectedExcluded"] == 3
        print(
            f"[setup] Generated Meridian Smoke dataset: 100 files "
            f"(91 completed, 6 failed, 3 excluded), manifestSha256={smoke_gen['manifestSha256'][:16]}..."
        )

        # ── Scenario 1: Happy path + independent rf-cert-harness verification ──
        s1_dir = scratch / "s1"
        s1_out = s1_dir / "output"
        with BrokerProcess(smoke_ds, s1_out, s1_dir / "broker") as broker:
            _, report, _, elapsed_ms = run_dev(
                WORKFLOW_JSON,
                make_shards(10),
                {
                    "brokerUrl": broker.url,
                    "manifestRel": "files/manifest.jsonl",
                    "batchSize": 10,
                    "runId": "run-s1-happy",
                },
                s1_dir,
            )
            assert report["status"] == "completed", report
            assert report["invocations"] >= 12, f"Expected >= 12 invocations (1+10+1), got {report['invocations']}"
            stats = broker.artifact_stats()
            assert stats["committedBatches"] == 10
            assert stats["writeOperations"] == 10

        verify_s1 = verify_million_file(smoke_ds, s1_out)
        obs = verify_s1["details"]["observed"]
        assert obs["total"] == 100
        assert obs["completed"] == 91
        assert obs["failed"] == 6
        assert obs["excluded"] == 3
        assert obs["physicalMszDecoded"] == 91
        assert obs["duplicateOutputs"] == 0
        assert obs["decodeErrors"] == []
        bench_metrics["smokeDev"] = {
            "files": 100,
            "shards": 10,
            "invocations": report["invocations"],
            "wallClockMs": round(elapsed_ms, 2),
            "filesPerSecond": round(100.0 / (elapsed_ms / 1000.0), 2),
        }
        results.append(
            {
                "scenario": 1,
                "name": "happy_path_and_independent_cert_verification",
                "passed": True,
                "elapsedMs": round(elapsed_ms, 2),
                "observed": obs,
            }
        )
        print(f"[PASS] Scenario 1: Happy path + rf-cert-harness ({elapsed_ms:.1f} ms) — 91/6/3 exact, 91 .msz CRC32 verified")

        # ── Scenario 2: Worker termination during processing + SQLite edge recover ──
        s2_dir = scratch / "s2"
        s2_out = s2_dir / "output"
        s2_db = s2_dir / "edge.db"
        with BrokerProcess(smoke_ds, s2_out, s2_dir / "broker") as broker:
            broker.add_fault(
                {
                    "ruleId": "s2-crash-p005",
                    "boundary": "during_output_commit",
                    "targetPattern": "p005",
                    "triggerHits": [],
                    "action": "write_failure",
                }
            )
            rc_fail, out_fail, err_fail, _ = run_edge(
                WORKFLOW_JSON,
                s2_db,
                make_shards(10),
                {
                    "brokerUrl": broker.url,
                    "manifestRel": "files/manifest.jsonl",
                    "batchSize": 10,
                    "runId": "run-s2-crash-recover",
                },
                s2_dir,
                expect_ok=False,
            )
            combined_fail = f"{out_fail}\n{err_fail}"
            assert rc_fail != 0, "Expected edge run to fail after p005 exhausted attempts"
            assert "p005" in combined_fail or "INJECTED_OUTPUT_WRITE_FAILURE" in combined_fail, combined_fail

            sql_before = query_sqlite_state(s2_db)
            assert len(sql_before["tasks"]) == 1
            assert sql_before["tasks"][0]["taskStatus"] == "processing"
            completed_before = [b for b in sql_before["barriers"] if b["status"] == "completed"]
            assert len(completed_before) == 6, f"Expected 6 checkpoints (discover + p000..p004), got {completed_before}"
            stats_mid = broker.artifact_stats()
            assert stats_mid["committedBatches"] == 5 and stats_mid["writeOperations"] == 5

            # Clear fault (worker node restored) and resume via `rippflow edge recover --db`
            broker.clear_faults()
            _, rec_summary, _, rec_ms = run_edge_recover(WORKFLOW_JSON, s2_db)
            assert rec_summary["recoveredTasksCount"] == 1
            rec_rep = rec_summary["reports"][0]
            assert rec_rep["status"] == "completed"
            assert rec_rep["resumed"] is True
            resumed_evt = next(
                (e for e in rec_rep["events"] if e.get("event") == "workflow_resumed"), None
            )
            assert resumed_evt is not None and resumed_evt["restoredShardCheckpoints"] == 6, resumed_evt

            stats_after = broker.artifact_stats()
            assert stats_after["committedBatches"] == 10
            assert stats_after["writeOperations"] == 10, f"p000..p004 must not re-run: {stats_after}"
            assert stats_after["duplicateWriteSkips"] == 0

            sql_after = query_sqlite_state(s2_db)
            assert sql_after["tasks"][0]["taskStatus"] == "completed"
            assert sql_after["tasks"][0]["ownershipEpoch"] >= 2

        verify_million_file(smoke_ds, s2_out)
        results.append(
            {
                "scenario": 2,
                "name": "worker_termination_and_sqlite_edge_recovery",
                "passed": True,
                "restoredCheckpoints": 6,
                "recoverMs": round(rec_ms, 2),
                "brokerStats": stats_after,
            }
        )
        print(f"[PASS] Scenario 2: Worker termination + edge recover ({rec_ms:.1f} ms) — 6 checkpoints restored, 0 re-executions")

        # ── Scenario 3: Duplicate work delivery (idempotent replay, 0 duplicate outputs) ──
        s3_dir = scratch / "s3"
        s3_out = s3_dir / "output"
        with BrokerProcess(smoke_ds, s3_out, s3_dir / "broker") as broker:
            payload_s3 = {
                "brokerUrl": broker.url,
                "manifestRel": "files/manifest.jsonl",
                "batchSize": 10,
                "runId": "run-s3-duplicate-delivery",
            }
            _, rep1, _, _ = run_dev(WORKFLOW_JSON, make_shards(10), payload_s3, s3_dir)
            assert rep1["status"] == "completed"
            stats1 = broker.artifact_stats()
            assert stats1["committedBatches"] == 10 and stats1["writeOperations"] == 10
            prior_skips = stats1["duplicateWriteSkips"]

            # Re-deliver all 10 partitions with identical runId -> idempotencyKey `{runId}:{partitionId}`
            _, rep2, _, dup_ms = run_dev(WORKFLOW_JSON, make_shards(10), payload_s3, s3_dir)
            assert rep2["status"] == "completed"
            stats2 = broker.artifact_stats()
            assert stats2["committedBatches"] == 10
            assert stats2["writeOperations"] == 10, f"Duplicate delivery must not double-write: {stats2}"
            assert stats2["duplicateWriteSkips"] >= prior_skips + 10, f"Expected >= 10 idempotent skips on redelivery: {stats2}"

            # Direct batch-write redelivery check confirms explicit idempotentReplay=true JSON
            st_direct, body_direct = http_json(
                "POST",
                f"{broker.url}/v1/artifacts/batch-write",
                {
                    "idempotencyKey": "run-s3-duplicate-delivery:p000",
                    "partitionId": "p000",
                    "records": [],
                },
            )
            assert st_direct == 200 and body_direct.get("idempotentReplay") is True and body_direct.get("writtenCount") == 0

        verify_million_file(smoke_ds, s3_out)
        results.append(
            {
                "scenario": 3,
                "name": "duplicate_work_delivery_idempotency",
                "passed": True,
                "redeliveryMs": round(dup_ms, 2),
                "duplicateWriteSkips": stats2["duplicateWriteSkips"],
                "writeOperations": stats2["writeOperations"],
            }
        )
        print(f"[PASS] Scenario 3: Duplicate work delivery — 10/10 idempotentReplay skips, 0 duplicate outputs")

        # ── Scenario 4: Missing & corrupt input explicit accounting ──
        manifest_entries = [
            json.loads(line)
            for line in (smoke_ds / "files" / "manifest.jsonl").read_text().splitlines()
            if line.strip()
        ]
        expected_missing_ids = {
            e["fileId"] for e in manifest_entries if e.get("defectKind") == "missing_input"
        }
        expected_corrupt_ids = {
            e["fileId"] for e in manifest_entries if e.get("defectKind") == "corrupt_payload"
        }
        expected_excluded_ids = {
            e["fileId"]
            for e in manifest_entries
            if e.get("defectKind") == "diagnostic_log_excluded_policy"
        }
        assert len(expected_missing_ids) == 2, expected_missing_ids
        assert len(expected_corrupt_ids) == 4, expected_corrupt_ids
        assert len(expected_excluded_ids) == 3, expected_excluded_ids

        observed_records: Dict[str, Dict[str, Any]] = {}
        formats_completed = set()
        for sum_file in sorted((s1_out / "partition-summaries").glob("*.json")):
            pdata = json.loads(sum_file.read_text())
            for rec in pdata["records"]:
                observed_records[rec["fileId"]] = rec
                if rec["disposition"] == "completed":
                    formats_completed.add(rec["format"])

        assert len(observed_records) == 100
        for fid in expected_missing_ids:
            assert observed_records[fid]["disposition"] == "failed"
            assert observed_records[fid]["reason"] == "missing_input"
            assert "compressedBase64" not in observed_records[fid]
        for fid in expected_corrupt_ids:
            assert observed_records[fid]["disposition"] == "failed"
            assert "CORRUPT_INPUT_FRAME" in observed_records[fid]["reason"]
            assert "compressedBase64" not in observed_records[fid]
        for fid in expected_excluded_ids:
            assert observed_records[fid]["disposition"] == "excluded"
            assert observed_records[fid]["reason"] == "diagnostic_log_excluded_policy"
        assert formats_completed == {"json", "csv", "xml", "pdf", "txt", "log", "bin"}

        results.append(
            {
                "scenario": 4,
                "name": "missing_and_corrupt_input_explicit_accounting",
                "passed": True,
                "missingAccounted": len(expected_missing_ids),
                "corruptAccounted": len(expected_corrupt_ids),
                "excludedAccounted": len(expected_excluded_ids),
                "formatsCompleted": sorted(formats_completed),
            }
        )
        print(
            "[PASS] Scenario 4: Missing/corrupt accounting — 2 missing + 4 corrupt explicitly failed, "
            "3 excluded, all 7 formats verified"
        )

        # ── Scenario 5: Output write failure (DuringOutputCommit WriteFailure hit 1 -> retry) ──
        s5_dir = scratch / "s5"
        s5_out = s5_dir / "output"
        s5_db = s5_dir / "edge.db"
        with BrokerProcess(smoke_ds, s5_out, s5_dir / "broker") as broker:
            broker.add_fault(
                {
                    "ruleId": "s5-write-failure-p003",
                    "boundary": "during_output_commit",
                    "targetPattern": "p003",
                    "triggerHits": [1],
                    "action": "write_failure",
                }
            )
            _, rep_s5, _, s5_ms = run_edge(
                WORKFLOW_JSON,
                s5_db,
                make_shards(10),
                {
                    "brokerUrl": broker.url,
                    "manifestRel": "files/manifest.jsonl",
                    "batchSize": 10,
                    "runId": "run-s5-write-fail",
                },
                s5_dir,
            )
            assert rep_s5["status"] == "completed"
            assert rep_s5["retries"] == 1, f"Expected 1 retry on p003, got {rep_s5['retries']}"
            fevents = broker.fault_events()
            assert len(fevents) == 1 and fevents[0]["action"] == "write_failure" and fevents[0]["target"] == "p003"
            stats_s5 = broker.artifact_stats()
            assert stats_s5["committedBatches"] == 10 and stats_s5["writeOperations"] == 10 and stats_s5["duplicateWriteSkips"] == 0

        verify_million_file(smoke_ds, s5_out)
        results.append(
            {
                "scenario": 5,
                "name": "output_write_failure_retry_recovery",
                "passed": True,
                "elapsedMs": round(s5_ms, 2),
                "retries": rep_s5["retries"],
                "firedFaults": len(fevents),
            }
        )
        print(f"[PASS] Scenario 5: Output write failure hit 1 -> automatic retry succeeded ({s5_ms:.1f} ms)")

        # ── Scenario 6: Post-commit / pre-ack drop (DropAckAfterCommit hit 1 -> idempotent replay) ──
        s6_dir = scratch / "s6"
        s6_out = s6_dir / "output"
        s6_db = s6_dir / "edge.db"
        with BrokerProcess(smoke_ds, s6_out, s6_dir / "broker") as broker:
            broker.add_fault(
                {
                    "ruleId": "s6-drop-ack-p004",
                    "boundary": "during_output_commit",
                    "targetPattern": "p004",
                    "triggerHits": [1],
                    "action": "drop_ack_after_commit",
                }
            )
            _, rep_s6, _, s6_ms = run_edge(
                WORKFLOW_JSON,
                s6_db,
                make_shards(10),
                {
                    "brokerUrl": broker.url,
                    "manifestRel": "files/manifest.jsonl",
                    "batchSize": 10,
                    "runId": "run-s6-drop-ack",
                },
                s6_dir,
            )
            assert rep_s6["status"] == "completed"
            assert rep_s6["retries"] == 1, f"Expected 1 retry on p004, got {rep_s6['retries']}"
            fevents_s6 = broker.fault_events()
            assert len(fevents_s6) == 1 and fevents_s6[0]["action"] == "drop_ack_after_commit" and fevents_s6[0]["target"] == "p004"
            stats_s6 = broker.artifact_stats()
            assert stats_s6["committedBatches"] == 10
            assert stats_s6["writeOperations"] == 10
            assert stats_s6["duplicateWriteSkips"] == 1, f"Expected 1 idempotent replay skip after post-commit ack drop: {stats_s6}"

        verify_million_file(smoke_ds, s6_out)
        results.append(
            {
                "scenario": 6,
                "name": "post_commit_pre_ack_drop_idempotent_replay",
                "passed": True,
                "elapsedMs": round(s6_ms, 2),
                "retries": rep_s6["retries"],
                "duplicateWriteSkips": stats_s6["duplicateWriteSkips"],
            }
        )
        print(f"[PASS] Scenario 6: Post-commit/pre-ack drop -> retry hit idempotentReplay=true, 0 duplicates ({s6_ms:.1f} ms)")

        # ── Scenario 7: Fan-in interruption & runtime restart -> SQLite edge recover completes fan-in ──
        s7_dir = scratch / "s7"
        s7_out = s7_dir / "output"
        s7_db = s7_dir / "edge.db"
        with BrokerProcess(smoke_ds, s7_out, s7_dir / "broker") as broker:
            with FanInInterruptProxy(broker.url) as proxy:
                rc_s7, _, _, _ = run_edge(
                    WORKFLOW_JSON,
                    s7_db,
                    make_shards(10),
                    {
                        "brokerUrl": proxy.url,
                        "manifestRel": "files/manifest.jsonl",
                        "batchSize": 10,
                        "runId": "run-s7-fan-in-interrupt",
                    },
                    s7_dir,
                    expect_ok=False,
                )
                assert rc_s7 != 0
                assert proxy.list_json_blocked_hits >= 1
                assert not (s7_out / "completion-manifest.json").exists()

                sql_s7_mid = query_sqlite_state(s7_db)
                assert sql_s7_mid["tasks"][0]["taskStatus"] == "processing"
                completed_s7 = [b for b in sql_s7_mid["barriers"] if b["status"] == "completed"]
                assert len(completed_s7) == 11, f"Expected 11 checkpoints (discover + 10 shards), got {len(completed_s7)}"
                assert not any(b["phase"] == "reconcile-manifest" for b in completed_s7)
                stats_s7_mid = broker.artifact_stats()
                assert stats_s7_mid["committedBatches"] == 10 and stats_s7_mid["writeOperations"] == 10

                # Restore broker reachability and run `edge recover --db`
                proxy.fail_list_json = False
                _, rec_s7, _, s7_rec_ms = run_edge_recover(WORKFLOW_JSON, s7_db)
                assert rec_s7["recoveredTasksCount"] == 1
                rep_s7 = rec_s7["reports"][0]
                assert rep_s7["status"] == "completed" and rep_s7["resumed"] is True
                resumed_s7_evt = next(
                    (e for e in rep_s7["events"] if e.get("event") == "workflow_resumed"), None
                )
                assert resumed_s7_evt is not None and resumed_s7_evt["restoredShardCheckpoints"] == 11
                stats_s7_after = broker.artifact_stats()
                assert stats_s7_after["writeOperations"] == 10 and stats_s7_after["duplicateWriteSkips"] == 0

        verify_million_file(smoke_ds, s7_out)
        results.append(
            {
                "scenario": 7,
                "name": "fan_in_interruption_and_runtime_restart_recovery",
                "passed": True,
                "restoredCheckpoints": 11,
                "recoverMs": round(s7_rec_ms, 2),
                "reexecutedShards": 0,
            }
        )
        print(f"[PASS] Scenario 7: Fan-in interruption + edge recover ({s7_rec_ms:.1f} ms) — 11 checkpoints restored, 0 shard re-runs")

        # ── Scenario 8: Concurrency saturation / Small profile (1,000 files, 100 shards) ──
        s8_dir = scratch / "s8"
        small_ds = s8_dir / "dataset-small"
        s8_out = s8_dir / "output"
        small_gen = generate_meridian_dataset("small", small_ds)
        assert small_gen["filesGenerated"] == 1000
        with BrokerProcess(small_ds, s8_out, s8_dir / "broker") as broker:
            _, rep_s8, _, s8_ms = run_dev(
                WORKFLOW_JSON,
                make_shards(100),
                {
                    "brokerUrl": broker.url,
                    "manifestRel": "files/manifest.jsonl",
                    "batchSize": 10,
                    "runId": "run-s8-small-1000",
                },
                s8_dir,
            )
            assert rep_s8["status"] == "completed"
            assert rep_s8["invocations"] == 102, f"Expected 102 invocations (1+100+1), got {rep_s8['invocations']}"
            stats_s8 = broker.artifact_stats()
            assert stats_s8["committedBatches"] == 100 and stats_s8["writeOperations"] == 100

        cm_s8 = json.loads((s8_out / "completion-manifest.json").read_text())
        assert cm_s8["totalInputs"] == 1000
        assert cm_s8["partitionsProcessed"] == 100
        assert cm_s8["summarySource"] == "compact-summaries", f"Expected automatic compact-summaries fallback under 256 KiB cap: {cm_s8}"
        verify_s8 = verify_million_file(small_ds, s8_out)
        obs_s8 = verify_s8["details"]["observed"]
        bench_metrics["smallDev100Shards"] = {
            "files": 1000,
            "shards": 100,
            "invocations": rep_s8["invocations"],
            "wallClockMs": round(s8_ms, 2),
            "filesPerSecond": round(1000.0 / (s8_ms / 1000.0), 2),
            "completed": obs_s8["completed"],
            "failed": obs_s8["failed"],
            "excluded": obs_s8["excluded"],
        }
        results.append(
            {
                "scenario": 8,
                "name": "concurrency_saturation_small_profile_1000_files_100_shards",
                "passed": True,
                "elapsedMs": round(s8_ms, 2),
                "summarySource": cm_s8["summarySource"],
                "observed": obs_s8,
            }
        )
        print(
            f"[PASS] Scenario 8: Small profile 1,000 files / 100 shards ({s8_ms:.1f} ms, "
            f"{1000.0 / (s8_ms / 1000.0):.1f} files/s) — {obs_s8['completed']} .msz CRC32 verified, 0 duplicates"
        )

        # ── Scenario 9: Reconciliation failure detection (fail-closed RECONCILIATION_MISMATCH) ──
        s9_dir = scratch / "s9"
        s9_out = s9_dir / "output"
        s9_db = s9_dir / "edge.db"
        with BrokerProcess(smoke_ds, s9_out, s9_dir / "broker") as broker:
            with FanInInterruptProxy(broker.url) as proxy:
                rc_s9_prep, _, _, _ = run_edge(
                    WORKFLOW_JSON,
                    s9_db,
                    make_shards(10),
                    {
                        "brokerUrl": proxy.url,
                        "manifestRel": "files/manifest.jsonl",
                        "batchSize": 10,
                        "runId": "run-s9-reconcile-mismatch",
                    },
                    s9_dir,
                    expect_ok=False,
                )
                assert rc_s9_prep != 0

                # Deliberately remove partition p009 summary prior to fan-in reconciliation
                (s9_out / "partition-summaries" / "p009.json").unlink()
                compact_p009 = s9_out / "compact-summaries" / "p009.json"
                if compact_p009.exists():
                    compact_p009.unlink()

                proxy.fail_list_json = False
                rc_s9_rec, out_s9, err_s9, _ = run_edge_recover(
                    WORKFLOW_JSON, s9_db, expect_ok=False
                )
                combined_s9 = f"{out_s9}\n{err_s9}"
                assert rc_s9_rec != 0, "Expected reconcile-manifest to fail closed on missing partition summary"
                assert "RECONCILIATION_MISMATCH" in combined_s9, f"Expected RECONCILIATION_MISMATCH diagnostic, got:\n{combined_s9}"
                assert not (s9_out / "completion-manifest.json").exists(), "completion-manifest.json must NOT be written on mismatch"

        results.append(
            {
                "scenario": 9,
                "name": "reconciliation_failure_detection_fail_closed",
                "passed": True,
                "errorCode": "RECONCILIATION_MISMATCH",
                "completionManifestWritten": False,
            }
        )
        print("[PASS] Scenario 9: Reconciliation failure detection — failed closed with RECONCILIATION_MISMATCH (90 != 100)")

        # ── Scenario 10: Durable (edge run --db) vs ephemeral (dev) execution equivalence ──
        s10_dir = scratch / "s10"
        s10_dev_out = s10_dir / "output-dev"
        s10_edge_out = s10_dir / "output-edge"
        s10_edge_db = s10_dir / "edge.db"

        with BrokerProcess(smoke_ds, s10_dev_out, s10_dir / "broker-dev") as broker_dev:
            _, rep_dev, _, dev_ms = run_dev(
                WORKFLOW_JSON,
                make_shards(10),
                {
                    "brokerUrl": broker_dev.url,
                    "manifestRel": "files/manifest.jsonl",
                    "batchSize": 10,
                    "runId": "run-s10-equivalence",
                },
                s10_dir,
            )
            assert rep_dev["status"] == "completed"

        with BrokerProcess(smoke_ds, s10_edge_out, s10_dir / "broker-edge") as broker_edge:
            _, rep_edge, _, edge_ms = run_edge(
                WORKFLOW_YAML,
                s10_edge_db,
                make_shards(10),
                {
                    "brokerUrl": broker_edge.url,
                    "manifestRel": "files/manifest.jsonl",
                    "batchSize": 10,
                    "runId": "run-s10-equivalence",
                },
                s10_dir,
            )
            assert rep_edge["status"] == "completed"

        verify_million_file(smoke_ds, s10_dev_out)
        verify_million_file(smoke_ds, s10_edge_out)

        dev_hashes = collect_msz_hashes(s10_dev_out)
        edge_hashes = collect_msz_hashes(s10_edge_out)
        assert len(dev_hashes) == 91
        assert dev_hashes == edge_hashes, "Durable edge and ephemeral dev .msz outputs must be bit-for-bit identical"

        cm_dev = json.loads((s10_dev_out / "completion-manifest.json").read_text())
        cm_edge = json.loads((s10_edge_out / "completion-manifest.json").read_text())
        assert cm_dev == cm_edge, f"completion-manifest.json mismatch:\nDEV={cm_dev}\nEDGE={cm_edge}"

        bench_metrics["smokeEdgeSqlite"] = {
            "files": 100,
            "shards": 10,
            "invocations": rep_edge["invocations"],
            "wallClockMs": round(edge_ms, 2),
            "filesPerSecond": round(100.0 / (edge_ms / 1000.0), 2),
            "workflowFormat": "workflow.yaml",
        }
        results.append(
            {
                "scenario": 10,
                "name": "durable_edge_vs_ephemeral_dev_equivalence",
                "passed": True,
                "devMs": round(dev_ms, 2),
                "edgeMs": round(edge_ms, 2),
                "identicalMszArtifacts": len(dev_hashes),
                "reconciliationDigestSha256": cm_dev["reconciliationDigestSha256"],
            }
        )
        print(
            f"[PASS] Scenario 10: Durable edge ({edge_ms:.1f} ms, workflow.yaml) == Ephemeral dev ({dev_ms:.1f} ms, workflow.json) "
            f"— all 91 .msz SHA-256 & completion-manifest.json bit-for-bit identical"
        )

        summary = {
            "app": "deterministic/million-file-processing",
            "passed": True,
            "scenariosPassed": len(results),
            "scenariosTotal": 10,
            "wasmArtifactSha256": sha256_file(WASM_ARTIFACT),
            "wasmArtifactBytes": WASM_ARTIFACT.stat().st_size,
            "platform": {
                "os": platform.system(),
                "arch": platform.machine(),
                "cpuCount": os.cpu_count(),
            },
            "benchmarks": bench_metrics,
            "scenarios": results,
        }
        if args.write_benchmark:
            args.write_benchmark.write_text(json.dumps(summary, indent=2) + "\n")

        print("\n=== ALL 10 SCENARIOS PASSED ===")
        print(json.dumps(summary, indent=2))
        return 0

    finally:
        shutil.rmtree(scratch, ignore_errors=True)
        shutil.rmtree(APP_DIR / ".outputs", ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
