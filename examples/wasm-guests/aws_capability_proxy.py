#!/usr/bin/env python3
"""Host-mediated least-privilege AWS Capability Proxy for WASM examples (`scoped-iam` & `s3-pipeline`).

Security Architecture:
- Runs strictly on the host outside `wasm-micro` so WASM guests NEVER hold AWS IAM credentials,
  `boto3`, environment variables, or filesystem access.
- Exposes role-scoped loopback endpoints (`/v1/roles/<role-alias>/...`) enforcing per-role
  least-privilege authorization boundaries:
    * `orders-reader`: ALLOW ONLY `dynamodb:GetItem` on `--allowed-table` (default `app-orders`).
      DENY (`403 ACCESS_DENIED`) any write (`dynamodb:PutItem`), other table, or S3 operation.
    * `s3-reader`: ALLOW ONLY `s3:GetObject` on `--allowed-bucket` under `<raw-prefix>/`.
      DENY (`403 ACCESS_DENIED`) writes, other prefixes/buckets, or DynamoDB.
    * `s3-writer`: ALLOW ONLY `s3:PutObject` on `--allowed-bucket` under `<processed-prefix>/`.
      DENY (`403 ACCESS_DENIED`) reads, writes to `<raw-prefix>/`, other buckets, or DynamoDB.
- Supports two host backends:
    * `--backend local` (default, Python stdlib only): durable local filesystem S3 object store
      and DynamoDB item store under `--data-dir`, ideal for offline local dev and CI certification.
    * `--backend aws`: assumes each role alias via `sts:AssumeRole` with Rippflow's least-privilege
      session guardrail policy (`boto3`) against real AWS or LocalStack (`AWS_ENDPOINT_URL`).
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import sys
import threading
import time
from typing import Any
from urllib.parse import parse_qs, urlparse


_FORBIDDEN_CRED_RE = re.compile(r"AKIA[0-9A-Z]{16}|ASIA[0-9A-Z]{16}|aws_secret_access_key|aws_session_token")


def build_rippflow_session_policy(
    *,
    role_alias: str,
    allowed_table: str,
    allowed_bucket: str,
    raw_prefix: str,
    processed_prefix: str,
) -> dict[str, Any]:
    """Builds the least-privilege STS inline session policy enforcing Rippflow's hard guardrails."""
    deny_reserved = {
        "Sid": "RippflowDenyPrivilegedAndReserved",
        "Effect": "Deny",
        "Action": ["iam:*", "sts:AssumeRole", "sts:GetFederationToken"],
        "Resource": "*",
    }
    if role_alias == "orders-reader":
        allow = {
            "Sid": "AllowScopedDynamoGetItem",
            "Effect": "Allow",
            "Action": ["dynamodb:GetItem"],
            "Resource": f"arn:aws:dynamodb:*:*:table/{allowed_table}",
        }
    elif role_alias == "s3-reader":
        allow = {
            "Sid": "AllowScopedS3RawRead",
            "Effect": "Allow",
            "Action": ["s3:GetObject"],
            "Resource": f"arn:aws:s3:::{allowed_bucket}/{raw_prefix}/*",
        }
    elif role_alias == "s3-writer":
        allow = {
            "Sid": "AllowScopedS3ProcessedWrite",
            "Effect": "Allow",
            "Action": ["s3:PutObject"],
            "Resource": f"arn:aws:s3:::{allowed_bucket}/{processed_prefix}/*",
        }
    else:
        raise ValueError(f"Unknown role alias '{role_alias}'")
    return {"Version": "2012-10-17", "Statement": [allow, deny_reserved]}


@dataclass
class ProxyConfig:
    backend: str = "local"  # "local" | "aws"
    data_dir: Path = Path("/tmp/rippflow-aws-capability-proxy")
    allowed_table: str = "app-orders"
    allowed_bucket: str = "app-orders"
    raw_prefix: str = "raw"
    processed_prefix: str = "processed"
    aws_endpoint_url: str | None = None
    aws_region: str = "us-east-1"
    installation_id: str = "local-dev"
    role_arns: dict[str, str] = field(
        default_factory=lambda: {
            "orders-reader": "arn:aws:iam::111122223333:role/orders-reader",
            "s3-reader": "arn:aws:iam::111122223333:role/s3-reader",
            "s3-writer": "arn:aws:iam::111122223333:role/s3-writer",
        }
    )


