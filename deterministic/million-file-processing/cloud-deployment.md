# Cloud Deployment Guide — Million-File Processing Pipeline (App 02)

> **Staged Execution Readiness Notice (RF-EXAMPLES-01):**
> - **Local WASM (`rippflow dev`)** and **Standalone Edge/Device SQLite (`rippflow edge run --db` / `edge recover --db`)** are certified and verified today against embedded Wasmtime `49.0.7` and frozen `rippflow:handler@1.0.0`.
> - **Cloud Managed WASM Execution (`wasm-runtime-v1`)** is **deferred pending Controller `wasm-runtime-v1` enablement** (see `docs/runtime-dependency-manifest.json`). Nothing in this guide deploys AWS infrastructure or embeds AWS credentials; it documents the exact target Cloud architecture and customer-owned IAM connection contract already enforced by `shared/artifact-adapters`.

---

## 1. Zero-Credential WASM Security Model (Customer-Owned IAM Role Connection)

A core security invariant of Rippflow's WASM-first architecture is that **WASM guest components NEVER receive AWS access keys, session tokens, IAM credentials, or ambient metadata access**.

Instead, cloud object-storage access flows through the same host-brokered HTTP capability interface (`rippflow:handler/host@1.0.0::http-invoke`) used locally with `rf-broker`:

```
┌─────────────────────────────────────────────────────────────────────────┐
│ Rippflow Cloud Runner (wasm-micro host, Wasmtime 49.0.7)                │
│                                                                         │
│  ┌───────────────────────────────────────┐                              │
│  │ dist/handler.wasm (228 KiB, pinned)   │  0 fs preopens, 0 env vars,  │
│  │  • discover-and-partition             │  0 AWS SDK, 0 credentials,   │
│  │  • process-partition                  │  32 MiB RAM, 50M fuel cap    │
│  │  • reconcile-manifest                 │                              │
│  └──────────────────┬────────────────────┘                              │
│                     │ rippflow:handler/host@1.0.0::http-invoke          │
│                     │ (HTTPS only, allowlisted broker host,             │
│                     │  host-signed X-Rippflow-Auth envelope)            │
│                     ▼                                                   │
│  ┌───────────────────────────────────────┐                              │
│  │ Trusted Host Capability Broker        │  Resolves opaque             │
│  │  StorageConnectionRef::               │  connection_id -> STS        │
│  │    AwsIamRoleConnection               │  AssumeRole (ExternalId +    │
│  │    { connection_id, bucket, prefix }  │  session tags)               │
│  └──────────────────┬────────────────────┘                              │
└─────────────────────┼───────────────────────────────────────────────────┘
                      ▼
       Customer-Owned AWS S3 Bucket (TLS 1.3 + SSE-KMS)
        ├── inputs/files/manifest.jsonl
        ├── inputs/files/data/...
        └── outputs/{runId}/
             ├── partitions/{partitionId}/{fileId}.msz
             ├── partition-summaries/{partitionId}.json
             ├── compact-summaries/{partitionId}.json
             └── completion-manifest.json
```

### Enforced Contract (`StorageConnectionRef`)

The storage adapter contract in `shared/artifact-adapters/src/lib.rs` explicitly defines:

```json
{
  "kind": "aws_iam_role_connection",
  "connection_id": "conn_meridian_s3_prod_01",
  "bucket": "meridian-scientific-assay-archive",
  "prefix": "pipelines/million-file/v1/",
  "region": "us-east-1"
}
```

`StorageConnectionRef::validate_no_embedded_credentials` rejects fail-closed if any configuration object contains `AKIA`, `ASIA`, `aws_secret_access_key`, `awsSecretAccessKey`, `aws_session_token`, or `awsSessionToken`.

---

## 2. Production `handlers.json` Hardening Differences (Local vs Cloud)

| Setting | Local / Edge Dev (`handlers.json`) | Cloud Production (`wasm-runtime-v1`) |
|---|---|---|
| `wasmSha256` | Exact 64-hex SHA-256 of `dist/handler.wasm` | Same exact digest pinned in signed deployment manifest |
| `httpOutbound.requireHttps` | `false` (loopback `rf-broker`) | **`true`** (enforced fail-closed in Cloud) |
| `httpOutbound.allowLoopbackForLocalDev` | `true` (`127.0.0.1`) | **`false`** (unconditionally rejected in Cloud) |
| `httpOutbound.allowedHosts` | `["127.0.0.1"]` | Exact HTTPS host of customer-authorized artifact broker (e.g. `["artifacts-broker.meridian.internal"]`) |
| `httpOutbound.allowedPorts` | `[]` (ephemeral loopback) | `[443]` |
| `httpOutbound.allowedMethods` | `["POST"]` | `["POST"]` |
| `httpOutbound.allowRippflowAuthSigning` | `false` | `true` (host attaches `X-Rippflow-Auth`; signing keys never exposed to guest) |
| `contextMutations.enabled` | `false` | `false` |

