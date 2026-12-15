#!/usr/bin/env python3
"""End-to-end runtime verification suite for all converted classic, edge, cloud, and async WASM examples."""

from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from typing import Any


REPO_ROOT = Path(__file__).resolve().parent.parent


def find_rippflow() -> str:
    env_bin = os.environ.get("RIPPFLOW_BIN")
    if env_bin and Path(env_bin).is_file():
        return env_bin
    default = REPO_ROOT.parent / "rippflow-cli" / "target" / "release" / "rippflow"
    if default.is_file():
        return str(default)
    found = shutil.which("rippflow")
    if found:
        return found
    raise SystemExit("ERROR: rippflow binary not found. Set RIPPFLOW_BIN.")


def run_json(cmd: list[str], cwd: Path, env: dict[str, str] | None = None, expect_ok: bool = True) -> dict[str, Any]:
    merged = os.environ.copy()
    if env:
        merged.update(env)
    proc = subprocess.run(cmd, cwd=str(cwd), env=merged, capture_output=True, text=True, check=False)
    if expect_ok and proc.returncode != 0:
        raise AssertionError(f"Command failed ({proc.returncode}): {' '.join(cmd)}\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}")
    raw = proc.stdout.strip()
    if not raw:
        raise AssertionError(f"Empty JSON output for {' '.join(cmd)}\nSTDERR:\n{proc.stderr}")
    data = json.loads(raw)
    if expect_ok:
        report = data.get("report") if isinstance(data, dict) and "report" in data else data
        assert report.get("status") in ("completed", None), (cmd, data)
    return data


def get_report(data: dict[str, Any]) -> dict[str, Any]:
    if isinstance(data.get("report"), dict):
        return data["report"]
    return data


def handler_completed_payloads(report: dict[str, Any]) -> list[dict[str, Any]]:
    return [
        ev
        for ev in report.get("events", [])
        if ev.get("event") == "handler_completed"
    ]


def test_hello(rf: str) -> None:
    d = REPO_ROOT / "examples" / "hello"
    rep = get_report(run_json([rf, "dev", "workflow.json", "--handlers", "handlers.json", "--json"], cwd=d))
    assert rep["status"] == "completed"
    done = handler_completed_payloads(rep)
    assert len(done) == 2
    for ev in done:
        assert ev["payload"]["runtime"] == "wasm-rust"
        assert ev["payload"]["sandbox"] == "wasm-micro"
    print("  [PASS] examples/hello (classic_rust.wasm)")


def test_polyglot(rf: str) -> None:
    d = REPO_ROOT / "examples" / "polyglot"
    rep = get_report(
        run_json(
            [rf, "dev", "polyglot.workflow.json", "--handlers", "polyglot.handlers.json", "--shards", "stmt-jan.pdf,stmt-feb.pdf", "--json"],
            cwd=d,
        )
    )
    assert rep["status"] == "completed"
    done = handler_completed_payloads(rep)
    runtimes = {ev["payload"].get("runtime") for ev in done if isinstance(ev.get("payload"), dict)}
    assert {"wasm-typescript", "wasm-rust"}.issubset(runtimes), runtimes
    reworks = [ev for ev in done if ev.get("outcome") == "rework" and ev.get("shard") == "stmt-feb.pdf"]
    assert len(reworks) == 1, reworks
    print("  [PASS] examples/polyglot (Rust WASM + TypeScript WASM + stmt-feb rework)")


def test_media(rf: str) -> None:
    d = REPO_ROOT / "examples" / "media"
    rep = get_report(
        run_json(
            [rf, "dev", "media.workflow.json", "--handlers", "media.handlers.json", "--shards", "scene-01.mp4,scene-02.mp4,scene-03.mp4", "--json"],
            cwd=d,
        )
    )
    assert rep["status"] == "completed"
    done = handler_completed_payloads(rep)
    reworks = [ev for ev in done if ev.get("outcome") == "rework" and ev.get("shard") == "scene-02.mp4"]
    assert len(reworks) == 1, reworks
    print("  [PASS] examples/media (classic_rust.wasm + scene-02 rework)")


