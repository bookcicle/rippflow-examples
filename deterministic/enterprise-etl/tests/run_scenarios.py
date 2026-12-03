#!/usr/bin/env python3
"""
End-to-End, Failure-Injection & Independent Verification Suite for
Reference Application 04 — Enterprise Data ETL (deterministic/enterprise-etl).

Exercises ALL 10 demonstration scenarios against the real compiled Rippflow CLI
(`rippflow dev`, `rippflow edge run --db`, `rippflow edge recover --db`),
the real WASI 0.2 Component Model WASM guest (`dist/handler.wasm`, strict `wasm-micro`),
the real host-capability broker (`rf-broker`), and the independent verifier (`rf-cert-harness`).
"""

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

APP_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = APP_DIR.parent.parent
WORKTREE_ROOT = REPO_ROOT.parent

RIPPFLOW = Path(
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

WORKFLOW_JSON = APP_DIR / "workflow.json"
WORKFLOW_YAML = APP_DIR / "workflow.yaml"
HANDLERS_JSON = APP_DIR / "handlers.json"
WASM_ARTIFACT = APP_DIR / "dist/handler.wasm"

DEFAULT_SEED = "20261203"
SNAP_B1 = f"meridian-etl-snap-b01-seed{DEFAULT_SEED}"
SNAP_B2 = f"meridian-etl-snap-b02-seed{DEFAULT_SEED}"


def run_cmd(cmd, cwd=None, check=True):
    proc = subprocess.run(
        [str(c) for c in cmd],
        cwd=str(cwd or APP_DIR),
        capture_output=True,
        text=True,
    )
    if check and proc.returncode != 0:
        raise RuntimeError(
            f"Command failed (rc={proc.returncode}): {' '.join(str(c) for c in cmd)}\n"
            f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return proc


def parse_json_output(stdout: str):
    text = stdout.strip()
    if not text:
        raise RuntimeError("expected JSON stdout, got empty string")
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        # Handle trailing or multi-line JSON objects
        for line in reversed(text.splitlines()):
            line = line.strip()
            if line.startswith("{") and line.endswith("}"):
                try:
                    return json.loads(line)
                except json.JSONDecodeError:
                    pass
        raise RuntimeError(f"failed to parse JSON from stdout:\n{text}")


def http_json(method: str, url: str, payload=None):
    data = json.dumps(payload).encode("utf-8") if payload is not None else None
    headers = {"Content-Type": "application/json"} if data is not None else {}
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    with urllib.request.urlopen(req, timeout=5) as resp:
        return resp.status, json.loads(resp.read().decode("utf-8"))


class ManagedBroker:
    def __init__(self, dataset_root: Path, output_root: Path, etl_db: Path, scratch_dir: Path):
        self.dataset_root = dataset_root
        self.output_root = output_root
        self.etl_db = etl_db
        self.addr_file = scratch_dir / f"broker-{int(time.time() * 1000000)}.addr"
        self.proc = None
        self.base_url = None

    def __enter__(self):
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
                    try:
                        status, health = http_json("GET", f"{url}/health")
                        if status == 200 and health.get("ok"):
                            self.base_url = url
                            return self
                    except Exception:
                        pass
            if self.proc.poll() is not None:
                out, err = self.proc.communicate(timeout=2)
                raise RuntimeError(f"rf-broker exited early: {out}\n{err}")
            time.sleep(0.05)
        raise RuntimeError("timed out waiting for rf-broker startup")

    def __exit__(self, exc_type, exc, tb):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=2)


def verify_etl(dataset_root: Path, etl_db: Path, gt_file: str = "etl-ground-truth.json"):
    proc = run_cmd(
        [
            RF_CERT_HARNESS,
            "verify-etl",
            "--dataset",
            dataset_root,
            "--etl-db",
            etl_db,
            "--ground-truth",
            gt_file,
        ]
    )
    outcome = parse_json_output(proc.stdout)
    if not outcome.get("passed"):
        raise AssertionError(f"rf-cert-harness verify-etl failed ({gt_file}): {outcome}")
    return outcome


def write_input_file(scratch: Path, name: str, data: dict) -> Path:
    p = scratch / name
    p.write_text(json.dumps(data, indent=2))
    return p


def dump_etl_db(etl_db: Path, snapshot_id: str):
    conn = sqlite3.connect(str(etl_db))
    try:
        orders = conn.execute(
            """SELECT order_id, customer_id, organization, product_id, product_name,
                      quantity, amount_cents, currency, event_ts, late_arrival, snapshot_id
               FROM etl_orders WHERE snapshot_id = ? ORDER BY order_id""",
            (snapshot_id,),
        ).fetchall()
        quarantine = conn.execute(
            """SELECT reason, raw_json FROM etl_quarantine
               WHERE snapshot_id = ? ORDER BY reason, raw_json""",
            (snapshot_id,),
        ).fetchall()
        commit = conn.execute(
            """SELECT snapshot_id, watermark, committed_orders, quarantined_orders,
                      deduplicated_rows, total_revenue_cents
               FROM etl_commits WHERE snapshot_id = ?""",
            (snapshot_id,),
        ).fetchone()
        return orders, quarantine, commit
    finally:
        conn.close()


def count_expected_valid_late_arrivals(dataset_root: Path, etl_rel: str) -> int:
    customers = set()
    with (dataset_root / etl_rel / "customers.csv").open() as f:
        next(f)
        for line in f:
            if line.strip():
                customers.add(line.split(",")[0].strip())
    products = set()
    with (dataset_root / etl_rel / "products.csv").open() as f:
        next(f)
        for line in f:
            if line.strip():
                products.add(line.split(",")[0].strip())
    seen_late = set()
    with (dataset_root / etl_rel / "orders.jsonl").open() as f:
        for line in f:
            if not line.strip():
                continue
            r = json.loads(line)
            oid = (r.get("orderId") or r.get("order_id") or "").strip()
            cid = (r.get("customerId") or r.get("customer_id") or "").strip()
            pid = (r.get("productId") or r.get("product_id") or "").strip()
            qty = r.get("quantity")
            amt = r.get("amountCents") if "amountCents" in r else r.get("amount_cents")
            ccy = (r.get("currency") or "").strip()
            ts = (r.get("eventTs") or r.get("event_ts") or "").strip()
            late = r.get("lateArrival") if "lateArrival" in r else r.get("late_arrival", False)
            if (
                oid
                and isinstance(qty, int)
                and qty > 0
                and isinstance(amt, int)
                and amt > 0
                and ccy == "USD"
                and ts.startswith("2026-")
                and cid in customers
                and pid in products
                and bool(late)
            ):
                seen_late.add(oid)
    return len(seen_late)


def main():
    for bin_path in (RIPPFLOW, MERIDIAN_GEN, RF_BROKER, RF_CERT_HARNESS, WASM_ARTIFACT):
        if not bin_path.is_file():
            raise FileNotFoundError(f"Required binary/artifact not found: {bin_path}")

    scratch = Path(tempfile.mkdtemp(prefix="rf-enterprise-etl-scenarios-"))
    results = []
    timings = {}

    try:
        # Preflight validations
        run_cmd([RIPPFLOW, "validate", WORKFLOW_JSON, "--handlers", HANDLERS_JSON, "--json"])
        run_cmd([RIPPFLOW, "validate", WORKFLOW_YAML, "--handlers", HANDLERS_JSON, "--json"])
        run_cmd([RIPPFLOW, "edge", "validate", "--workflow-def", WORKFLOW_JSON, "--handlers", HANDLERS_JSON, "--json"])
        run_cmd([RIPPFLOW, "doctor", "--handlers", HANDLERS_JSON])
        wasm_val = parse_json_output(
            run_cmd([RIPPFLOW, "wasm", "validate", WASM_ARTIFACT, "--guest-profile", "wasm-micro", "--json"]).stdout
        )
        assert wasm_val["ok"] is True

        # Generate Smoke batch 1 dataset
        dataset_root = scratch / "dataset"
        run_cmd(
            [
                MERIDIAN_GEN,
                "generate",
                "--profile",
                "smoke",
                "--domains",
                "etl",
                "--seed",
                DEFAULT_SEED,
                "--out",
                dataset_root,
            ]
        )

        # Shared broker & destination DB for Scenarios 1, 2, 3, 4, 9
        out_main = scratch / "out-main"
        db_main = scratch / "etl-main.db"

        with ManagedBroker(dataset_root, out_main, db_main, scratch) as broker:
            # ── Scenario 1: Normal full ingestion (Smoke 765 ETL records) ─────
            t0 = time.perf_counter()
            inp1 = write_input_file(
                scratch,
                "inp-s1.json",
                {
                    "brokerUrl": broker.base_url,
                    "etlDir": "etl",
                    "partitionCount": 4,
                    "runId": "scen01-full",
                },
            )
            dev_res1 = run_cmd(
                [
                    RIPPFLOW,
                    "dev",
                    WORKFLOW_JSON,
                    "--handlers",
                    HANDLERS_JSON,
                    "--shards",
                    "part-0,part-1,part-2,part-3",
                    "--input",
                    inp1,
                    "--json",
                ],
                cwd=scratch,
            )
            s1_ms = round((time.perf_counter() - t0) * 1000, 1)
            timings["scenario_1_dev_ms"] = s1_ms
            dev_json1 = parse_json_output(dev_res1.stdout)
            v1 = verify_etl(dataset_root, db_main, "etl-ground-truth.json")
            _, wm1 = http_json("GET", f"{broker.base_url}/v1/etl/watermark")
            assert wm1["latestCommit"]["snapshotId"] == SNAP_B1
            assert wm1["latestCommit"]["watermark"] == "2026-11-01T23:59:59Z"
            assert wm1["totalCommittedOrders"] == 336
            assert wm1["totalQuarantinedRows"] == 8
            assert wm1["totalRevenueCents"] == 11_457_555_000

            rep1_path = out_main / f"etl-reconciled/{SNAP_B1}-report.json"
            rep1 = json.loads(rep1_path.read_text())
            assert rep1["accounting"]["exactBalanceVerified"] is True
            assert rep1["commit"]["commitPayloadBytes"] <= 65_536
            assert len(rep1["productRollups"]) == 38
            assert len(rep1["topOrganizationRollups"]) > 0
            results.append(
                {
                    "scenario": "01_normal_full_ingestion",
                    "passed": True,
                    "durationMs": s1_ms,
                    "commitPayloadBytes": rep1["commit"]["commitPayloadBytes"],
                    "wireCompactionTier": rep1["commit"]["wireCompactionTier"],
                    "outputSha256": rep1["determinism"]["outputSha256"],
                    "verified": v1["passed"],
                    "devStatus": dev_json1.get("status", "ok"),
                }
            )

            # ── Scenario 2: Incremental ingestion (batch 2 into SAME dest DB) ─
            run_cmd(
                [
                    MERIDIAN_GEN,
                    "generate",
                    "--profile",
                    "smoke",
                    "--domains",
                    "etl",
                    "--incremental",
                    "--batch",
                    "2",
                    "--seed",
                    DEFAULT_SEED,
                    "--out",
                    dataset_root,
                ]
            )
            t0 = time.perf_counter()
            inp2 = write_input_file(
                scratch,
                "inp-s2.json",
                {
                    "brokerUrl": broker.base_url,
                    "etlDir": "etl/batch-2",
                    "partitionCount": 4,
                    "runId": "scen02-incremental-b2",
                },
            )
            run_cmd(
                [
                    RIPPFLOW,
                    "dev",
                    WORKFLOW_YAML,
                    "--handlers",
                    HANDLERS_JSON,
                    "--shards",
                    "part-0,part-1,part-2,part-3",
                    "--input",
                    inp2,
                    "--json",
                ],
                cwd=scratch,
            )
            s2_ms = round((time.perf_counter() - t0) * 1000, 1)
            timings["scenario_2_incremental_ms"] = s2_ms
            v2 = verify_etl(dataset_root, db_main, "etl-ground-truth-batch-2.json")
            v1_still = verify_etl(dataset_root, db_main, "etl-ground-truth.json")
            _, wm2 = http_json("GET", f"{broker.base_url}/v1/etl/watermark")
            assert wm2["latestCommit"]["snapshotId"] == SNAP_B2
            assert wm2["latestCommit"]["watermark"] == "2026-11-02T23:59:59Z"
            assert wm2["totalCommittedOrders"] == 336 + 332
            assert wm2["totalQuarantinedRows"] == 8 + 12
            assert wm2["totalRevenueCents"] == 11_457_555_000 + 11_683_175_000

            rep2 = json.loads((out_main / f"etl-reconciled/{SNAP_B2}-report.json").read_text())
            assert rep2["commit"]["commitPayloadBytes"] <= 65_536
            results.append(
                {
                    "scenario": "02_incremental_ingestion",
                    "passed": True,
                    "durationMs": s2_ms,
                    "watermarkBefore": wm1["latestCommit"]["watermark"],
                    "watermarkAfter": wm2["latestCommit"]["watermark"],
                    "commitPayloadBytes": rep2["commit"]["commitPayloadBytes"],
                    "wireCompactionTier": rep2["commit"]["wireCompactionTier"],
                    "cumulativeOrders": wm2["totalCommittedOrders"],
                    "verifiedB1": v1_still["passed"],
                    "verifiedB2": v2["passed"],
                }
            )

            # ── Scenario 3: Duplicate source records ──────────────────────────
            gt1 = json.loads((dataset_root / "ground-truth/etl-ground-truth.json").read_text())
            gt2 = json.loads((dataset_root / "ground-truth/etl-ground-truth-batch-2.json").read_text())
            orders_b1, quar_b1, commit_b1 = dump_etl_db(db_main, SNAP_B1)
            orders_b2, quar_b2, commit_b2 = dump_etl_db(db_main, SNAP_B2)

            assert commit_b1[4] == gt1["expectedDeduplicatedRows"] == 23
            assert commit_b2[4] == gt2["expectedDeduplicatedRows"] == 15
            assert len(orders_b1) == len({o[0] for o in orders_b1}) == 336
            assert len(orders_b2) == len({o[0] for o in orders_b2}) == 332

            # Verify duplicates spanned multiple partitions prior to global fan-in dedup
            part_valid_sum = 0
            for idx in range(4):
                pjson = json.loads((out_main / f"etl-partitions/{SNAP_B1}/part-{idx}.json").read_text())
                part_valid_sum += len(pjson["validRows"])
            assert part_valid_sum == 336 + 23 == 359

            results.append(
                {
                    "scenario": "03_duplicate_source_records",
                    "passed": True,
                    "batch1PreDedupValidRows": part_valid_sum,
                    "batch1Deduplicated": commit_b1[4],
                    "batch2Deduplicated": commit_b2[4],
                    "zeroDuplicatePrimaryKeys": True,
                }
            )

            # ── Scenario 4: Invalid schemas ───────────────────────────────────
            assert len(quar_b1) == gt1["expectedQuarantinedOrders"] == 8
            assert len(quar_b2) == gt2["expectedQuarantinedOrders"] == 12
            reasons_joined = " ".join(r for r, _ in quar_b1)
            for expected_reason in (
                "missing_order_id",
                "non_positive_quantity",
                "invalid_currency",
                "invalid_event_ts",
                "unknown_customer_id",
            ):
                assert expected_reason in reasons_joined, f"missing reason {expected_reason} in {reasons_joined}"
            for _, raw_json in quar_b1 + quar_b2:
                json.loads(raw_json)  # valid JSON audit payload

            conn = sqlite3.connect(str(db_main))
            bad_leaked = conn.execute(
                """SELECT COUNT(*) FROM etl_orders
                   WHERE order_id = '' OR quantity <= 0 OR amount_cents <= 0
                      OR currency != 'USD' OR event_ts NOT LIKE '2026-%'"""
            ).fetchone()[0]
            conn.close()
            assert bad_leaked == 0

            results.append(
                {
                    "scenario": "04_invalid_schemas",
                    "passed": True,
                    "batch1Quarantined": len(quar_b1),
                    "batch2Quarantined": len(quar_b2),
                    "invalidRowsLeakedToDestination": bad_leaked,
                }
            )

            # ── Scenario 9: Late-arriving records (from Batch 2) ──────────────
            expected_late = count_expected_valid_late_arrivals(dataset_root, "etl/batch-2")
            conn = sqlite3.connect(str(db_main))
            late_count, min_late_ts, max_late_ts = conn.execute(
                """SELECT COUNT(*), MIN(event_ts), MAX(event_ts)
                   FROM etl_orders WHERE snapshot_id = ? AND late_arrival = 1""",
                (SNAP_B2,),
            ).fetchone()
            conn.close()
            assert expected_late > 0
            assert late_count == expected_late, f"expected {expected_late} late arrivals, got {late_count}"
            assert max_late_ts < "2026-11-01T23:59:59Z"
            assert rep2["metrics"]["lateArrivalCount"] == expected_late

            results.append(
                {
                    "scenario": "09_late_arriving_records",
                    "passed": True,
                    "expectedLateArrivals": expected_late,
                    "committedLateArrivals": late_count,
                    "minLateEventTs": min_late_ts,
                    "maxLateEventTs": max_late_ts,
                }
            )

        # ── Scenario 5: Failed transformation partition (retry succeeds) ──────
        out_s5 = scratch / "out-s5"
        db_s5 = scratch / "etl-s5.db"
        cp_s5 = scratch / "cp-s5.db"
        with ManagedBroker(dataset_root, out_s5, db_s5, scratch) as broker:
            t0 = time.perf_counter()
            inp5 = write_input_file(
                scratch,
                "inp-s5.json",
                {
                    "brokerUrl": broker.base_url,
                    "etlDir": "etl",
                    "partitionCount": 4,
                    "runId": "scen05-failed-partition",
                    "failPartitionOnce": "part-2",
                },
            )
            res5 = parse_json_output(
                run_cmd(
                    [
                        RIPPFLOW,
                        "edge",
                        "run",
                        "--workflow-def",
                        WORKFLOW_JSON,
                        "--handlers",
                        HANDLERS_JSON,
                        "--shards",
                        "part-0,part-1,part-2,part-3",
                        "--db",
                        cp_s5,
                        "--input",
                        inp5,
                        "--json",
                    ]
                ).stdout
            )
            s5_ms = round((time.perf_counter() - t0) * 1000, 1)
            assert res5["status"] == "completed"
            assert res5["retries"] == 1, f"expected exactly 1 retry, got {res5['retries']}"
            assert res5["invocations"] == 7, f"expected 7 invocations (1+4+1retry+1), got {res5['invocations']}"
            failed_ev = [
                e
                for e in res5["events"]
                if e.get("event") == "phase_attempt_failed"
                and e.get("phase") == "transform-partition"
                and e.get("shard") == "part-2"
            ]
            assert len(failed_ev) == 1
            v5 = verify_etl(dataset_root, db_s5, "etl-ground-truth.json")
            results.append(
                {
                    "scenario": "05_failed_transformation_partition",
                    "passed": True,
                    "durationMs": s5_ms,
                    "retries": res5["retries"],
                    "invocations": res5["invocations"],
                    "verified": v5["passed"],
                }
            )

        # ── Scenario 6: Destination write failure (watermark does NOT advance) ─
        out_s6 = scratch / "out-s6"
        db_s6 = scratch / "etl-s6.db"
        cp_s6 = scratch / "cp-s6.db"
        with ManagedBroker(dataset_root, out_s6, db_s6, scratch) as broker:
            http_json(
                "POST",
                f"{broker.base_url}/v1/faults/add",
                {
                    "ruleId": "scen6-dest-write-failure",
                    "boundary": "after_guest_before_commit",
                    "targetPattern": SNAP_B1,
                    "triggerHits": [1, 2, 3],
                    "action": "write_failure",
                },
            )
            inp6 = write_input_file(
                scratch,
                "inp-s6.json",
                {
                    "brokerUrl": broker.base_url,
                    "etlDir": "etl",
                    "partitionCount": 4,
                    "runId": "scen06-write-fail",
                },
            )
            fail6 = run_cmd(
                [
                    RIPPFLOW,
                    "edge",
                    "run",
                    "--workflow-def",
                    WORKFLOW_JSON,
                    "--handlers",
                    HANDLERS_JSON,
                    "--shards",
                    "part-0,part-1,part-2,part-3",
                    "--db",
                    cp_s6,
                    "--input",
                    inp6,
                    "--json",
                ],
                check=False,
            )
            assert fail6.returncode != 0, "expected edge run to fail under injected write_failure"

            # Verify watermark did NOT advance and zero rows were committed!
            _, wm6_before = http_json("GET", f"{broker.base_url}/v1/etl/watermark")
            assert wm6_before["latestCommit"] is None
            assert wm6_before["totalCommittedOrders"] == 0
            assert wm6_before["totalQuarantinedRows"] == 0
            _, faults6 = http_json("GET", f"{broker.base_url}/v1/faults/events")
            assert len(faults6["events"]) == 3

            # Recover & retry (hit 4 succeeds cleanly without re-running upstream stages!)
            rec6 = parse_json_output(
                run_cmd(
                    [
                        RIPPFLOW,
                        "edge",
                        "recover",
                        "--workflow-def",
                        WORKFLOW_JSON,
                        "--handlers",
                        HANDLERS_JSON,
                        "--shards",
                        "part-0,part-1,part-2,part-3",
                        "--db",
                        cp_s6,
                        "--tenant",
                        "edge-local",
                        "--json",
                    ]
                ).stdout
            )
            assert rec6["recoveredTasksCount"] == 1
            _, wm6_after = http_json("GET", f"{broker.base_url}/v1/etl/watermark")
            assert wm6_after["latestCommit"]["watermark"] == "2026-11-01T23:59:59Z"
            assert wm6_after["totalCommittedOrders"] == 336
            v6 = verify_etl(dataset_root, db_s6, "etl-ground-truth.json")
            results.append(
                {
                    "scenario": "06_destination_write_failure",
                    "passed": True,
                    "faultsFired": len(faults6["events"]),
                    "watermarkBeforeRetry": wm6_before["latestCommit"],
                    "watermarkAfterRetry": wm6_after["latestCommit"]["watermark"],
                    "recoveredTasks": rec6["recoveredTasksCount"],
                    "verified": v6["passed"],
                }
            )

        # ── Scenario 7: Restart immediately before commit ─────────────────────
        out_s7 = scratch / "out-s7"
        db_s7 = scratch / "etl-s7.db"
        cp_s7 = scratch / "cp-s7.db"
        with ManagedBroker(dataset_root, out_s7, db_s7, scratch) as broker:
            http_json(
                "POST",
                f"{broker.base_url}/v1/faults/add",
                {
                    "ruleId": "scen7-pre-commit-crash",
                    "boundary": "after_guest_before_commit",
                    "targetPattern": SNAP_B1,
                    "triggerHits": [1, 2, 3],
                    "action": "abort_process_simulated_crash",
                },
            )
            inp7 = write_input_file(
                scratch,
                "inp-s7.json",
                {
                    "brokerUrl": broker.base_url,
                    "etlDir": "etl",
                    "partitionCount": 4,
                    "runId": "scen07-restart-pre-commit",
                },
            )
            fail7 = run_cmd(
                [
                    RIPPFLOW,
                    "edge",
                    "run",
                    "--workflow-def",
                    WORKFLOW_JSON,
                    "--handlers",
                    HANDLERS_JSON,
                    "--shards",
                    "part-0,part-1,part-2,part-3",
                    "--db",
                    cp_s7,
                    "--input",
                    inp7,
                    "--json",
                ],
                check=False,
            )
            assert fail7.returncode != 0
            _, wm7_before = http_json("GET", f"{broker.base_url}/v1/etl/watermark")
            assert wm7_before["latestCommit"] is None
            assert wm7_before["totalCommittedOrders"] == 0

            # Cold process restart via `rippflow edge recover`
            rec7 = parse_json_output(
                run_cmd(
                    [
                        RIPPFLOW,
                        "edge",
                        "recover",
                        "--workflow-def",
                        WORKFLOW_JSON,
                        "--handlers",
                        HANDLERS_JSON,
                        "--shards",
                        "part-0,part-1,part-2,part-3",
                        "--db",
                        cp_s7,
                        "--tenant",
                        "edge-local",
                        "--json",
                    ]
                ).stdout
            )
            assert rec7["recoveredTasksCount"] == 1
            rep7_run = rec7["reports"][0]
            assert rep7_run["resumed"] is True
            resumed_ev = [e for e in rep7_run["events"] if e.get("event") == "workflow_resumed"]
            assert len(resumed_ev) == 1
            assert resumed_ev[0]["restoredShardCheckpoints"] == 5
            invoked_after_resume = [
                e["phase"] for e in rep7_run["events"] if e.get("event") == "phase_invoking"
            ]
            assert invoked_after_resume == ["reconcile-and-commit"], (
                f"expected ONLY reconcile-and-commit on resume, got {invoked_after_resume}"
            )
            _, wm7_after = http_json("GET", f"{broker.base_url}/v1/etl/watermark")
            assert wm7_after["latestCommit"]["watermark"] == "2026-11-01T23:59:59Z"
            v7 = verify_etl(dataset_root, db_s7, "etl-ground-truth.json")
            results.append(
                {
                    "scenario": "07_restart_immediately_before_commit",
                    "passed": True,
                    "restoredShardCheckpoints": 5,
                    "phasesReexecutedOnRecovery": invoked_after_resume,
                    "watermarkBeforeRecovery": None,
                    "watermarkAfterRecovery": wm7_after["latestCommit"]["watermark"],
                    "verified": v7["passed"],
                }
            )

        # ── Scenario 8: Restart immediately after commit (idempotent replay) ──
        # 8A: Automatic in-run retry via `rippflow dev`
        out_s8a = scratch / "out-s8a"
        db_s8a = scratch / "etl-s8a.db"
        with ManagedBroker(dataset_root, out_s8a, db_s8a, scratch) as broker:
            http_json(
                "POST",
                f"{broker.base_url}/v1/faults/add",
                {
                    "ruleId": "scen8a-post-commit-ack-drop",
                    "boundary": "after_commit_before_ack",
                    "targetPattern": SNAP_B1,
                    "triggerHits": [1],
                    "action": "drop_ack_after_commit",
                },
            )
            inp8a = write_input_file(
                scratch,
                "inp-s8a.json",
                {
                    "brokerUrl": broker.base_url,
                    "etlDir": "etl",
                    "partitionCount": 4,
                    "runId": "scen08a-dev-retry",
                },
            )
            run_cmd(
                [
                    RIPPFLOW,
                    "dev",
                    WORKFLOW_JSON,
                    "--handlers",
                    HANDLERS_JSON,
                    "--shards",
                    "part-0,part-1,part-2,part-3",
                    "--input",
                    inp8a,
                    "--json",
                ],
                cwd=scratch,
            )
            rep8a = json.loads((out_s8a / f"etl-reconciled/{SNAP_B1}-report.json").read_text())
            assert rep8a["commit"]["idempotentReplay"] is True
            v8a = verify_etl(dataset_root, db_s8a, "etl-ground-truth.json")

        # 8B: Cross-process SQLite checkpoint restart via `edge run` + `edge recover`
        out_s8b = scratch / "out-s8b"
        db_s8b = scratch / "etl-s8b.db"
        cp_s8b = scratch / "cp-s8b.db"
        wf_single_commit = json.loads(WORKFLOW_JSON.read_text())
        wf_single_commit["phases"]["reconcile-and-commit"]["sla"]["max_attempts"] = 1
        wf_s8b_path = scratch / "workflow-s8b.json"
        wf_s8b_path.write_text(json.dumps(wf_single_commit, indent=2))

        with ManagedBroker(dataset_root, out_s8b, db_s8b, scratch) as broker:
            http_json(
                "POST",
                f"{broker.base_url}/v1/faults/add",
                {
                    "ruleId": "scen8b-post-commit-crash",
                    "boundary": "after_commit_before_ack",
                    "targetPattern": SNAP_B1,
                    "triggerHits": [1],
                    "action": "drop_ack_after_commit",
                },
            )
            inp8b = write_input_file(
                scratch,
                "inp-s8b.json",
                {
                    "brokerUrl": broker.base_url,
                    "etlDir": "etl",
                    "partitionCount": 4,
                    "runId": "scen08b-edge-recover",
                },
            )
            fail8b = run_cmd(
                [
                    RIPPFLOW,
                    "edge",
                    "run",
                    "--workflow-def",
                    wf_s8b_path,
                    "--handlers",
                    HANDLERS_JSON,
                    "--shards",
                    "part-0,part-1,part-2,part-3",
                    "--db",
                    cp_s8b,
                    "--input",
                    inp8b,
                    "--json",
                ],
                check=False,
            )
            assert fail8b.returncode != 0

            # Confirm destination DB ALREADY committed atomically BEFORE process terminated
            _, wm8b_mid = http_json("GET", f"{broker.base_url}/v1/etl/watermark")
            assert wm8b_mid["totalCommittedOrders"] == 336
            assert wm8b_mid["latestCommit"]["watermark"] == "2026-11-01T23:59:59Z"

            # Now recover across process restart -> must hit idempotentReplay: true with zero duplicates!
            rec8b = parse_json_output(
                run_cmd(
                    [
                        RIPPFLOW,
                        "edge",
                        "recover",
                        "--workflow-def",
                        wf_s8b_path,
                        "--handlers",
                        HANDLERS_JSON,
                        "--shards",
                        "part-0,part-1,part-2,part-3",
                        "--db",
                        cp_s8b,
                        "--tenant",
                        "edge-local",
                        "--json",
                    ]
                ).stdout
            )
            assert rec8b["recoveredTasksCount"] == 1
            assert rec8b["reports"][0]["finalOutput"]["idempotentReplay"] is True
            _, wm8b_after = http_json("GET", f"{broker.base_url}/v1/etl/watermark")
            assert wm8b_after["totalCommittedOrders"] == 336
            assert wm8b_after["totalQuarantinedRows"] == 8
            v8b = verify_etl(dataset_root, db_s8b, "etl-ground-truth.json")
            results.append(
                {
                    "scenario": "08_restart_immediately_after_commit",
                    "passed": True,
                    "devAutoRetryIdempotentReplay": rep8a["commit"]["idempotentReplay"],
                    "edgeRecoverIdempotentReplay": rec8b["reports"][0]["finalOutput"]["idempotentReplay"],
                    "ordersAfterRecovery": wm8b_after["totalCommittedOrders"],
                    "verifiedDev": v8a["passed"],
                    "verifiedEdge": v8b["passed"],
                }
            )

        # ── Scenario 10: Deterministic output verification (Run A vs Run B vs 2-shard Run C) ─
        def execute_independent_run(tag: str, shards: str, partition_count: int):
            out_dir = scratch / f"out-{tag}"
            db_path = scratch / f"etl-{tag}.db"
            with ManagedBroker(dataset_root, out_dir, db_path, scratch) as broker:
                inp = write_input_file(
                    scratch,
                    f"inp-{tag}.json",
                    {
                        "brokerUrl": broker.base_url,
                        "etlDir": "etl",
                        "partitionCount": partition_count,
                        "runId": f"scen10-{tag}",
                    },
                )
                t0 = time.perf_counter()
                run_cmd(
                    [
                        RIPPFLOW,
                        "edge",
                        "run",
                        "--workflow-def",
                        WORKFLOW_JSON,
                        "--handlers",
                        HANDLERS_JSON,
                        "--shards",
                        shards,
                        "--input",
                        inp,
                        "--json",
                    ]
                )
                elapsed_ms = round((time.perf_counter() - t0) * 1000, 1)
                v = verify_etl(dataset_root, db_path, "etl-ground-truth.json")
                rep = json.loads((out_dir / f"etl-reconciled/{SNAP_B1}-report.json").read_text())
                orders, quar, commit = dump_etl_db(db_path, SNAP_B1)
                return {
                    "digest": rep["determinism"]["outputSha256"],
                    "orders": orders,
                    "quar": quar,
                    "commit": commit,
                    "elapsedMs": elapsed_ms,
                    "verified": v["passed"],
                }

        run_a = execute_independent_run("det-a", "part-0,part-1,part-2,part-3", 4)
        run_b = execute_independent_run("det-b", "part-0,part-1,part-2,part-3", 4)
        run_c = execute_independent_run("det-c-2shards", "part-0,part-1", 2)

        assert run_a["digest"] == run_b["digest"] == run_c["digest"]
        assert run_a["orders"] == run_b["orders"] == run_c["orders"]
        assert run_a["quar"] == run_b["quar"] == run_c["quar"]
        assert run_a["commit"] == run_b["commit"] == run_c["commit"]

        results.append(
            {
                "scenario": "10_deterministic_output_verification",
                "passed": True,
                "canonicalOutputSha256": run_a["digest"],
                "runA_4shards_ms": run_a["elapsedMs"],
                "runB_4shards_ms": run_b["elapsedMs"],
                "runC_2shards_ms": run_c["elapsedMs"],
                "bitForBitIdenticalAcrossRunsAndTopologies": True,
            }
        )

        # Sort summary cleanly by scenario number
        results.sort(key=lambda r: r["scenario"])
        summary = {
            "app": "deterministic/enterprise-etl",
            "wasmArtifactSha256": wasm_val["sha256"],
            "wasmArtifactBytes": wasm_val["sizeBytes"],
            "totalScenarios": len(results),
            "passedScenarios": sum(1 for r in results if r["passed"]),
            "allPassed": all(r["passed"] for r in results) and len(results) == 10,
            "scenarios": results,
        }
        print(json.dumps(summary, indent=2))
        if not summary["allPassed"]:
            sys.exit(1)
    finally:
        shutil.rmtree(scratch, ignore_errors=True)
        shutil.rmtree(APP_DIR / ".outputs", ignore_errors=True)


if __name__ == "__main__":
    main()
