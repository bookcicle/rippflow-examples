# RF-EXAMPLES-01 + RF-EXAMPLES-07 — WASM Runtime Certification Matrix

- **Generated (UTC):** `2026-12-03T13:52:55Z`
- **All 7 Reference Applications Passed:** `True`
- **Adversarial Security & Limit Probes Passed:** `True`
- **Core Replay & C2C Isolation Suite Passed:** `True`

## 17-Capability Certification Matrix

| Capability | Status | Executable Evidence |
|---|---|---|
| **WASM guest execution** | `PASS` | All 7 apps execute real WASI 0.2 Component Model .wasm artifacts (8 Rust wasm32-wasip2 + 3 TypeScript componentize-js) via Wasmtime 49.0.7 in release/wasm CLI. |
| **Isolation** | `PASS` | Verified via rippflow-core wasm_round3_replay_and_c2c_isolation_suite (fresh Store per invocation, zero mutable state leaks across tenants) + 0 preopens/env vars. |
| **Capability enforcement** | `PASS` | Positive controls reach guest execution (echoMode=echo); unauthorized_import.wasm rejected (WASM_UNAUTHORIZED_IMPORT); default-deny HTTP, SSRF 169.254.169.254 allowlist denial, and forged X-Rippflow-Auth header denial verified with exact diagnostics; air-gapped offline_diag.wasm enforces httpOutbound.enabled=false. |
| **Resource limits** | `PASS` | attack-memory-bomb terminated within 32 MiB linear memory cap; attack-infinite-loop terminated at 50M fuel cap. |
| **Dynamic fan-out** | `PASS` | per_shard partition fan-out reconciled across Million-File (Smoke 100 & Small 1,000 files), Enterprise ETL, Insurance Claims, and AI Model Evaluation. |
| **Fan-in** | `PASS` | fan_in_all barrier reconciliation verified with fail-closed mismatch detection and interrupted fan-in recovery via SQLite edge recover. |
| **Durable execution** | `PASS` | SQLite WAL checkpoints + rippflow edge run --db / edge recover --db preserve committed shards, watermarks, and idempotent progress across restart. |
| **Replayable execution** | `PASS` | Core WASM deterministic replay (is_replay=true, pinned logical_timestamp_ms, WasmDurableHttpReceiptStore, WasmReplayEligibilityReport) PASS via rippflow-core suite. Cloud DP-v2 replayable mode consolidation remains NOT SUPPORTED on release/wasm yet (GAP-06). |
| **Async callbacks** | `PASS` | Authenticated HMAC async_tool callbacks resume SWE approval, adjuster approval, and technician acknowledgement in rippflow dev. Note: WASM-emitted async-continuation is tracked as GAP-02. |
| **Duplicate callbacks** | `PASS` | Duplicate approval/evidence/technician callbacks deduplicated with zero duplicate committed business outcomes. |
| **Cancellation** | `PASS` | Explicit cancellation halts approval/claim finalization without committing payouts/patches; budget reservations released/accounted. |
| **Budget enforcement** | `NOT SUPPORTED (native runtime) / PASS (controls validate + app-level concurrent broker)` | Declarative controls: validated by `rippflow controls validate`; concurrent atomic reservation/reconciliation/unknown-timeout retention verified under 32-thread contention via application-level host broker (`shared/budget-accounting`). Native LocalEngine/EdgeExecutor runtime budget enforcement is NOT SUPPORTED yet (GAP-01). |
| **Artifact handling** | `PASS` | Idempotent atomic writes + independent MSR1/CRC-32 & SQLite watermark verification pass across restarts and pre/post-commit faults. |
| **Backpressure** | `PASS` | Bounded partition sizes (<64 KiB write / <256 KiB read), provider concurrency caps (HTTP 429), and wasm-micro maxConcurrentPerTenant=8 keep saturation bounded. |
| **Observability** | `PASS` | Host-attributed structured logs (host::emit-log), correlation IDs, --profile memory/fuel reports, and secret redaction verified. |
| **Local portability** | `PASS` | All 7 apps execute 100% locally with zero AWS credentials, zero paid LLM keys, zero real emails, zero containers, and synthetic Meridian/advisory datasets. |
| **Version compatibility** | `PASS` | Frozen WIT ABI rippflow:handler@1.0.0 (SHA-256 7b0463d4...) and pinned wasmSha256 digests enforced fail-closed across all 11 compiled WASM components. |

## Per-Application Scenario & Failure-Injection Summary

| Reference Application | Status | Elapsed (ms) |
|---|---|---:|
| `software-engineering-agent` | `PASS` | 22308.82 |
| `million-file-processing` | `PASS` | 14732.68 |
| `insurance-claims` | `PASS` | 38419.35 |
| `enterprise-etl` | `PASS` | 7474.16 |
| `equipment-diagnostics` | `PASS` | 18607.31 |
| `model-evaluation` | `PASS` | 36029.05 |
| `software-supply-chain-security` | `PASS` | 54708.8 |
