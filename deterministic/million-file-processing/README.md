# Reference Application 02 — Million-File Processing Pipeline (WASM-First)

A deterministic, crash-resilient, idempotent batch file-processing pipeline for **Meridian Scientific** (synthetic enterprise corpus) compiled to a single **228 KiB WASI 0.2 Component Model (`wasm32-wasip2`)** artifact targeting the frozen `rippflow:handler@1.0.0` contract under strict `wasm-micro` sandboxing.

---

## 1. Business Problem & Deterministic Invariants

Enterprise scientific, financial, and regulatory archives routinely process hundreds of thousands to millions of heterogeneous files (`json`, `csv`, `xml`, `pdf`, `txt`, `log`, `bin`) where:
- Missing files and structurally corrupt payloads must be **explicitly accounted for** (never silently dropped).
- Policy-excluded artifacts (e.g. diagnostic logs tagged `diagnostic_log_excluded_policy`) must be separated cleanly from failures.
- Worker crashes, duplicate message deliveries, storage write failures, and post-commit / pre-ack drops must produce **zero duplicate outputs** and **zero lost files**.
- Terminal publication of `completion-manifest.json` must **fail closed** (`RECONCILIATION_MISMATCH` / `RECONCILIATION_DUPLICATE_FILES`) if any partition is missing, internally inconsistent, or contains duplicate file IDs.

**Accounting invariant enforced on every run:**
```
completedCount + failedCount + excludedCount == totalInputs == totalManifestEntries
duplicateFileIds == []
```

---

## 2. Architecture & DAG Topology

Both [`workflow.json`](workflow.json) and Studio-compatible [`workflow.yaml`](workflow.yaml) define a 3-stage deterministic DAG running on `defaultGroup: "wasm-micro"`:

```mermaid
flowchart LR
    A["discover-and-partition\n(scope: root, wasm-micro)\n1 HTTP call: probe manifest"] --> B["process-partition\n(scope: per_shard, wasm-micro)\n3 HTTP calls: batch-read -> batch-write -> compact-summary"]
    B --> C["reconcile-manifest\n(scope: fan_in_all, terminal: true)\n2-3 HTTP calls: list-json -> write completion-manifest.json"]
```

### Stage-by-Stage Execution Contract

| Stage | Scope | HTTP Calls (Cap: 4) | Behavior inside `wasm-micro` Sandbox |
|---|---|---|---|
| `discover-and-partition` | `root` | **1** | Calls `POST /v1/artifacts/batch-read` (`offset: 0, limit: 1`) to verify manifest integrity and `totalManifestEntries > 0`, computes `plannedPartitions`, emits structured log, and propagates config downstream. |
| `process-partition` | `per_shard` | **3** | Parses shard index (`p000` -> `offset = 0`, `p099` -> `offset = 990`). **Call 1:** `batch-read` (`maxResponseBytes: 180000`). Inside WASM: classifies excluded/missing/corrupt items, normalizes & compresses valid files via `wasm_guest_common::normalize_and_compress_deterministic` (`MSR1` lossless RLE frame + CRC-32 + SHA-256). **Call 2:** idempotent `batch-write` (`idempotencyKey: "{runId}:{partitionId}"`, compact JSON strictly `<= 62 KiB < 64 KiB` cap). **Call 3:** writes `compact-summaries/{partitionId}.json` (~280 B without `compressedBase64`). |
| `reconcile-manifest` | `fan_in_all` (`terminal: true`) | **2** (or **3** on >256 KiB fallback) | **Call 1:** `POST /v1/artifacts/list-json` on `partition-summaries`. If >256 KiB (`ErrorKind::ResourceExceeded`, e.g., 100 shards in Small profile), automatically falls back to `compact-summaries` (~32 KiB for 100 shards). Verifies zero duplicate `fileId`s, per-partition math, and `totalInputs == expectedTotal` (failing closed with `RECONCILIATION_MISMATCH`). **Call 2/3:** atomically publishes `completion-manifest.json` with canonical `reconciliationDigestSha256`. |

---

## 3. WASM-First Security & Resource Envelope

Every workflow phase executes inside an isolated fresh Wasmtime `49.0.7` store under pinned `handlers.json` capabilities:

