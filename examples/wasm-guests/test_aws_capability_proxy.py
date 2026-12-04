"""Unit and HTTP policy-boundary tests for `examples/wasm-guests/aws_capability_proxy.py`."""

from __future__ import annotations

import json
from pathlib import Path
import sys
import tempfile
import threading
import unittest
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

    def test_scoped_iam_allows_intended_read_and_denies_out_of_scope_table_and_writes(self) -> None:
        code, body = _http_json(
            "GET",
            f"{self.base}/v1/roles/orders-reader/dynamodb/get-item?table=app-orders&orderId=order-123",
        )
        self.assertEqual(code, 200)
        self.assertEqual(body["status"], "ready")
        self.assertEqual(body["roleAlias"], "orders-reader")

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
        written_file = Path(self.tmp.name) / "s3" / "app-orders" / "processed" / "a.json"
        self.assertTrue(written_file.is_file())
        persisted = json.loads(written_file.read_text(encoding="utf-8"))
        self.assertEqual(persisted["enriched"]["totalCents"], 47630)
        self.assertEqual(persisted["writtenByRoleAlias"], "s3-writer")

    def test_embedded_credentials_rejected_and_sts_session_policy_guardrails(self) -> None:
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

    def test_aws_backend_assumes_scoped_role_and_dispatches_s3_and_dynamodb(self) -> None:
        import io
        from unittest.mock import patch

        sts_calls: list[dict] = []
        s3_puts: list[dict] = []

        class _FakeClient:
            def __init__(self, service: str, kwargs: dict) -> None:
                self.service = service
                self.kwargs = kwargs

            def assume_role(self, **kwargs):
                sts_calls.append(kwargs)
                return {
                    "Credentials": {
                        "AccessKeyId": "TEMP_ACCESS_KEY",
                        "SecretAccessKey": "TEMP_SECRET_KEY",
                        "SessionToken": "TEMP_SESSION_TOKEN",
                    }
                }

            def get_item(self, **kwargs):
                assert self.kwargs.get("aws_session_token") == "TEMP_SESSION_TOKEN"
                assert kwargs["TableName"] == "app-orders"
                return {"Item": {"orderId": {"S": "order-123"}, "status": {"S": "ready-aws"}}}

            def get_object(self, **kwargs):
                assert self.kwargs.get("aws_session_token") == "TEMP_SESSION_TOKEN"
                return {"Body": io.BytesIO(b'{"orderId":"a","items":[{"sku":"X","qty":2,"unitPriceCents":1000}]}')}

            def put_object(self, **kwargs):
                assert self.kwargs.get("aws_session_token") == "TEMP_SESSION_TOKEN"
                s3_puts.append(kwargs)
                return {"ETag": '"etag-aws-001"'}

        class _FakeBoto3:
            @staticmethod
            def client(service: str, **kwargs):
                return _FakeClient(service, kwargs)

        aws_cfg = proxy.ProxyConfig(
            backend="aws",
            aws_endpoint_url="http://127.0.0.1:4566",
            installation_id="inst-test-01",
        )
        aws_store = proxy.AwsCapabilityStore(aws_cfg)
        with patch.dict(sys.modules, {"boto3": _FakeBoto3}):
            ddb_out = aws_store.dynamodb_get_item("orders-reader", "app-orders", "order-123")
            self.assertEqual(ddb_out["status"], "ready-aws")
            self.assertEqual(ddb_out["backend"], "aws")

            s3_in = aws_store.s3_get_object("s3-reader", "app-orders", "raw/a.json")
            self.assertEqual(s3_in["record"]["orderId"], "a")

            s3_out = aws_store.s3_put_object("s3-writer", "app-orders", "processed/a.json", {"totalCents": 2165}, "sha1")
            self.assertTrue(s3_out["written"])
            self.assertEqual(s3_out["etag"], "etag-aws-001")

        self.assertEqual(len(sts_calls), 3)
        self.assertEqual(sts_calls[0]["RoleArn"], "arn:aws:iam::111122223333:role/orders-reader")
        self.assertEqual(sts_calls[1]["RoleArn"], "arn:aws:iam::111122223333:role/s3-reader")
        self.assertEqual(sts_calls[2]["RoleArn"], "arn:aws:iam::111122223333:role/s3-writer")
        self.assertEqual(sts_calls[0]["Tags"], [{"Key": "rippflow:installation", "Value": "inst-test-01"}])
        self.assertEqual(len(s3_puts), 1)
        self.assertEqual(s3_puts[0]["Key"], "processed/a.json")


if __name__ == "__main__":
    unittest.main()
