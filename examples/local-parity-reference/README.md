# Rippflow Local Parity & Durable Automation Reference Suite (`RF-LOCAL-PARITY-01`)

Portable WASI 0.2 Component Model (`rippflow:handler@1.0.0`, `wasm-micro`) reference workflows demonstrating unified local-to-cloud execution semantics, durable SQLite persistence, human approvals, fixed-point execution budgets, GCRA pacing, retries/rework/compensation, replayable (`dpv = 3`) segment execution, and deterministic virtual-time simulation.

**Zero paid API keys, cloud accounts, or external databases required.**

## Reference Workflows

| # | Directory | Capabilities Demonstrated |
|---|---|---|
| 1 | [`01-invoice-processing/`](01-invoice-processing/README.md) | Document extraction, duplicate detection, 100 RPM AI pacing, token & `$50.00` USD budgets, human approval `>= $10,000`, GL rework, idempotent payment receipt protection, crash recovery |
| 2 | [`02-insurance-claims/`](02-insurance-claims/README.md) | Document validation, parallel multi-shard damage assessment + fraud scoring, fan-in adjudication, rework reassessment, senior-adjuster escalation, deadline expiration, duplicate submission handling |
| 3 | [`03-legal-document-review/`](03-legal-document-review/README.md) | Agent clause classification, sensitive data redaction, General Counsel approval/rejection, JSON-Schema structured reviewer input, version binding, restart survival while awaiting approval |
| 4 | [`04-ai-enrichment-pipeline/`](04-ai-enrichment-pipeline/README.md) | 120 RPM GCRA pacing (`maxInFlight: 5`), token budgets, HTTP 429 `Retry-After` throttling, primary-to-fallback provider failover on retry exhaustion, recovery under queue saturation |
| 5 | [`05-customer-onboarding/`](05-customer-onboarding/README.md) | Idempotent workspace provisioning, KYC verification, declarative saga compensation rollback on failure, network-interruption idempotent retries, restart recovery |
| 6 | [`06-recurring-operational-reporting/`](06-recurring-operational-reporting/README.md) | Persistent cron scheduling (`5` active local schedules, unlimited disabled), two-lane persistent queue, multi-region `PerShard` fan-out & `FanInAll` join, DST & restart recovery |
| 7 | [`07-production-scale-simulation/`](07-production-scale-simulation/README.md) | **1,000,000** synthetic submissions, **500** simulated workers, **100** simulated tenants, per-tenant quotas, throttling, budget exhaustion, comparison vs 4-worker live local profile & Durable vs Replayable (`dpv = 3`) comparison *(explicitly labeled simulated results)* |

## Rebuilding the Portable WASM Component

```sh
cargo build --manifest-path examples/local-parity-reference/wasm-handlers/Cargo.toml \
  --target wasm32-wasip2 --release --locked
cp examples/local-parity-reference/wasm-handlers/target/wasm32-wasip2/release/rippflow_local_parity_reference_wasm.wasm \
  examples/local-parity-reference/dist/local_parity_handlers.wasm
```

## Two-Track Verification Evidence (Real Portable WASM vs. Synthetic Scenarios)

Per Wave 11 verification governance, **real Wasmtime WASI 0.2 guest executions** (`dist/local_parity_handlers.wasm`, SHA-256 `78a6dcae891989ca100e34137d0cf1ebadc15133943dc97af17cb4e9b8d19651`) and **synthetic `ScenarioRunner` simulations** (`SyntheticFaultInvoker` + `VirtualClock`) are executed and recorded separately in [`verification-evidence-matrix.json`](verification-evidence-matrix.json) via [`verify-all-examples.py`](verify-all-examples.py):

```sh
python3 examples/local-parity-reference/verify-all-examples.py \
  --rippflow-bin /path/to/rippflow \
  --out-json examples/local-parity-reference/verification-evidence-matrix.json
```

| Evidence Track | Cases Verified | What It Establishes | What It Does NOT Claim |
| --- | ---: | --- | --- |
| **1. Real Portable WASM Runs (`real_wasm_run`)** | **22 / 22** | Actual Wasmtime `wasm32-wasip2` guest execution across positive paths, negative permanent errors, duplicate rejection, human approval & rejection, JSON-Schema structured reviewer input, HTTP 429 retry, primary-to-fallback failover, KYC saga compensation, `dpv = 3` causal durable-vs-replayable comparison, and mid-run SQLite crash interruption + store reopen + expired-lease reclaim (`verify-cloud --run-local-suite`) | Live multi-cell AWS IAM/ABAC or Valkey network behavior |
| **2. Synthetic Deterministic Scenarios (`synthetic_scenario`)** | **21 / 21** *(+ `1,000,000`-submission scale run)* | Deterministic virtual-time orchestration, seeded fault injection, pacing window rollover, and bounded-memory logical workload simulation | Real WASM guest execution or measured physical production throughput |


### Wave 12 local review

[Wave 12 evidence](verification-evidence-wave12.json) records the CLI revision,
CLI binary digest and measured guest digest. Use a new output filename for
each candidate to preserve earlier evidence. The runner requires Python
assertions and executes temporary copies of the reference fixtures so existing
run records stay intact. The paired core revision is pinned by the CLI in
`.github/parity-core-revision`.