- **Artifact:** `dist/handler.wasm` (`233,837 bytes`, SHA-256 `6dc1ace223636dbd89891de8c9983e46dd62f27a43fc4a0ede98edeffb972f63`)
- **WIT Contract:** Frozen `rippflow:handler@1.0.0` (`world rippflow-handler`, WIT SHA-256 `7b0463d433a06b6f4265c5d0fc21fe70f893b0a895299a2f4fce026b1c0349e8`)
- **Sandbox Isolation:** `0` filesystem preopens, `0` environment variables, `0` raw sockets, `0` AWS credentials in guest memory
- **Strict `wasm-micro` Caps:** `32 MiB` linear memory, `50M` fuel, `5,000 ms` wall-clock timeout, `64` host calls, `256 KiB` input/output, `4` max outbound HTTP calls, `64 KiB` max HTTP request body, `256 KiB` max HTTP response body, `3,000 ms` HTTP timeout
- **Least-Privilege Capabilities (`handlers.json`):** `httpOutbound.enabled: true`, `allowedHosts: ["127.0.0.1"]`, `allowedMethods: ["POST"]`, `contextMutations.enabled: false`, `allowAsyncContinuation: false`, `deterministicClocksAndRng: true`

---

## 4. Synthetic Dataset Profiles (`meridian-gen`)

All testing and certification uses seeded, deterministic **Meridian Scientific** datasets (zero PII, zero paid APIs):

| Profile | Files | Estimated Disk (`files` domain) | Default `batchSize` | Shards / Partitions | Local Verification Status |
|---|---:|---:|---:|---:|---|
| **Smoke** | 100 | 0.13 MiB | 10 | 10 (`p000..p009`) | **Measured & Certified** (`91 completed, 6 failed, 3 excluded`) |
| **Small** | 1,000 | 0.76 MiB | 10 | 100 (`p000..p099`) | **Measured & Certified** (`914 completed, 58 failed, 28 excluded`) |
| **Standard** | 10,000 | 7.04 MiB | 100 | 100 (`p000..p099`) | Supported locally with tuned `batchSize` / multi-batch |
| **Large** | 100,000 | 69.87 MiB | 50–100 | Hierarchical | Modeled Cloud target (see `cloud-deployment.md`) |
| **Enterprise** | 1,000,000 | 698.15 MiB | 50 | Hierarchical (20,000 partitions) | Modeled Cloud target (see `cloud-deployment.md`) |

---

## 5. Developer & Operator Journey (Exact Commands)

### 5.1 Build, Test, and Validate the WASM Component

```bash
# Run native Rust unit tests for pure deterministic partitioning, transform, and reconciliation
(cd guest && cargo test)

# Build optimized wasm32-wasip2 Component Model artifact
(cd guest && cargo build --target wasm32-wasip2 --release)
cp guest/target/wasm32-wasip2/release/million_file_processing_guest.wasm dist/handler.wasm

# Validate WASM ABI, imports/exports, SHA-256 pin, workflow DAGs, and handler manifest
rippflow wasm validate dist/handler.wasm \
  --sha256 "$(sha256sum dist/handler.wasm | awk '{print $1}')" --json
rippflow validate workflow.json --handlers handlers.json --json
rippflow validate workflow.yaml --handlers handlers.json --json
rippflow edge validate --workflow-def workflow.json --handlers handlers.json --json
rippflow doctor --handlers handlers.json
```

### 5.2 Run Locally (`rippflow dev`) and Durably (`rippflow edge run --db`)

