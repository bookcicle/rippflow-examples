"""Unit and HTTP policy-boundary tests for `examples/wasm-guests/aws_capability_proxy.py`."""

from __future__ import annotations

import io
import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch
from urllib.error import HTTPError
from urllib.request import Request, urlopen

sys.path.insert(0, str(Path(__file__).resolve().parent))
import aws_capability_proxy as proxy  # noqa: E402


def _http_json(method: str, url: str, body: dict | None = None) -> tuple[int, dict]:
    data = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {"Content-Type": "application/json"} if data is not None else {}
    req = Request(url, data=data, headers=headers, method=method)
    try:
        with urlopen(req, timeout=5) as resp:
            return resp.status, json.loads(resp.read().decode("utf-8"))
    except HTTPError as err:
        try:
            return err.code, json.loads(err.read().decode("utf-8"))
        finally:
            err.close()


class TestAwsCapabilityProxy(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory(prefix="rf-cap-proxy-test-")
        self.cfg = proxy.ProxyConfig(backend="local", data_dir=Path(self.tmp.name))
        self.server, self.store = proxy.create_server(self.cfg, host="127.0.0.1", port=0)
        self.store.seed_demo_data()
        self.store.seed_dynamodb_item("secret-orders", "order-999", {"orderId": "order-999", "status": "TOP-SECRET"})
        self.port = self.server.server_address[1]
        self.base = f"http://127.0.0.1:{self.port}"
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def tearDown(self) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.tmp.cleanup()

    def test_healthz_reports_local_simulation_with_aws_sts_disabled(self) -> None:
        code, body = _http_json("GET", f"{self.base}/healthz")
        self.assertEqual(code, 200)
        self.assertEqual(
            body,
            {
                "ok": True,
                "backend": "local",
                "simulationOnly": True,
                "awsStsEnabled": False,
            },
        )

    def test_scoped_iam_allows_intended_read_and_denies_out_of_scope_table_and_writes(self) -> None:
        code, body = _http_json(
            "GET",
            f"{self.base}/v1/roles/orders-reader/dynamodb/get-item?table=app-orders&orderId=order-123",
        )
        self.assertEqual(code, 200)
        self.assertEqual(body["status"], "ready")
        self.assertEqual(body["roleAlias"], "orders-reader")
        self.assertEqual(body["backend"], "local")
        self.assertTrue(body["simulationOnly"])
        self.assertFalse(body["awsStsEnabled"])

        # Out-of-scope table MUST be denied 403 without leaking item data
        code, body = _http_json(
            "GET",
            f"{self.base}/v1/roles/orders-reader/dynamodb/get-item?table=secret-orders&orderId=order-999",
        )
        self.assertEqual(code, 403)
        self.assertEqual(body["code"], "ACCESS_DENIED")
        self.assertNotIn("TOP-SECRET", json.dumps(body))

        # Write via read-only role MUST be denied 403
        code, body = _http_json(
            "POST",
            f"{self.base}/v1/roles/orders-reader/dynamodb/put-item",
            {"table": "app-orders", "orderId": "order-123", "item": {"status": "tampered"}},
        )
        self.assertEqual(code, 403)
        self.assertEqual(body["code"], "ACCESS_DENIED")

        # Cross-service S3 read via DynamoDB role MUST be denied 403
        code, body = _http_json("GET", f"{self.base}/v1/roles/orders-reader/s3/get?bucket=app-orders&key=raw/a.json")
        self.assertEqual(code, 403)
        self.assertEqual(body["code"], "ACCESS_DENIED")

    def test_s3_reader_and_writer_enforce_prefix_and_action_boundaries(self) -> None:
        code, body = _http_json("GET", f"{self.base}/v1/roles/s3-reader/s3/get?bucket=app-orders&key=raw/a.json")
        self.assertEqual(code, 200)
        self.assertEqual(body["record"]["orderId"], "a")
        self.assertTrue(body["simulationOnly"])
        self.assertFalse(body["awsStsEnabled"])

        # s3-reader CANNOT write to processed/
        code, body = _http_json(
            "POST",
            f"{self.base}/v1/roles/s3-reader/s3/put",
            {"bucket": "app-orders", "key": "processed/a.json", "enriched": {"totalCents": 100}, "contentSha256": "abc"},
        )
        self.assertEqual(code, 403)
        self.assertEqual(body["code"], "ACCESS_DENIED")

        # s3-writer CANNOT read raw/
        code, body = _http_json("GET", f"{self.base}/v1/roles/s3-writer/s3/get?bucket=app-orders&key=raw/a.json")
        self.assertEqual(code, 403)
        self.assertEqual(body["code"], "ACCESS_DENIED")

        # s3-writer CANNOT overwrite raw/
        code, body = _http_json(
            "POST",
            f"{self.base}/v1/roles/s3-writer/s3/put",
            {"bucket": "app-orders", "key": "raw/a.json", "enriched": {"totalCents": 100}, "contentSha256": "abc"},
        )
        self.assertEqual(code, 403)
        self.assertEqual(body["code"], "ACCESS_DENIED")

        # s3-writer CAN write processed/a.json and persists file on disk
        code, body = _http_json(
            "POST",
            f"{self.base}/v1/roles/s3-writer/s3/put",
            {"bucket": "app-orders", "key": "processed/a.json", "enriched": {"totalCents": 47630}, "contentSha256": "deadbeef"},
        )
        self.assertEqual(code, 200)
        self.assertTrue(body["written"])
        self.assertTrue(body["simulationOnly"])
        self.assertFalse(body["awsStsEnabled"])
        written_file = Path(self.tmp.name) / "s3" / "app-orders" / "processed" / "a.json"
        self.assertTrue(written_file.is_file())
        persisted = json.loads(written_file.read_text(encoding="utf-8"))
        self.assertEqual(persisted["enriched"]["totalCents"], 47630)
        self.assertEqual(persisted["writtenByRoleAlias"], "s3-writer")

    def test_embedded_credentials_rejected_and_reference_session_policy_guardrails(self) -> None:
        fake_key = "AKIA" + "1234567890ABCDEF"
        code, body = _http_json(
            "POST",
            f"{self.base}/v1/roles/s3-writer/s3/put",
            {"bucket": "app-orders", "key": "processed/x.json", "enriched": {"leaked": fake_key}, "contentSha256": "x"},
        )
        self.assertEqual(code, 400)
        self.assertEqual(body["code"], "EMBEDDED_CREDENTIALS_FORBIDDEN")

        pol = proxy.build_rippflow_session_policy(
            role_alias="orders-reader",
            allowed_table="app-orders",
            allowed_bucket="app-orders",
            raw_prefix="raw",
            processed_prefix="processed",
        )
        actions = [a for st in pol["Statement"] if st["Effect"] == "Allow" for a in st["Action"]]
        denies = [a for st in pol["Statement"] if st["Effect"] == "Deny" for a in st["Action"]]
        self.assertEqual(actions, ["dynamodb:GetItem"])
        self.assertIn("iam:*", denies)
        self.assertIn("sts:AssumeRole", denies)

    def test_aws_backend_fails_closed_deferred_with_zero_sts_calls(self) -> None:
        boto3_calls: list[tuple[str, dict]] = []

        class _ForbiddenBoto3:
            @staticmethod
            def client(service: str, **kwargs):
                boto3_calls.append((service, kwargs))
                raise AssertionError(f"boto3.client({service!r}) must NEVER be called while --backend aws is deferred")

        with patch.dict(sys.modules, {"boto3": _ForbiddenBoto3}):
            with self.assertRaises(proxy.CapabilityPolicyError) as ctx:
                proxy.AwsCapabilityStore(proxy.ProxyConfig(backend="aws"))
            self.assertEqual(ctx.exception.status, 501)
            self.assertEqual(ctx.exception.code, "AWS_BACKEND_DEFERRED_CALLER_AUTH_REQUIRED")
            self.assertIn("X-Rippflow-Auth", ctx.exception.message)

            with self.assertRaises(proxy.CapabilityPolicyError) as srv_ctx:
                proxy.create_server(proxy.ProxyConfig(backend="aws"), host="127.0.0.1", port=0)
            self.assertEqual(srv_ctx.exception.code, "AWS_BACKEND_DEFERRED_CALLER_AUTH_REQUIRED")

            stderr_buf = io.StringIO()
            with patch.object(sys, "stderr", stderr_buf):
                with self.assertRaises(SystemExit) as cli_ctx:
                    proxy.main(["--backend", "aws"])
            self.assertEqual(cli_ctx.exception.code, 2)
            self.assertIn("AWS_BACKEND_DEFERRED_CALLER_AUTH_REQUIRED", stderr_buf.getvalue())

            with self.assertRaises(proxy.CapabilityPolicyError) as bad_ctx:
                proxy.AwsCapabilityStore(proxy.ProxyConfig(backend="unknown"))
            self.assertEqual(bad_ctx.exception.status, 400)
            self.assertEqual(bad_ctx.exception.code, "UNSUPPORTED_PROXY_BACKEND")

        self.assertEqual(boto3_calls, [])


if __name__ == "__main__":
    unittest.main()
