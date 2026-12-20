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