class CapabilityPolicyError(Exception):
    def __init__(self, status: int, code: str, message: str) -> None:
        super().__init__(message)
        self.status = status
        self.code = code
        self.message = message


class AwsCapabilityStore:
    """Enforces per-role IAM capability boundaries and executes local or AWS/LocalStack I/O."""

    def __init__(self, cfg: ProxyConfig) -> None:
        self.cfg = cfg
        self._lock = threading.Lock()
        self.audit_log: list[dict[str, Any]] = []
        if cfg.backend == "local":
            (cfg.data_dir / "s3").mkdir(parents=True, exist_ok=True)
            (cfg.data_dir / "dynamodb").mkdir(parents=True, exist_ok=True)

    def _safe_rel(self, *parts: str) -> Path:
        for part in parts:
            if not part or ".." in part.split("/") or part.startswith("/") or "\\" in part:
                raise CapabilityPolicyError(400, "INVALID_RESOURCE_PATH", f"invalid resource segment '{part}'")
        return Path(*parts)

    def _record_audit(
        self,
        *,
        role_alias: str,
        action: str,
        resource: str,
        allowed: bool,
        status: int,
        reason: str = "",
    ) -> None:
        with self._lock:
            self.audit_log.append(
                {
                    "timestampMs": int(time.time() * 1000),
                    "roleAlias": role_alias,
                    "roleArn": self.cfg.role_arns.get(role_alias),
                    "action": action,
                    "resource": resource,
                    "allowed": allowed,
                    "httpStatus": status,
                    "backend": self.cfg.backend,
                    "reason": reason,
                }
            )

    def _authorize(self, role_alias: str, action: str, *, table: str = "", bucket: str = "", key: str = "") -> None:
        if role_alias not in self.cfg.role_arns:
            self._record_audit(
                role_alias=role_alias,
                action=action,
                resource=table or f"s3://{bucket}/{key}",
                allowed=False,
                status=403,
                reason="unknown role alias",
            )
            raise CapabilityPolicyError(
                403,
                "UNKNOWN_ROLE_ALIAS",
                f"role alias '{role_alias}' is not registered in the host capability catalog",
            )

        if role_alias == "orders-reader":
            resource = f"dynamodb://{table}"
            if action != "dynamodb:GetItem":
                msg = f"role 'orders-reader' permits only dynamodb:GetItem, denied action '{action}'"
                self._record_audit(role_alias=role_alias, action=action, resource=resource, allowed=False, status=403, reason=msg)
                raise CapabilityPolicyError(403, "ACCESS_DENIED", msg)
            if table != self.cfg.allowed_table:
                msg = f"role 'orders-reader' may only read table '{self.cfg.allowed_table}', denied table '{table}'"
                self._record_audit(role_alias=role_alias, action=action, resource=resource, allowed=False, status=403, reason=msg)
                raise CapabilityPolicyError(403, "ACCESS_DENIED", msg)
            return

        if role_alias == "s3-reader":
            resource = f"s3://{bucket}/{key}"
            expected_prefix = f"{self.cfg.raw_prefix.rstrip('/')}/"
            if action != "s3:GetObject":
                msg = f"role 's3-reader' permits only s3:GetObject, denied action '{action}'"
                self._record_audit(role_alias=role_alias, action=action, resource=resource, allowed=False, status=403, reason=msg)
                raise CapabilityPolicyError(403, "ACCESS_DENIED", msg)
            if bucket != self.cfg.allowed_bucket or not key.startswith(expected_prefix):
                msg = f"role 's3-reader' may only read s3://{self.cfg.allowed_bucket}/{expected_prefix}*, denied '{resource}'"
                self._record_audit(role_alias=role_alias, action=action, resource=resource, allowed=False, status=403, reason=msg)
                raise CapabilityPolicyError(403, "ACCESS_DENIED", msg)
            return

        if role_alias == "s3-writer":
            resource = f"s3://{bucket}/{key}"
            expected_prefix = f"{self.cfg.processed_prefix.rstrip('/')}/"
            if action != "s3:PutObject":
                msg = f"role 's3-writer' permits only s3:PutObject, denied action '{action}'"
                self._record_audit(role_alias=role_alias, action=action, resource=resource, allowed=False, status=403, reason=msg)
                raise CapabilityPolicyError(403, "ACCESS_DENIED", msg)
            if bucket != self.cfg.allowed_bucket or not key.startswith(expected_prefix):
                msg = f"role 's3-writer' may only write s3://{self.cfg.allowed_bucket}/{expected_prefix}*, denied '{resource}'"
                self._record_audit(role_alias=role_alias, action=action, resource=resource, allowed=False, status=403, reason=msg)
                raise CapabilityPolicyError(403, "ACCESS_DENIED", msg)
            return

        raise CapabilityPolicyError(403, "ACCESS_DENIED", f"role '{role_alias}' has no grant for '{action}'")

    def _assume_scoped_aws_client(self, service: str, role_alias: str) -> Any:
        try:
            import boto3  # type: ignore[import-not-found]
        except ImportError as exc:
            raise CapabilityPolicyError(
                500,
                "AWS_BACKEND_BOTO3_MISSING",
                "host --backend aws requires boto3 installed in the host Python environment (never inside WASM)",
            ) from exc

        endpoint = self.cfg.aws_endpoint_url or os.environ.get("AWS_ENDPOINT_URL")
        sts_kwargs: dict[str, Any] = {"region_name": self.cfg.aws_region}
        if endpoint:
            sts_kwargs["endpoint_url"] = endpoint
        sts = boto3.client("sts", **sts_kwargs)
        role_arn = self.cfg.role_arns[role_alias]
        policy = build_rippflow_session_policy(
            role_alias=role_alias,
            allowed_table=self.cfg.allowed_table,
            allowed_bucket=self.cfg.allowed_bucket,
            raw_prefix=self.cfg.raw_prefix,
            processed_prefix=self.cfg.processed_prefix,
        )
        assumed = sts.assume_role(
            RoleArn=role_arn,
            RoleSessionName=f"rippflow-{role_alias}-{int(time.time())}",
            Policy=json.dumps(policy),
            Tags=[{"Key": "rippflow:installation", "Value": self.cfg.installation_id}],
        )
        creds = assumed["Credentials"]
        client_kwargs: dict[str, Any] = {
            "region_name": self.cfg.aws_region,
            "aws_access_key_id": creds["AccessKeyId"],
            "aws_secret_access_key": creds["SecretAccessKey"],
            "aws_session_token": creds["SessionToken"],
        }
        if endpoint:
            client_kwargs["endpoint_url"] = endpoint
        return boto3.client(service, **client_kwargs)

    def seed_demo_data(self) -> None:
        if self.cfg.backend != "local":
            return
        self.seed_dynamodb_item(
            self.cfg.allowed_table,
            "order-123",
            {"orderId": "order-123", "status": "ready", "currency": "USD", "totalCents": 32475},
        )
        self.seed_s3_object(
            self.cfg.allowed_bucket,
            f"{self.cfg.raw_prefix}/a.json",
            {
                "orderId": "a",
                "customerTier": "enterprise",
                "items": [
                    {"sku": "MS-SENSOR-A1", "qty": 4, "unitPriceCents": 11000},
                ],
            },
        )
        self.seed_s3_object(
            self.cfg.allowed_bucket,
            f"{self.cfg.raw_prefix}/b.json",
            {
                "orderId": "b",
                "customerTier": "standard",
                "items": [
                    {"sku": "MS-MODULE-B2", "qty": 1, "unitPriceCents": 20000},
                ],
            },
        )

    def seed_dynamodb_item(self, table: str, order_id: str, item: dict[str, Any]) -> Path:
        rel = self._safe_rel(table, f"{order_id}.json")
        dest = self.cfg.data_dir / "dynamodb" / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(json.dumps(item, indent=2) + "\n", encoding="utf-8")
        return dest

    def seed_s3_object(self, bucket: str, key: str, body: dict[str, Any]) -> Path:
        rel = self._safe_rel(bucket, key)
        dest = self.cfg.data_dir / "s3" / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(json.dumps(body, indent=2) + "\n", encoding="utf-8")
        return dest

    def dynamodb_get_item(self, role_alias: str, table: str, order_id: str) -> dict[str, Any]:
        self._authorize(role_alias, "dynamodb:GetItem", table=table)
        resource = f"dynamodb://{table}/{order_id}"
        if self.cfg.backend == "aws":
            ddb = self._assume_scoped_aws_client("dynamodb", role_alias)
            resp = ddb.get_item(TableName=table, Key={"orderId": {"S": order_id}})
            raw_item = resp.get("Item")
            if not raw_item:
                self._record_audit(role_alias=role_alias, action="dynamodb:GetItem", resource=resource, allowed=True, status=404, reason="item not found")
                raise CapabilityPolicyError(404, "ITEM_NOT_FOUND", f"orderId '{order_id}' not found in '{table}'")
            item = {k: next(iter(v.values())) for k, v in raw_item.items()}
            self._record_audit(role_alias=role_alias, action="dynamodb:GetItem", resource=resource, allowed=True, status=200)
            return {
                "table": table,
                "orderId": order_id,
                "status": item.get("status", "ready"),
                "item": item,
                "roleAlias": role_alias,
                "backend": "aws",
            }

        rel = self._safe_rel(table, f"{order_id}.json")
        src = self.cfg.data_dir / "dynamodb" / rel
        if not src.is_file():
            self._record_audit(role_alias=role_alias, action="dynamodb:GetItem", resource=resource, allowed=True, status=404, reason="item not found")
            raise CapabilityPolicyError(404, "ITEM_NOT_FOUND", f"orderId '{order_id}' not found in table '{table}'")
        item = json.loads(src.read_text(encoding="utf-8"))
        self._record_audit(role_alias=role_alias, action="dynamodb:GetItem", resource=resource, allowed=True, status=200)
        return {
            "table": table,
            "orderId": order_id,
            "status": item.get("status"),
            "item": item,
            "roleAlias": role_alias,
            "backend": "local",
        }

    def dynamodb_put_item(self, role_alias: str, table: str, order_id: str, item: dict[str, Any]) -> dict[str, Any]:
        self._authorize(role_alias, "dynamodb:PutItem", table=table)
        # Never reached for `orders-reader`, which only allows `dynamodb:GetItem`.
        raise CapabilityPolicyError(403, "ACCESS_DENIED", f"role '{role_alias}' cannot write to DynamoDB")

    def s3_get_object(self, role_alias: str, bucket: str, key: str) -> dict[str, Any]:
        self._authorize(role_alias, "s3:GetObject", bucket=bucket, key=key)
        resource = f"s3://{bucket}/{key}"
        if self.cfg.backend == "aws":
            s3 = self._assume_scoped_aws_client("s3", role_alias)
            obj = s3.get_object(Bucket=bucket, Key=key)
            record = json.loads(obj["Body"].read().decode("utf-8"))
            self._record_audit(role_alias=role_alias, action="s3:GetObject", resource=resource, allowed=True, status=200)
            return {
                "bucket": bucket,
                "key": key,
                "record": record,
                "roleAlias": role_alias,
                "backend": "aws",
            }

        rel = self._safe_rel(bucket, key)
        src = self.cfg.data_dir / "s3" / rel
        if not src.is_file():
            self._record_audit(role_alias=role_alias, action="s3:GetObject", resource=resource, allowed=True, status=404, reason="key not found")
            raise CapabilityPolicyError(404, "S3_NO_SUCH_KEY", f"object '{resource}' not found")
        record = json.loads(src.read_text(encoding="utf-8"))
        self._record_audit(role_alias=role_alias, action="s3:GetObject", resource=resource, allowed=True, status=200)
        return {
            "bucket": bucket,
            "key": key,
            "record": record,
            "roleAlias": role_alias,
            "backend": "local",
        }

    def s3_put_object(
        self,
        role_alias: str,
        bucket: str,
        key: str,
        enriched: dict[str, Any],
        content_sha256: str,
    ) -> dict[str, Any]:
        self._authorize(role_alias, "s3:PutObject", bucket=bucket, key=key)
        resource = f"s3://{bucket}/{key}"
        body_doc = {
            "bucket": bucket,
            "key": key,
            "enriched": enriched,
            "contentSha256": content_sha256,
            "writtenByRoleAlias": role_alias,
        }
        raw_bytes = (json.dumps(body_doc, indent=2, sort_keys=True) + "\n").encode("utf-8")
        etag = hashlib.sha256(raw_bytes).hexdigest()[:32]

        if self.cfg.backend == "aws":
            s3 = self._assume_scoped_aws_client("s3", role_alias)
            resp = s3.put_object(
                Bucket=bucket,
                Key=key,
                Body=raw_bytes,
                ContentType="application/json",
            )
            aws_etag = str(resp.get("ETag", etag)).strip('"')
            self._record_audit(role_alias=role_alias, action="s3:PutObject", resource=resource, allowed=True, status=200)
            return {
                "bucket": bucket,
                "key": key,
                "written": True,
                "etag": aws_etag,
                "contentSha256": content_sha256,
                "roleAlias": role_alias,
                "backend": "aws",
            }

        rel = self._safe_rel(bucket, key)
        dest = self.cfg.data_dir / "s3" / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(raw_bytes)
        self._record_audit(role_alias=role_alias, action="s3:PutObject", resource=resource, allowed=True, status=200)
        return {
            "bucket": bucket,
            "key": key,
            "written": True,
            "etag": etag,
            "contentSha256": content_sha256,
            "roleAlias": role_alias,
            "backend": "local",
        }


