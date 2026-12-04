# Reference Application 04 — Enterprise Data ETL

A production-grade, **WASM-first** (`wasm32-wasip2`, `rippflow:handler@1.0.0`) enterprise data ingestion, normalization, deduplication, quarantine, reconciliation, and fenced watermark-commit pipeline built on Rippflow's strict `wasm-micro` sandbox.

---

## Architecture & 3-Stage DAG

```mermaid
flowchart LR
    A["establish-snapshot<br/>(scope: root, 1 HTTP call)<br/>Validate immutable snapshot.json"] --> B0["transform-partition [part-0]<br/>(scope: per_shard, 4 HTTP calls)"]
    A --> B1["transform-partition [part-1]<br/>(scope: per_shard, 4 HTTP calls)"]
    A --> B2["transform-partition [part-2]<br/>(scope: per_shard, 4 HTTP calls)"]
    A --> B3["transform-partition [part-3]<br/>(scope: per_shard, 4 HTTP calls)"]
    B0 --> C["reconcile-and-commit<br/>(scope: fan_in_all, terminal: true, 3 HTTP calls)<br/>Global dedup • Exact accounting • Fenced SQLite commit"]
    B1 --> C
    B2 --> C
    B3 --> C
    C --> DB[("Destination SQLite DB<br/>etl_orders + etl_quarantine + etl_commits")]
```

### Stage Responsibilities

1. **`establish-snapshot` (`scope: root`)**
   - Reads `{etlDir}/snapshot.json` via host-brokered `POST /v1/artifacts/read-text`.
   - Validates immutable snapshot fields (`snapshotId`, ISO-8601 `watermark`, 64-hex `ordersSha256`, `counts.ordersRaw`, `counts.customers`, `counts.products`) and fails closed on any schema drift.
   - Emits a structured log and propagates snapshot metadata + `partitionCount` + `runId` downstream.
2. **`transform-partition` (`scope: per_shard`, `requires: [establish-snapshot]`)**
   - Fetches `customers.csv`, `products.csv`, and `orders.jsonl` via 3 host-brokered reads.
   - Verifies `SHA-256(orders.jsonl) == snapshot.ordersSha256` inside the WASM sandbox.
   - Deterministically assigns non-empty lines by `(line_idx % partitionCount) == shardIdx` (`part-0`, `part-1`, ...).
   - Normalizes **both** Schema v1 (`snake_case`: `order_id`, `customer_id`, `amount_cents`, `event_ts`, `late_arrival`) and Schema v2 (`camelCase`: `orderId`, `customerId`, `amountCents`, `eventTs`, `lateArrival`).
   - Enforces 7 validation & business rules (`non-empty orderId`, `quantity > 0`, `amountCents > 0`, `currency == "USD"`, `eventTs` starts with `"2026-"`, valid `customerId` FK, valid `productId` FK).
   - Routes invalid rows to `quarantined` with explicit comma-joined diagnostic rule reasons and raw JSON audit records; enriches valid rows by joining `organization`, `region`, `productSku`, and `productName`.
   - Persists staged partition output via 4th HTTP call (`POST /v1/artifacts/write-json` -> `etl-partitions/{snapshotId}/{shard}.json`).
3. **`reconcile-and-commit` (`scope: fan_in_all`, `requires: [transform-partition]`, `terminal: true`)**
   - Loads all staged partitions via `POST /v1/artifacts/list-json`.
   - Verifies exact shard coverage (`0..partitionCount`), merges deterministically by `shardIndex`, and globally deduplicates by stable `orderId` (`BTreeMap<String, JoinedOrder>`), catching duplicates that landed across different partitions.
   - Enforces fail-closed exact accounting: `uniqueValid + deduplicatedRows + quarantinedCount == rawTotal == ordersRaw`. Any mismatch aborts **before** touching the destination DB.
   - Computes a canonical `MERIDIAN_ETL_CANONICAL_V1` SHA-256 digest over sorted unique orders and sorted quarantined rows (invariant across runs and partition counts).
   - Atomically commits destination orders, quarantine rows, and watermark advance via `POST /v1/etl/commit` fenced by `(snapshotId, commitToken)`.
   - Writes the enriched reconciliation report (including full joined `productRollups`, `topOrganizationRollups`, exact accounting, wire-compaction telemetry, and `outputSha256`) to `etl-reconciled/{snapshotId}-report.json`.

