# Cloud Deployment Architecture — Enterprise Data ETL (App 04)

This document defines how Reference Application 04 (`deterministic/enterprise-etl`) transitions cleanly from local loopback execution (`rf-broker` + local SQLite destination) to production Rippflow Cloud / BYOC deployment with **zero guest code changes** and **zero AWS credentials inside WASM guest memory**.

---

## 1. Security Boundary & Zero-Credential Guest Invariant

The compiled WASM guest (`dist/handler.wasm`, ABI `rippflow:handler@1.0.0`, profile `wasm-micro`) runs identically in local dev, edge/SQLite, and Cloud Lambda/container runners:

- **Zero filesystem preopens** and **zero environment variables** inside the WASI 0.2 sandbox.
- **Zero embedded AWS keys or session tokens** (`AKIA*`, `ASIA*`, `aws_secret_access_key`, `aws_session_token` are actively rejected by `StorageConnectionRef::validate_no_embedded_credentials`).
- **All storage and warehouse I/O is host-brokered** through `rippflow:handler/host@1.0.0::http-invoke` with `sign-rippflow-auth: true` in Cloud mode so the trusted host attaches an authenticated `X-Rippflow-Auth` cryptographic envelope without ever exposing signing keys to guest code.

---

## 2. Customer-Owned IAM Role Connection Model

Instead of embedding credentials or granting guests direct S3/RDS sockets, Cloud deployment binds an opaque customer-owned IAM role connection (`StorageConnectionRef::AwsIamRoleConnection`) resolved exclusively by the trusted Rippflow host capability broker:

```json
{
  "storageConnection": {
    "kind": "aws_iam_role_connection",
    "connection_id": "conn_meridian_etl_prod_s3_01",
    "bucket": "meridian-scientific-etl-prod",
    "prefix": "snapshots/orders/",
    "region": "us-east-1"
  }
}
```

### Cloud Capability Grant (`handlers.json` production override)

In production Cloud deployment, replace the local dev loopback grant with strict HTTPS host allowlisting:

```json
{
  "wasmCapabilities": {
    "httpOutbound": {
      "enabled": true,
      "allowedHosts": ["etl-broker.internal.meridian.example"],
      "allowedPorts": [443],
      "requireHttps": true,
      "allowLoopbackForLocalDev": false
    },
    "contextMutations": { "enabled": false },
    "allowAsyncContinuation": false,
    "determinism": {
      "deterministicClocksAndRng": true,
      "allowNondeterministicEntropy": false,
      "suppressDuplicateLogsOnReplay": true,
      "classifyMetadataReadsAsNondeterministic": false
    }
  }
}
```

---

## 3. Least-Privilege IAM Policy (Host Broker Role Only)

The customer IAM role assumed exclusively by the trusted host broker requires only scoped object-prefix and destination commit permissions:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Sid": "ReadImmutableSourceSnapshots",
      "Effect": "Allow",
      "Action": ["s3:GetObject", "s3:ListBucket"],
      "Resource": [
        "arn:aws:s3:::meridian-scientific-etl-prod",
        "arn:aws:s3:::meridian-scientific-etl-prod/snapshots/*"
      ]
    },
    {
      "Sid": "WritePartitionStagingAndReconciledReports",
      "Effect": "Allow",
      "Action": ["s3:PutObject", "s3:GetObject", "s3:ListBucket"],
      "Resource": [
        "arn:aws:s3:::meridian-scientific-etl-prod",
        "arn:aws:s3:::meridian-scientific-etl-prod/etl-partitions/*",
        "arn:aws:s3:::meridian-scientific-etl-prod/etl-reconciled/*"
      ]
    }
  ]
}
```

---

## 4. Scaling Beyond `wasm-micro`'s 64 KiB / 256 KiB HTTP Payload Caps

Strict `wasm-micro` enforces `maxExternalHttpRequestBytes = 65,536` (64 KiB) and `maxExternalHttpResponseBytes = 262,144` (256 KiB) per HTTP call, with at most 4 outbound HTTP calls per invocation.

| Dataset Scale | Raw Order Rows | Recommended Ingestion & Commit Pattern |
|---|---|---|
| **Smoke** (local cert) | ~360–420 rows | Inline bounded `/v1/artifacts/read-text` (~74 KiB) + compacted fenced `/v1/etl/commit` (~60 KiB, Tier 2) |
| **Small / Standard** | 3.5k – 35k rows | Byte-range / line-slice `/v1/artifacts/batch-read` per shard (`<= 200 KiB` response slices) + staged S3 partition manifests |
| **Large / Enterprise** | 350k – 3.5M+ rows | **Artifact-pointer commit (pass-by-reference):** `reconcile-and-commit` verifies partition checksums and exact row accounting in WASM, then sends a `< 4 KiB` fenced commit request (`snapshotId`, `commitToken`, `watermark`, `partitionManifestUris[]`, `expectedOutputSha256`) instructing the trusted host warehouse adapter to execute a single atomic `COPY` / `MERGE` + watermark advance transaction in Postgres/Aurora/Snowflake/Redshift. |

---

## 5. Durability, Commit Fencing & Watermark Semantics in Cloud

- **Durable workflow checkpoints:** Rippflow Cloud persists shard outcomes in DynamoDB + Valkey coordination barriers; Edge/Device uses local SQLite WAL (`SqliteCheckpointStore`).
- **Pre-commit failure:** If `reconcile-and-commit` fails or restarts before the destination transaction commits, `etl_commits` is never updated and the watermark does not advance. Recovery restores all upstream partition checkpoints without re-running extraction or transformation.
- **Post-commit / pre-ack failure:** Because destination commits are fenced by `(snapshot_id, commit_token)` inside a single ACID transaction, any retry or process recovery after an acknowledgement drop hits the idempotent commit fence (`idempotentReplay: true`) with zero duplicate destination rows and zero duplicate watermark advances.