def test_resume(rf: str) -> None:
    d = REPO_ROOT / "examples" / "resume"
    rep = get_report(run_json([rf, "dev", "resume.workflow.json", "--handlers", "resume.handlers.json", "--json"], cwd=d))
    assert rep["status"] == "completed"
    phases = {ev["phase"] for ev in handler_completed_payloads(rep)}
    assert {
        "resume-analysis",
        "resume-scope-runner",
        "resume-compensation-runner",
        "resume-role-modeling-runner",
        "resume-editor-runner",
        "resume-talking-points-runner",
        "resume-issue-review-runner",
        "finalize-resume-analysis",
    }.issubset(phases), phases
    print("  [PASS] examples/resume (classic_rust.wasm 8-phase join)")


def test_failure(rf: str) -> None:
    d = REPO_ROOT / "examples" / "failure"
    # 1. Recoverable shard reworks once then succeeds
    rep = get_report(
        run_json(
            [rf, "dev", "failure.workflow.json", "--handlers", "failure.handlers.json", "--shards", "recoverable-item.bin", "--json"],
            cwd=d,
        )
    )
    assert rep["status"] == "completed"
    assert any(ev.get("outcome") == "rework" for ev in handler_completed_payloads(rep))

    # 2. Persistent corrupt shard exhausts rework cap
    res_corrupt = run_json(
        [rf, "dev", "failure.workflow.json", "--handlers", "failure.handlers.json", "--shards", "corrupt-item.bin", "--json"],
        cwd=d,
        expect_ok=False,
    )
    assert res_corrupt.get("ok") is False or get_report(res_corrupt).get("status") == "failed"

    # 3. Fatal crash shard fails immediately with SIMULATED_FATAL_CRASH
    res_fatal = run_json(
        [rf, "dev", "failure.workflow.json", "--handlers", "failure.handlers.json", "--shards", "fatal-crash.bin", "--json"],
        cwd=d,
        expect_ok=False,
    )
    raw = json.dumps(res_fatal)
    assert "SIMULATED_FATAL_CRASH" in raw, raw
    print("  [PASS] examples/failure (recoverable + corrupt exhaustion + SIMULATED_FATAL_CRASH)")


def test_fintech_reconciliation(rf: str) -> None:
    d = REPO_ROOT / "examples" / "fintech-reconciliation"
    rep = get_report(
        run_json(
            [rf, "dev", "workflow.json", "--handlers", "handlers.json", "--shards", "stmt-jan.pdf,stmt-feb.pdf", "--json"],
            cwd=d,
        )
    )
    assert rep["status"] == "completed"
    assert any(ev.get("outcome") == "rework" and ev.get("shard") == "stmt-feb.pdf" for ev in handler_completed_payloads(rep))
    print("  [PASS] examples/fintech-reconciliation (classic_rust.wasm + rework)")


def test_edge_native(rf: str, tmpdir: Path) -> None:
    cases = [
        ("sensor", None),
        ("vision", None),
        ("document", None),
        ("recovery", "shard-001"),
    ]
    for sub, shards in cases:
        d = REPO_ROOT / "examples" / "edge-native" / sub
        extra = []
        if (d / "input.json").is_file():
            extra.extend(["--input", "input.json"])
        if shards:
            extra.extend(["--shards", shards])
        # 1. rippflow dev
        rep = get_report(
            run_json([rf, "dev", "workflow.json", "--handlers", "handlers.json", *extra, "--json"], cwd=d)
        )
        assert rep["status"] == "completed", (sub, rep)
        done = handler_completed_payloads(rep)
        assert done and all(ev["payload"].get("airGapped") is True for ev in done), (sub, done)

        # 2. rippflow edge run --db (SQLite durable air-gapped edge runtime)
        db_path = tmpdir / f"edge-{sub}.db"
        edge_proc = subprocess.run(
            [rf, "edge", "run", "--workflow", "workflow.json", "--handlers", "handlers.json", *extra, "--db", str(db_path), "--json"],
            cwd=str(d),
            capture_output=True,
            text=True,
            check=False,
        )
        assert edge_proc.returncode == 0, f"edge run failed for {sub}:\n{edge_proc.stdout}\n{edge_proc.stderr}"
        edge_data = json.loads(edge_proc.stdout)
        edge_rep = get_report(edge_data)
        assert edge_rep.get("status") == "completed", (sub, edge_data)
        print(f"  [PASS] examples/edge-native/{sub} (edge_wasm.wasm on dev + edge SQLite)")