---

## Strict `wasm-micro` Sandbox & Wire-Budget Design

Every invocation executes inside Wasmtime 49.0.7 under Rippflow's strict `wasm-micro` profile:

| Constraint | `wasm-micro` Limit | App 04 Measured Usage |
|---|---|---|
| Linear memory | 32 MiB | Well under limit (`280,916`-byte `.wasm` component) |
| Fuel budget | 50,000,000 | Typed serde structs; ~63 ms full 6-invocation DAG |
| External HTTP calls / invocation | 4 max | `establish-snapshot`: **1**, `transform-partition`: **4**, `reconcile-and-commit`: **3** |
| Outbound HTTP request body | **65,536 bytes (64 KiB)** | Batch 1 commit: **59,931 bytes** (Tier 2); Batch 2 commit: **61,263 bytes** (Tier 2) |
| Outbound HTTP response body | **262,144 bytes (256 KiB)** | `orders.jsonl` ~74 KiB; `list-json` ~95 KiB |
| Filesystem preopens / env vars | **0 / 0** | Zero direct OS access; loopback broker only (`allowedHosts: ["127.0.0.1"]`) |

> **Honest note on the 64 KiB HTTP request ceiling:** For Smoke datasets (765 ETL records = 336 unique valid orders in Batch 1, 332 in Batch 2), full verbose JSON orders (~265 bytes each) would total ~89 KiB and trip `wasm-micro`'s 64 KiB `maxExternalHttpRequestBytes` limit. `reconcile-and-commit` uses deterministic progressive wire compaction (`build_compact_commit_payload`, Tier 2: SKU `productName`, omitting default `"USD"` / `lateArrival: false` while preserving `lateArrival: true` and all fact + quarantine columns) to stay cleanly at ~60–61 KiB, while writing full joined organization & product rollups to `etl-reconciled/{snapshotId}-report.json`. For larger datasets (`small` 7,650 through `enterprise` 7,650,000 records), partition inputs should be read in `<= 200 KiB` byte/line slices and committed using **artifact-pointer commits** (passing staging URIs + checksums to the host warehouse loader), as detailed in [cloud-deployment.md](cloud-deployment.md).

---

## Pinned Artifact Provenance

- **Component:** `dist/handler.wasm` (`280,916` bytes)
- **SHA-256 (pinned in `handlers.json`):** `aa440c3cd3ba733e8dfc96dbea12993f45de649a56af6969b427441f7460e9a2`
- **WIT Contract:** `rippflow:handler@1.0.0` (`world rippflow-handler`)
- **Workflow Definitions:** `workflow.json` and Studio-compatible `workflow.yaml`

---

## Quickstart: Build, Validate, Run & Verify

### 1. Run Rust Unit Tests & Rebuild Portable WASM Component

```bash
cd guest
cargo test --lib
rippflow wasm build . --out ../dist/handler.wasm --release --json
rippflow wasm validate ../dist/handler.wasm --guest-profile wasm-micro --json
```

### 2. Validate Workflow & Manifests

```bash
rippflow validate workflow.json --handlers handlers.json --json
rippflow validate workflow.yaml --handlers handlers.json --json
rippflow edge validate --workflow-def workflow.json --handlers handlers.json --json
rippflow doctor --handlers handlers.json
```

### 3. Run Locally with `rf-broker` + `rippflow dev` / `rippflow edge run`

```bash
# 1. Generate synthetic Meridian Scientific Smoke ETL dataset
meridian-gen generate --profile smoke --domains etl --seed 20261203 --out /tmp/meridian-etl

# 2. Start local host-capability broker in a separate terminal
rf-broker \
  --bind 127.0.0.1:18404 \
  --dataset-root /tmp/meridian-etl \
  --output-root /tmp/meridian-etl-out \
  --etl-db /tmp/meridian-etl-dest.db

# 3. Execute 3-stage WASM DAG via `rippflow dev` (or `rippflow edge run --db`)
rippflow dev workflow.json \
  --handlers handlers.json \
  --shards part-0,part-1,part-2,part-3 \
  --input input.json \
  --json

# 4. Independently verify destination SQLite rows, revenue, quarantine & watermark
rf-cert-harness verify-etl \
  --dataset /tmp/meridian-etl \
  --etl-db /tmp/meridian-etl-dest.db \
  --ground-truth etl-ground-truth.json
```