```bash
# 1. Generate Smoke dataset (100 files) in /tmp
meridian-gen generate --profile smoke --domains files --seed 20261203 --out /tmp/rf-smoke-ds

# 2. Start the local host-capability broker on an ephemeral loopback port
rf-broker --bind 127.0.0.1:0 \
  --dataset-root /tmp/rf-smoke-ds \
  --output-root /tmp/rf-smoke-out \
  --etl-db /tmp/rf-smoke-etl.db \
  --addr-file /tmp/rf-smoke.addr &
BROKER_URL="$(cat /tmp/rf-smoke.addr)"

# 3. Execute durable SQLite WAL run across 10 shards (p000..p009)
rippflow edge run \
  --workflow-def workflow.json \
  --handlers handlers.json \
  --db /tmp/rf-smoke-edge.db \
  --shards p000,p001,p002,p003,p004,p005,p006,p007,p008,p009 \
  --input "{\"brokerUrl\":\"${BROKER_URL}\",\"manifestRel\":\"files/manifest.jsonl\",\"batchSize\":10,\"runId\":\"run-smoke-001\"}" \
  --json

# 4. If interrupted mid-run, resume from SQLite WAL checkpoints without re-running completed shards:
rippflow edge recover \
  --workflow-def workflow.json \
  --handlers handlers.json \
  --db /tmp/rf-smoke-edge.db \
  --tenant edge-local \
  --json

# 5. Independently verify every physical .msz artifact (independent MSR1 RLE decode + CRC-32 + ground truth)
rf-cert-harness verify-million-file \
  --dataset /tmp/rf-smoke-ds \
  --output /tmp/rf-smoke-out
```

### 5.3 Run the Complete 10-Scenario Certification & Failure-Injection Suite

```bash
python3 tests/run_scenarios.py
```

---

## 6. Certified Demonstration & Failure-Injection Scenarios

All 10 scenarios run end-to-end via `tests/run_scenarios.py` against real `rippflow dev`, `rippflow edge run --db`, `rippflow edge recover --db`, `meridian-gen`, `rf-broker`, and `rf-cert-harness verify-million-file`:

| # | Scenario | Fault / Boundary Exercised | Verified Outcome |
|---:|---|---|---|
| 1 | Happy Path + Independent Certification | Full 100-file Smoke DAG via `rippflow dev` | Exact `91 completed + 6 failed + 3 excluded = 100`; all 91 `.msz` independently RLE-decoded & CRC-32 verified; 0 duplicates |
| 2 | Worker Termination + SQLite Recovery | Persistent `DuringOutputCommit` `write_failure` on `p005` -> clear -> `edge recover --db` | SQLite persisted 6 checkpoints (`discover` + `p000..p004`); `edge recover` restored all 6 checkpoints (`ownershipEpoch` bumped), ran only `p005..p009` + reconcile, 0 re-executions |
| 3 | Duplicate Work Delivery | Re-deliver all 10 partitions with identical `runId` | 10/10 `idempotentReplay: true` skips, `writeOperations == 10`, 0 duplicate physical outputs |
| 4 | Missing & Corrupt Input Accounting | Meridian Smoke corpus defects (2 missing, 4 corrupt, 3 excluded) | Every missing & corrupt file recorded under `failed` with explicit `reason`; all 7 formats (`bin`, `csv`, `json`, `log`, `pdf`, `txt`, `xml`) validated |
| 5 | Output Write Failure Retry | `DuringOutputCommit` `write_failure` on `p003` hit 1 | Guest returned `ErrorKind::Retryable`; runtime retried (`retries: 1`); clean completion & independent verification |
| 6 | Post-Commit / Pre-Ack Drop | `DuringOutputCommit` `drop_ack_after_commit` on `p004` hit 1 | Broker committed files then dropped ack; retry hit `idempotentReplay: true` (`duplicateWriteSkips: 1`), 0 duplicate `.msz` files |
| 7 | Fan-In Interruption & Runtime Restart | HTTP 503 injected strictly on `list-json` after all 10 shards committed to SQLite | SQLite held 11 checkpoints (`discover` + 10 shards, 0 reconcile); `edge recover --db` restored all 11 checkpoints, executed only `reconcile-manifest` (0 shard re-runs) |
| 8 | Concurrency Saturation (Small Profile) | 1,000 files, 100 shards (`p000..p099`) via `rippflow dev` 8-worker pool | 102 WASM invocations completed in ~536 ms P50; automatic `compact-summaries` fallback under 256 KiB HTTP cap; all 914 `.msz` CRC-32 verified |
| 9 | Reconciliation Failure Detection | Delete `partition-summaries/p009.json` & `compact-summaries/p009.json` before fan-in | Failed closed with `RECONCILIATION_MISMATCH` (`90 != 100`); `completion-manifest.json` NOT written |
| 10 | Durable (`edge`) vs Ephemeral (`dev`) Equivalence | Run identical Smoke input on `edge run --db` (`workflow.yaml`) vs `dev` (`workflow.json`) | All 91 `.msz` SHA-256 digests and `completion-manifest.json` (`reconciliationDigestSha256`) are bit-for-bit identical |