def test_cloud_connectors(rf: str, tmpdir: Path) -> None:
    # 1. Mock quick starts still work credential-free with explicit localMock=true
    d_iam = REPO_ROOT / "examples" / "scoped-iam"
    rep_iam = get_report(run_json([rf, "dev", "workflow.json", "--handlers", "handlers.json", "--json"], cwd=d_iam))
    assert rep_iam["status"] == "completed"
    done_iam = handler_completed_payloads(rep_iam)
    assert len(done_iam) == 1
    assert done_iam[0]["payload"]["embeddedAwsCredentials"] is False
    assert done_iam[0]["payload"]["localMock"] is True
    assert done_iam[0]["payload"]["sandbox"] == "wasm-micro"

    d_s3 = REPO_ROOT / "examples" / "s3-pipeline"
    rep_s3 = get_report(
        run_json(
            [rf, "dev", "workflow.json", "--handlers", "handlers.json", "--shards", "a,b", "--json"],
            cwd=d_s3,
        )
    )
    assert rep_s3["status"] == "completed"
    done_s3 = {ev["phase"]: ev["payload"] for ev in handler_completed_payloads(rep_s3)}
    assert done_s3["pull_from_s3"]["embeddedAwsCredentials"] is False
    assert done_s3["pull_from_s3"]["localMock"] is True
    assert done_s3["mutate_records"]["airGapped"] is True
    assert done_s3["mutate_records"]["enriched"]["taxCents"] == 2475
    assert done_s3["mutate_records"]["enriched"]["totalCents"] == 32475
    assert done_s3["push_to_s3"]["embeddedAwsCredentials"] is False
    assert done_s3["push_to_s3"]["localMock"] is True
    assert done_s3["push_to_s3"]["totalCents"] == 32475
    print("  [PASS] examples/scoped-iam & examples/s3-pipeline (mock quick start)")

    # 2. Explicit connected mode MUST fail closed when proxyUrl binding is missing
    missing_proxy_input = tmpdir / "missing_proxy.json"
    missing_proxy_input.write_text(json.dumps({"connectorMode": "connected"}), encoding="utf-8")

    iam_missing = run_json(
        [rf, "dev", "workflow.json", "--handlers", "handlers.json", "--input", str(missing_proxy_input), "--json"],
        cwd=d_iam,
        expect_ok=False,
    )
    assert "MISSING_PROXY_BINDING" in json.dumps(iam_missing), iam_missing

    s3_missing = run_json(
        [rf, "dev", "workflow.json", "--handlers", "handlers.json", "--shards", "a", "--input", str(missing_proxy_input), "--json"],
        cwd=d_s3,
        expect_ok=False,
    )
    assert "MISSING_PROXY_BINDING" in json.dumps(s3_missing), s3_missing

    unreachable_proxy_input = tmpdir / "unreachable_proxy.json"
    unreachable_proxy_input.write_text(
        json.dumps({"connectorMode": "connected", "proxyUrl": "http://127.0.0.1:1/v1/roles/s3-reader"}),
        encoding="utf-8",
    )
    s3_unreachable = run_json(
        [rf, "dev", "workflow.json", "--handlers", "handlers.json", "--shards", "a", "--input", str(unreachable_proxy_input), "--json"],
        cwd=d_s3,
        expect_ok=False,
    )
    assert s3_unreachable.get("ok") is False or get_report(s3_unreachable).get("status") == "failed"
    print("  [PASS] explicit connectorMode=connected fails closed on missing or unreachable proxyUrl")

    # 3. Verify AWS-backed STS mode fails closed (deferred pending host X-Rippflow-Auth caller signing)
    sys.path.insert(0, str(REPO_ROOT / "examples" / "wasm-guests"))
    import aws_capability_proxy as cap_proxy  # noqa: PLC0415
    import threading  # noqa: PLC0415

    try:
        cap_proxy.AwsCapabilityStore(cap_proxy.ProxyConfig(backend="aws"))
    except cap_proxy.CapabilityPolicyError as exc:
        assert exc.code == "AWS_BACKEND_DEFERRED_CALLER_AUTH_REQUIRED", exc
    else:
        raise AssertionError("Expected ProxyConfig(backend='aws') to fail closed with AWS_BACKEND_DEFERRED_CALLER_AUTH_REQUIRED")

    # 4. Start runnable host-side local simulation capability proxy on ephemeral loopback port
    proxy_dir = tmpdir / "aws-cap-proxy"
    cfg = cap_proxy.ProxyConfig(backend="local", data_dir=proxy_dir)
    server, store = cap_proxy.create_server(cfg, host="127.0.0.1", port=0)
    # Seed distinct non-mock values so mock defaults (32475 / "PAID") cannot masquerade as proxy results
    store.seed_dynamodb_item("app-orders", "order-123", {"orderId": "order-123", "status": "ready-from-proxy", "amountCents": 47630})
    store.seed_dynamodb_item("secret-orders", "order-999", {"orderId": "order-999", "status": "TOP-SECRET"})
    store.seed_s3_object(
        "app-orders",
        "raw/a.json",
        {"orderId": "a", "items": [{"sku": "MS-PROXY-A", "qty": 4, "unitPriceCents": 11000}]},
    )
    store.seed_s3_object(
        "app-orders",
        "raw/b.json",
        {"orderId": "b", "items": [{"sku": "MS-PROXY-B", "qty": 1, "unitPriceCents": 20000}]},
    )
    store.seed_s3_object(
        "app-orders",
        "raw/c.json",
        {"orderId": "c", "items": [{"sku": "MS-PROXY-C", "qty": 2, "unitPriceCents": 5000}]},
    )
    port = server.server_address[1]
    base_url = f"http://127.0.0.1:{port}"
    srv_thread = threading.Thread(target=server.serve_forever, daemon=True)
    srv_thread.start()

    try:
        # 3a. S3 connected end-to-end read -> air-gapped mutate -> write through proxy
        s3_conn_input = tmpdir / "s3_connected.json"
        s3_conn_input.write_text(
            json.dumps(
                {
                    "connectorMode": "connected",
                    "proxyUrl": f"{base_url}/v1/roles/s3-reader",
                    "pushProxyUrl": f"{base_url}/v1/roles/s3-writer",
                    "bucket": "app-orders",
                    "rawPrefix": "raw",
                    "processedPrefix": "processed",
                }
            ),
            encoding="utf-8",
        )
        rep_s3_conn = get_report(
            run_json(
                [rf, "dev", "workflow.json", "--handlers", "handlers.json", "--shards", "a,b", "--input", str(s3_conn_input), "--json"],
                cwd=d_s3,
            )
        )
        assert rep_s3_conn["status"] == "completed"
        by_phase_shard = {(ev["phase"], ev.get("shard")): ev["payload"] for ev in handler_completed_payloads(rep_s3_conn)}
        assert by_phase_shard[("pull_from_s3", "a")]["localMock"] is False
        assert by_phase_shard[("pull_from_s3", "a")]["roleAlias"] == "s3-reader"
        assert by_phase_shard[("mutate_records", "a")]["airGapped"] is True
        assert by_phase_shard[("push_to_s3", "a")]["localMock"] is False
        assert by_phase_shard[("push_to_s3", "a")]["proxyVerified"] is True
        assert by_phase_shard[("push_to_s3", "a")]["roleAlias"] == "s3-writer"
        assert by_phase_shard[("push_to_s3", "a")]["totalCents"] == 47630
        assert by_phase_shard[("push_to_s3", "b")]["totalCents"] == 21650

        # Verify actual persisted S3 objects on disk match computed totals & digests
        out_a = json.loads((proxy_dir / "s3" / "app-orders" / "processed" / "a.json").read_text(encoding="utf-8"))
        out_b = json.loads((proxy_dir / "s3" / "app-orders" / "processed" / "b.json").read_text(encoding="utf-8"))
        assert out_a["enriched"]["totalCents"] == 47630
        assert out_a["enriched"]["taxCents"] == 3630
        assert out_a["contentSha256"] == by_phase_shard[("push_to_s3", "a")]["contentSha256"]
        assert out_a["writtenByRoleAlias"] == "s3-writer"
        assert out_b["enriched"]["totalCents"] == 21650
        assert out_b["writtenByRoleAlias"] == "s3-writer"

        # 3b. S3 out-of-scope write role denial (binding pushProxyUrl to read-only s3-reader MUST fail closed 403)
        s3_bad_role = tmpdir / "s3_bad_role.json"
        s3_bad_role.write_text(
            json.dumps(
                {
                    "connectorMode": "connected",
                    "proxyUrl": f"{base_url}/v1/roles/s3-reader",
                    "pushProxyUrl": f"{base_url}/v1/roles/s3-reader",
                    "bucket": "app-orders",
                    "rawPrefix": "raw",
                    "processedPrefix": "processed",
                }
            ),
            encoding="utf-8",
        )
        s3_denied = run_json(
            [rf, "dev", "workflow.json", "--handlers", "handlers.json", "--shards", "c", "--input", str(s3_bad_role), "--json"],
            cwd=d_s3,
            expect_ok=False,
        )
        assert "HOST_PROXY_HTTP_403" in json.dumps(s3_denied), s3_denied
        assert not (proxy_dir / "s3" / "app-orders" / "processed" / "c.json").exists()
        print("  [PASS] examples/s3-pipeline connected proxy read->mutate->write (47630 & 21650) + s3-reader write 403 deny")

        # 3c. Scoped IAM connected allowed read
        iam_allow_input = tmpdir / "iam_allow.json"
        iam_allow_input.write_text(
            json.dumps(
                {
                    "connectorMode": "connected",
                    "proxyUrl": f"{base_url}/v1/roles/orders-reader",
                    "table": "app-orders",
                    "orderId": "order-123",
                }
            ),
            encoding="utf-8",
        )
        rep_iam_conn = get_report(
            run_json(
                [rf, "dev", "workflow.json", "--handlers", "handlers.json", "--input", str(iam_allow_input), "--json"],
                cwd=d_iam,
            )
        )
        assert rep_iam_conn["status"] == "completed"
        iam_payload = handler_completed_payloads(rep_iam_conn)[0]["payload"]
        assert iam_payload["localMock"] is False
        assert iam_payload["proxyVerified"] is True
        assert iam_payload["status"] == "ready-from-proxy"
        assert iam_payload["roleAlias"] == "orders-reader"

        # 3d. Scoped IAM out-of-scope table read MUST be denied 403 without leaking data
        iam_bad_table = tmpdir / "iam_bad_table.json"
        iam_bad_table.write_text(
            json.dumps(
                {
                    "connectorMode": "connected",
                    "proxyUrl": f"{base_url}/v1/roles/orders-reader",
                    "table": "secret-orders",
                    "orderId": "order-999",
                }
            ),
            encoding="utf-8",
        )
        iam_table_denied = run_json(
            [rf, "dev", "workflow.json", "--handlers", "handlers.json", "--input", str(iam_bad_table), "--json"],
            cwd=d_iam,
            expect_ok=False,
        )
        raw_table_denied = json.dumps(iam_table_denied)
        assert "HOST_PROXY_HTTP_403" in raw_table_denied and "ACCESS_DENIED" in raw_table_denied, raw_table_denied
        assert "TOP-SECRET" not in raw_table_denied

        # 3e. Scoped IAM out-of-scope write (put_item) MUST be denied 403 and leave item untouched
        iam_write_input = tmpdir / "iam_write_denied.json"
        iam_write_input.write_text(
            json.dumps(
                {
                    "connectorMode": "connected",
                    "proxyUrl": f"{base_url}/v1/roles/orders-reader",
                    "table": "app-orders",
                    "orderId": "order-123",
                    "operation": "put_item",
                    "item": {"status": "tampered"},
                }
            ),
            encoding="utf-8",
        )
        iam_write_denied = run_json(
            [rf, "dev", "workflow.json", "--handlers", "handlers.json", "--input", str(iam_write_input), "--json"],
            cwd=d_iam,
            expect_ok=False,
        )
        assert "HOST_PROXY_HTTP_403" in json.dumps(iam_write_denied), iam_write_denied
        unchanged = json.loads((proxy_dir / "dynamodb" / "app-orders" / "order-123.json").read_text(encoding="utf-8"))
        assert unchanged["status"] == "ready-from-proxy"

        # 3f. Verify proxy audit trail proves intended roles and denials
        audit = store.audit_log
        assert any(e["roleAlias"] == "s3-reader" and e["action"] == "s3:GetObject" and e["allowed"] is True for e in audit)
        assert any(e["roleAlias"] == "s3-writer" and e["action"] == "s3:PutObject" and e["allowed"] is True for e in audit)
        assert any(e["roleAlias"] == "s3-reader" and e["action"] == "s3:PutObject" and e["allowed"] is False for e in audit)
        assert any(e["roleAlias"] == "orders-reader" and e["action"] == "dynamodb:GetItem" and e["allowed"] is True for e in audit)
        assert any(e["roleAlias"] == "orders-reader" and e["resource"] == "dynamodb://secret-orders" and e["allowed"] is False for e in audit)
        assert any(e["roleAlias"] == "orders-reader" and e["action"] == "dynamodb:PutItem" and e["allowed"] is False for e in audit)
        print("  [PASS] examples/scoped-iam connected proxy allow (order-123) + out-of-scope table/write 403 deny + audit verified")
    finally:
        server.shutdown()
        server.server_close()