### 4. Execute Full 10-Scenario E2E & Failure-Injection Certification Suite

```bash
python3 tests/run_scenarios.py
```

---

## Verified 10-Scenario Certification Matrix

All 10 scenarios execute against the real `rippflow` CLI, real WASI 0.2 `dist/handler.wasm`, real `rf-broker`, real SQLite WAL checkpoints (`--db`), and independent `rf-cert-harness verify-etl`:

| # | Scenario | Verification Highlights | Status |
|---|---|---|---|
| 1 | **Normal full ingestion** | Smoke 765 ETL records (`367` raw -> `336` valid, `23` dedup, `8` quar, revenue `$114,575,550.00`), `commitPayloadBytes = 59,931`, `verify-etl` passed | **PASS** |
| 2 | **Incremental ingestion** | Batch 2 (`workflow.yaml`) loaded into same destination DB; watermark advances `2026-11-01T23:59:59Z` -> `2026-11-02T23:59:59Z`; cumulative `668` unique orders; both ground truths verified | **PASS** |
| 3 | **Duplicate source records** | Cross-partition duplicates (`359` pre-dedup -> `23` deduplicated in B1; `15` in B2); zero duplicate primary keys | **PASS** |
| 4 | **Invalid schemas** | `8` quarantined (B1) + `12` quarantined (B2) with explicit diagnostic rule reasons; `0` invalid rows leaked to `etl_orders` | **PASS** |
| 5 | **Failed transformation partition** | `part-2` attempt 1 returns `ErrorKind::Retryable`; Rippflow retries ONLY `part-2` (`retries = 1`, `invocations = 7`); `verify-etl` passed | **PASS** |
| 6 | **Destination write failure** | `after_guest_before_commit` `write_failure` x3 -> watermark stays `null` (`0` rows committed); `edge recover --tenant edge-local` commits cleanly; `verify-etl` passed | **PASS** |
| 7 | **Restart immediately before commit** | `after_guest_before_commit` `abort_process_simulated_crash` -> cold `edge recover` restores `5` shard checkpoints, re-executes ONLY `reconcile-and-commit`, advances watermark only after commit | **PASS** |
| 8 | **Restart immediately after commit** | `after_commit_before_ack` `drop_ack_after_commit` tested in BOTH `rippflow dev` retry AND `edge run` + `edge recover`; both hit `idempotentReplay: true` with exact `336` orders and zero duplicates | **PASS** |
| 9 | **Late-arriving records** | Exact `50` unique valid Batch 2 records with `event_ts` `2026-10-01..2026-10-15` (prior to Batch 1 watermark) tagged `late_arrival = 1` and committed | **PASS** |
| 10 | **Deterministic output verification** | Independent 4-shard Run A, 4-shard Run B, and 2-shard Run C produce bit-for-bit identical canonical `outputSha256` (`11a718821791...`) and identical SQLite tables | **PASS** |

---

## File Inventory

- `guest/Cargo.toml`, `guest/wit/rippflow-handler-1.0.0.wit`, `guest/src/etl.rs`, `guest/src/lib.rs` — Rust `wasm32-wasip2` component + unit tests
- `dist/handler.wasm` — Compiled, validated portable WASI 0.2 component
- `workflow.json` & `workflow.yaml` — 3-stage deterministic ETL DAG
- `handlers.json` — Strict `wasm-micro` least-privilege manifest with pinned `wasmSha256`
- `input.json` — Default local Smoke run input
- `tests/run_scenarios.py` — Automated 10-scenario E2E, fault-injection & recovery verification suite
- `benchmark.json` — Measured hardware & latency baseline + scale notes
- `cloud-deployment.md` — Customer-owned IAM role connection & Cloud/BYOC scaling guide