---

## 3. Customer-Owned Least-Privilege AWS IAM Role Policy

Grant the Rippflow tenant broker's cross-account role **only** object read on the input prefix and object write/list on the output prefix (never `*` across buckets or accounts):

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Sid": "ReadMeridianInputManifestAndFiles",
      "Effect": "Allow",
      "Action": ["s3:GetObject", "s3:HeadObject"],
      "Resource": "arn:aws:s3:::meridian-scientific-assay-archive/pipelines/million-file/v1/inputs/*"
    },
    {
      "Sid": "WriteIdempotentPartitionOutputsAndManifest",
      "Effect": "Allow",
      "Action": ["s3:PutObject", "s3:GetObject"],
      "Resource": "arn:aws:s3:::meridian-scientific-assay-archive/pipelines/million-file/v1/outputs/*"
    },
    {
      "Sid": "ListPartitionSummariesForReconciliation",
      "Effect": "Allow",
      "Action": ["s3:ListBucket"],
      "Resource": "arn:aws:s3:::meridian-scientific-assay-archive",
      "Condition": {
        "StringLike": {
          "s3:prefix": [
            "pipelines/million-file/v1/outputs/*"
          ]
        }
      }
    }
  ]
}
```

Pair with a trust policy requiring `sts:ExternalId` bound to the Rippflow installation and tenant ID, plus S3 conditional writes (`If-None-Match: *` / DynamoDB idempotency table keyed by `{runId}:{partitionId}`) to preserve the exact post-commit/pre-ack idempotency guarantee certified in Scenario 6.

---

## 4. Scaling Strategy to 1,000,000 Files (Enterprise Profile)

Processing 1,000,000 files (~700 MiB raw synthetic corpus, or hundreds of GiB in real enterprise archives) inside `wasm-micro`'s bounded envelope requires **hierarchical batching and bounded HTTP frames**:

1. **Per-invocation budget stays constant regardless of total file count:**
   - Every `process-partition` invocation reads a bounded slice (`maxResponseBytes <= 180 KiB`), transforms & compresses in-memory (peak RAM < 4 MiB inside the 32 MiB ceiling), writes outputs with a deterministic `idempotencyKey = "{runId}:{partitionId}"`, and emits a ~280-byte compact summary.
   - Total outbound HTTP calls per invocation = **3** (strictly <= `wasm-micro`'s 4-call cap).
2. **Hierarchical fan-in for > 700 partitions:**
   - Up to ~700 partitions (~7,000–35,000 files depending on batch size), a single `reconcile-manifest` invocation reads all `compact-summaries/*.json` in 1 HTTP call (< 256 KiB).
   - For **1,000,000 files** (e.g., 20,000 partitions of 50 files each), insert a two-tier fan-in:
     - **Tier 1 (`reconcile-group`, `per_shard`, 100 groups × 200 partitions):** each group reconciles 200 compact summaries (~56 KiB response), validates zero intra-group duplicates, and publishes `group-summaries/g{00..99}.json` (~200 bytes each).
     - **Tier 2 (`reconcile-manifest`, `fan_in_all`):** reads all 100 group summaries (~20 KiB), verifies `completed + failed + excluded == 1,000,000`, and atomically publishes `completion-manifest.json`.
3. **Failure Isolation & Cost Control:**
   - Because each partition is an independent, idempotent unit of work, a transient S3 throttle or worker preemption affects only 1 partition (re-run at ~1–3 ms warm WASM startup) with zero re-execution of the other 19,999 partitions.
   - Compared to AWS Step Functions Distributed Map, Rippflow's `wasm-micro` Runtime Group eliminates per-container Lambda cold starts (~37.6 ms cold compile, ~1.4 ms warm instantiation) and guarantees exact behavioral parity between local laptop verification, edge SQLite devices, and cloud deployments using the exact same `dist/handler.wasm` SHA-256 artifact.