---

## 7. Measured Benchmarks & AWS Step Functions Comparison

Measured locally on Linux x86_64 (`Intel Core i9-14900K`, 32 CPUs, 125.45 GiB RAM, embedded Wasmtime `49.0.7`, zero containers — full raw data in [`benchmark.json`](benchmark.json)):

| Profile & Mode | Files | Shards | Invocations | P50 Wall-Clock | P95 Wall-Clock | Throughput (P50) | Cold WASM Compile |
|---|---:|---:|---:|---:|---:|---:|---:|
| Smoke (`edge run --db`, SQLite WAL) | 100 | 10 | 12 | **69.65 ms** | 72.51 ms | **1,436 files/s** | 37.6 ms |
| Smoke (`dev`, 8-worker pool) | 100 | 10 | 12 | 685.68 ms | 2,194.78 ms | 146 files/s | 37.6 ms |
| Small (`edge run --db`, SQLite WAL) | 1,000 | 100 | 102 | **177.03 ms** | 182.22 ms | **5,649 files/s** | 37.6 ms |
| Small (`dev`, 8-worker pool) | 1,000 | 100 | 102 | 536.39 ms | 773.40 ms | 1,864 files/s | 37.6 ms |

### Comparison vs AWS Step Functions Distributed Map (Analytical)

- **Portability & Local Fidelity:** Step Functions Distributed Map is cloud-only and requires mocking or live AWS accounts for fan-out/fan-in and S3 ResultWriter tests. Rippflow executes the **exact same 228 KiB `dist/handler.wasm` binary** locally, on offline SQLite edge devices, and in future Cloud `wasm-runtime-v1` cells.
- **Cold-Start & Packing Density:** `wasm-micro` compiles in `~37.6 ms` cold and instantiates warm in `~1.4 ms` inside a `32 MiB` memory ceiling (packing up to 16 concurrent guests on a 1 GiB host), avoiding container/JVM/Python cold starts across thousands of partitions.
- **Cloud Deployment Target:** See [`cloud-deployment.md`](cloud-deployment.md) for customer-owned IAM role connection (`AwsIamRoleConnection`), least-privilege S3 policies, and two-tier hierarchical fan-in for 1,000,000-file Enterprise runs.

---

## 8. Known Limitations & Observed Runtime Defect

1. **Observed Runtime Contention (`LocalEngine` vs `WasmRuntimeGovernor` HTTP Concurrency Ceiling):**
   - `rippflow dev` (`LocalEngine`) spawns up to **8 concurrent shard workers** under tenant `"local"`, while `WasmRuntimeGovernor` caps active per-tenant outbound HTTP calls at **4** and immediately rejects the 5th concurrent HTTP call with `WASM_GOVERNOR_HTTP_CONCURRENCY_EXCEEDED` classified as `ErrorKind::ResourceExceeded` (non-retryable) rather than `ConcurrencyDeferred` or bounded slot waiting.
   - **Mitigation in this guest:** `guest/src/lib.rs` translates `WASM_GOVERNOR_HTTP_CONCURRENCY_EXCEEDED` and `WASM_GOVERNOR_ADMISSION_BACKPRESSURE` to `ErrorKind::Retryable` (`retry_after_ms: 25`), allowing `LocalEngine` to back off and retry cleanly across 100 concurrent shards (which explains why `dev` P50 is slower than sequential SQLite `edge run --db` on local loopback).
2. **Single-Call Fan-In Ceiling (`256 KiB` HTTP Response Cap):**
   - `reconcile-manifest` reads `partition-summaries` directly up to ~20 partitions (~200 KiB) and automatically falls back to `compact-summaries` (~280 B/partition), supporting up to ~700 partitions in one `list-json` call. Beyond ~700 partitions (e.g. 1,000,000-file Enterprise profile), use the two-tier hierarchical reconciliation described in [`cloud-deployment.md`](cloud-deployment.md).
3. **Cloud Managed WASM (`wasm-runtime-v1`) Pending:**
   - Local `dev` and standalone SQLite `edge` execution are certified in RF-EXAMPLES-01; managed Cloud WASM execution awaits Controller `wasm-runtime-v1` enablement.