def make_handler_cls(store: AwsCapabilityStore) -> type[BaseHTTPRequestHandler]:
    class _Handler(BaseHTTPRequestHandler):
        def _send_json(self, status: int, data: dict[str, Any]) -> None:
            raw = (json.dumps(data) + "\n").encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def _parse_role_route(self, path: str) -> tuple[str, str]:
            # Expect /v1/roles/<role_alias>/<subpath>
            parts = path.strip("/").split("/")
            if len(parts) < 4 or parts[0] != "v1" or parts[1] != "roles":
                raise CapabilityPolicyError(
                    404,
                    "UNKNOWN_ROUTE",
                    f"expected /v1/roles/<role-alias>/<operation>, got '{path}'",
                )
            return parts[2], "/".join(parts[3:])

        def do_GET(self) -> None:  # noqa: N802
            parsed = urlparse(self.path)
            if parsed.path == "/healthz":
                self._send_json(200, {"ok": True, "backend": store.cfg.backend})
                return
            if parsed.path == "/v1/audit":
                with store._lock:
                    self._send_json(200, {"entries": list(store.audit_log)})
                return

            qs = parse_qs(parsed.query)
            try:
                role_alias, sub = self._parse_role_route(parsed.path)
                if sub == "dynamodb/get-item":
                    table = (qs.get("table") or [""])[0]
                    order_id = (qs.get("orderId") or [""])[0]
                    res = store.dynamodb_get_item(role_alias, table, order_id)
                    self._send_json(200, res)
                    return
                if sub == "s3/get":
                    bucket = (qs.get("bucket") or [""])[0]
                    key = (qs.get("key") or [""])[0]
                    res = store.s3_get_object(role_alias, bucket, key)
                    self._send_json(200, res)
                    return
                raise CapabilityPolicyError(404, "UNKNOWN_OPERATION", f"unsupported GET operation '{sub}'")
            except CapabilityPolicyError as exc:
                self._send_json(exc.status, {"ok": False, "code": exc.code, "message": exc.message})
            except Exception as exc:
                self._send_json(500, {"ok": False, "code": "PROXY_INTERNAL_ERROR", "message": str(exc)})

        def do_POST(self) -> None:  # noqa: N802
            parsed = urlparse(self.path)
            length = int(self.headers.get("Content-Length", "0"))
            raw_body = self.rfile.read(min(length, 262_144)).decode("utf-8", errors="replace")
            if _FORBIDDEN_CRED_RE.search(raw_body):
                self._send_json(
                    400,
                    {
                        "ok": False,
                        "code": "EMBEDDED_CREDENTIALS_FORBIDDEN",
                        "message": "WASM guest payloads must never contain AWS credentials",
                    },
                )
                return
            try:
                body = json.loads(raw_body) if raw_body.strip() else {}
                role_alias, sub = self._parse_role_route(parsed.path)
                if sub == "s3/put":
                    res = store.s3_put_object(
                        role_alias=role_alias,
                        bucket=str(body.get("bucket") or ""),
                        key=str(body.get("key") or ""),
                        enriched=body.get("enriched") or {},
                        content_sha256=str(body.get("contentSha256") or ""),
                    )
                    self._send_json(200, res)
                    return
                if sub == "dynamodb/put-item":
                    res = store.dynamodb_put_item(
                        role_alias=role_alias,
                        table=str(body.get("table") or ""),
                        order_id=str(body.get("orderId") or ""),
                        item=body.get("item") or {},
                    )
                    self._send_json(200, res)
                    return
                raise CapabilityPolicyError(404, "UNKNOWN_OPERATION", f"unsupported POST operation '{sub}'")
            except CapabilityPolicyError as exc:
                self._send_json(exc.status, {"ok": False, "code": exc.code, "message": exc.message})
            except Exception as exc:
                self._send_json(500, {"ok": False, "code": "PROXY_INTERNAL_ERROR", "message": str(exc)})

        def log_message(self, format: str, *args: object) -> None:  # noqa: A002
            return

    return _Handler


