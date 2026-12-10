# Cloud Deployment & Customer-Owned IAM Role Connection Compatibility

All six RF-EXAMPLES-01 reference applications execute 100% locally today (zero AWS account, zero paid LLM API keys, zero customer data) and are architected for future deployment into customer-owned AWS infrastructure once Cloud WASM (`wasm-runtime-v1`) integration completes.

## 1. Security Invariant: Zero AWS Credentials in WASM Guest Memory

- WASM guests target the frozen `rippflow:handler@1.0.0` WIT ABI with **0 environment variables**, **0 filesystem preopens**, and **deny-by-default host capabilities**.
- `rippflow-cli` and `rippflow-core` fail closed if a WASM handler attempts to attach an AWS IAM role directly or supply raw `X-Rippflow-Auth` headers.
- All storage adapters (`shared/artifact-adapters`) validate configuration fail-closed against embedded credentials (`AKIA*`, `ASIA*`, `aws_secret_access_key`, `aws_session_token`).

## 2. Customer-Owned IAM Role Connection Model

Instead of embedding IAM keys or assuming roles inside guest code, workflow and adapter configurations reference an opaque authorized Rippflow connection identifier resolved strictly by the trusted host/control-plane:

```json
{
  "storageAdapter": {
    "kind": "aws_iam_role_connection",
    "connectionId": "conn-meridian-artifacts-prod",
    "bucket": "meridian-scientific-artifacts-prod",
    "prefix": "workflows/million-file/",
    "region": "us-east-1"
  }
}
```

In local development, the identical workflow contract binds to:

```json
{
  "storageAdapter": {
    "kind": "local_fs",
    "rootDir": ".meridian-data/smoke"
  }
}
```

No cross-account IAM roles, S3 buckets, DynamoDB tables, or speculative Cloud WASM capability APIs are deployed or assumed in this local workstream.

## 3. Staged Execution Compatibility Matrix

| Execution Environment | Current Status | Notes |
|---|---|---|
| **1. Local WASM Execution (`rippflow dev`, `rippflow wasm test`)** | **CERTIFIED** | Embedded Wasmtime `48.0.11` LTS (`wasm-micro` strict envelope), zero containers, Rust + TypeScript polyglot guests verified. |
| **2. Native Device / Edge Execution (`rippflow edge run/recover --db`, `rippflow build edge`)** | **CERTIFIED** | SQLite WAL checkpoints, crash recovery, ownership-epoch commit fencing, 100% offline air-gapped guest execution (`httpOutbound.enabled: false`). |
| **3. Durable Cloud Execution** | **PENDING (`wasm-runtime-v1`)** | Blocked until Cloud Controller advertises `wasm-runtime-v1` via `/v1/installation` and enables Cloud WASM runner execution. Examples serve as acceptance workloads once enabled. |
| **4. Replayable Cloud Execution** | **PENDING (Branch Consolidation)** | Blocked until `release/1.11.0-replayable` consolidates with `release/wasm`. Core deterministic WASM replay (`is_replay: true` + `WasmDurableHttpReceiptStore`) is verified locally today. |
| **5. Shared Cloud Execution** | **PENDING (`publicCloudWasmEnabled`)** | Frozen policy (`rippflow wasm policy inspect --topology shared`) enforces `wasm_only` with `allowNativeFallback: false` and W14 autonomous resource governor. |
