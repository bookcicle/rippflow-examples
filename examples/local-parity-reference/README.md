# Rippflow Local Parity & Durable Automation Reference Suite (`RF-LOCAL-PARITY-01`)

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Advanced** · 30+ min · Local walkthrough

**Goal** — Compare success, failure and recovery across seven cases.

**Flow** — Load fixture → execute → verify

**Requirements** — WASI 0.2 runtime

**Validate the configuration** from the repository root

```sh
rippflow validate examples/local-parity-reference/01-invoice-processing/workflow.yaml --handlers examples/local-parity-reference/01-invoice-processing/handlers.json --json
```

**Try changing it** — Start with invoices and try a negative case.

**Next** — [Replay an order score](../../examples/replayable-order-scoring/README.md)
<!-- catalog:end -->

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
bash examples/local-parity-reference/rebuild-guest.sh
```

The build script remaps workstation paths and updates the seven handler manifests and simulation workflow with the new guest digest. Re-run verification after each rebuild.

## Verification

[Integration results](verification-evidence-integration.json) identify the portable guest by SHA-256. The runner also checks that the CLI binary remains unchanged throughout the run. The runner records real Wasmtime executions separately from deterministic simulations. Write each run to a fresh file.

```sh
python3 examples/local-parity-reference/verify-all-examples.py \
  --rippflow-bin /path/to/rippflow \
  --out-json verification-local.json
```

| Evidence Track | Cases Verified | What It Establishes | What It Does NOT Claim |
| --- | ---: | --- | --- |
| **1. Real Portable WASM Runs (`real_wasm_run`)** | **22 / 22** | Actual Wasmtime `wasm32-wasip2` guest execution across positive paths, negative permanent errors, duplicate rejection, human approval & rejection, JSON-Schema structured reviewer input, HTTP 429 retry, primary-to-fallback failover, KYC saga compensation, `dpv = 3` causal durable-vs-replayable comparison, and mid-run SQLite crash interruption + store reopen + expired-lease reclaim (`verify-cloud --run-local-suite`) | Live multi-cell AWS IAM/ABAC or Valkey network behavior |
| **2. Synthetic Deterministic Scenarios (`synthetic_scenario`)** | **21 / 21** *(+ `1,000,000`-submission scale run)* | Deterministic virtual-time orchestration, seeded fault injection, pacing window rollover, and bounded-memory logical workload simulation | Real WASM guest execution or measured physical production throughput |


### Earlier local reviews

The [initial verification](verification-evidence-matrix.json) and [Wave 12 results](verification-evidence-wave12.json) describe the earlier guest identified by their recorded digests. The public Wave 12 summary omits local CLI build identifiers. These results do not certify rebuilt guests or cloud deployments.