def test_async_examples(rf: str, tmpdir: Path) -> None:
    # 1. local-async-tools
    d_lat = REPO_ROOT / "examples" / "local-async-tools"
    rep_lat = get_report(run_json([rf, "dev", "--json", "--timeout-seconds", "30"], cwd=d_lat))
    assert rep_lat["status"] == "completed"
    suspended = {ev.get("phase") for ev in rep_lat.get("events", []) if ev.get("event") == "async_tool_suspended"}
    assert {"build", "review_a", "review_b"}.issubset(suspended)
    finish_ev = [ev for ev in handler_completed_payloads(rep_lat) if ev["phase"] == "finish"]
    assert len(finish_ev) == 1 and finish_ev[0]["payload"]["runtime"] == "wasm-rust"
    shutil.rmtree(d_lat / ".outputs", ignore_errors=True)
    print("  [PASS] examples/local-async-tools (async_tool callbacks + classic_rust.wasm finish)")

    # 2. multi-model-review
    d_mmr = REPO_ROOT / "examples" / "multi-model-review"
    state_dir = tmpdir / "mmr-state"
    rep_mmr = get_report(
        run_json(
            [rf, "dev", "--input", "input.json", "--json", "--timeout-seconds", "30"],
            cwd=d_mmr,
            env={"MULTI_MODEL_STATE_DIR": str(state_dir)},
        )
    )
    assert rep_mmr["status"] == "completed"
    assert rep_mmr["invocations"] == 16
    human_ev = [ev for ev in handler_completed_payloads(rep_mmr) if ev["phase"] == "human_gate"]
    assert len(human_ev) == 1 and human_ev[0]["payload"]["approvedAtRound"] == 2
    shutil.rmtree(d_mmr / ".outputs", ignore_errors=True)
    print("  [PASS] examples/multi-model-review (3-round dual-reviewer async + classic_rust.wasm)")

    # 3. async-research-agent + governed-tools validations
    d_res = REPO_ROOT / "examples" / "async-research-agent"
    subprocess.run([rf, "validate", "workflow.yaml", "--handlers", "handlers.json"], cwd=str(d_res), check=True, capture_output=True)
    subprocess.run([rf, "validate", "workflow.json", "--handlers", "handlers.json"], cwd=str(d_res), check=True, capture_output=True)
    for gt in sorted((REPO_ROOT / "examples" / "governed-tools").glob("*.yaml")):
        subprocess.run([rf, "controls", "validate", str(gt), "--json"], cwd=str(gt.parent), check=True, capture_output=True)
    print("  [PASS] examples/async-research-agent & examples/governed-tools validated")


def main() -> int:
    rf = find_rippflow()
    print(f"Running classic/edge/cloud/async WASM verification suite with {rf}...")
    with tempfile.TemporaryDirectory(prefix="rf-classic-wasm-") as tmp:
        tmpdir = Path(tmp)
        test_hello(rf)
        test_polyglot(rf)
        test_media(rf)
        test_resume(rf)
        test_failure(rf)
        test_fintech_reconciliation(rf)
        test_edge_native(rf, tmpdir)
        test_cloud_connectors(rf, tmpdir)
        test_async_examples(rf, tmpdir)
    print("OK: All converted classic, edge, cloud, and async WASM examples PASSED end-to-end.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