def create_server(cfg: ProxyConfig, host: str = "127.0.0.1", port: int = 0) -> tuple[ThreadingHTTPServer, AwsCapabilityStore]:
    store = AwsCapabilityStore(cfg)
    server = ThreadingHTTPServer((host, port), make_handler_cls(store))
    return server, store


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Rippflow Host-Mediated Scoped AWS Capability Proxy")
    parser.add_argument("--bind", default="127.0.0.1:4570", help="Loopback bind address host:port (default: 127.0.0.1:4570)")
    parser.add_argument("--backend", choices=["local", "aws"], default="local", help="Host backend: local (filesystem + IAM policy) or aws (STS AssumeRole against AWS/LocalStack)")
    parser.add_argument("--data-dir", default="/tmp/rippflow-aws-capability-proxy", help="Local store directory for --backend local")
    parser.add_argument("--seed-demo", action="store_true", help="Seed sample app-orders DynamoDB item and S3 raw/{a,b}.json fixtures in local mode")
    parser.add_argument("--allowed-table", default="app-orders")
    parser.add_argument("--allowed-bucket", default="app-orders")
    parser.add_argument("--raw-prefix", default="raw")
    parser.add_argument("--processed-prefix", default="processed")
    parser.add_argument("--aws-endpoint-url", default=os.environ.get("AWS_ENDPOINT_URL"))
    parser.add_argument("--aws-region", default=os.environ.get("AWS_REGION", "us-east-1"))
    parser.add_argument("--installation-id", default=os.environ.get("RIPPFLOW_INSTALLATION_ID", "local-dev"))
    parser.add_argument("--orders-reader-role-arn", default="arn:aws:iam::111122223333:role/orders-reader")
    parser.add_argument("--s3-reader-role-arn", default="arn:aws:iam::111122223333:role/s3-reader")
    parser.add_argument("--s3-writer-role-arn", default="arn:aws:iam::111122223333:role/s3-writer")
    args = parser.parse_args(argv)

    host, port_str = args.bind.rsplit(":", 1)
    if host not in ("127.0.0.1", "localhost"):
        raise SystemExit("Refusing non-loopback bind address for local dev capability proxy; use 127.0.0.1:<port>")

    cfg = ProxyConfig(
        backend=args.backend,
        data_dir=Path(args.data_dir),
        allowed_table=args.allowed_table,
        allowed_bucket=args.allowed_bucket,
        raw_prefix=args.raw_prefix,
        processed_prefix=args.processed_prefix,
        aws_endpoint_url=args.aws_endpoint_url,
        aws_region=args.aws_region,
        installation_id=args.installation_id,
        role_arns={
            "orders-reader": args.orders_reader_role_arn,
            "s3-reader": args.s3_reader_role_arn,
            "s3-writer": args.s3_writer_role_arn,
        },
    )
    server, store = create_server(cfg, host=host, port=int(port_str))
    if args.seed_demo:
        store.seed_demo_data()
    actual_port = server.server_address[1]
    print(
        json.dumps(
            {
                "ready": True,
                "url": f"http://{host}:{actual_port}",
                "backend": cfg.backend,
                "dataDir": str(cfg.data_dir),
                "roles": {
                    "orders-reader": f"http://{host}:{actual_port}/v1/roles/orders-reader",
                    "s3-reader": f"http://{host}:{actual_port}/v1/roles/s3-reader",
                    "s3-writer": f"http://{host}:{actual_port}/v1/roles/s3-writer",
                },
            }
        ),
        flush=True,
    )
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
