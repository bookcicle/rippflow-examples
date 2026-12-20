# Example 7 — Production-Scale Simulation (`RF-LOCAL-PARITY-01`)

> **IMPORTANT — SIMULATED RESULTS ONLY:** Production-scale discrete-event simulation models logical concurrency, per-tenant quotas, budgets, throttling, and worker crash recovery in virtual time with bounded `O(tenants + workers)` memory. **Do not present simulated virtual-time throughput as measured cloud or hardware production performance.**

Demonstrates:
- **1,000,000** synthetic workflow submissions (`0` commercial transition limits)
- **500** simulated concurrent workers (compared directly against the **4-worker** live local operational capacity profile)
- **100** simulated tenants with per-tenant RPM quotas and daily budget resets
- Deterministic provider throttling, worker crash/recovery injection, and repeatable `evidenceDigest`
- Durable (`dpv = 2`) versus Replayable (`dpv = 3`) local execution comparison (`--compare-replayable`)

## Agent Prompt

> "Use Rippflow to simulate 1,000,000 synthetic workflow submissions across 500 simulated workers and 100 tenants over 30 virtual days with per-tenant quotas, provider throttling, budget exhaustion, and worker crash recovery, then compare against the 4-worker live local capacity profile and compare durable vs replayable execution."

## CLI Instructions

```sh
# 1. Run 1,000,000-submission / 500-worker / 100-tenant virtual-time simulation (completes in < 1s, < 30 MiB RSS!)
rippflow simulate --production-scale \
  --submissions 1000000 \
  --workers 500 \
  --tenants 100 \
  --days 30 \
  --rpm 1200 \
  --seed 2026115 \
  --json

# 2. Compare Durable (dpv=2) vs Replayable (dpv=3) checkpoint overhead & estimated cloud cost attribution
rippflow run examples/local-parity-reference/07-production-scale-simulation/workflow.yaml \
  --handlers examples/local-parity-reference/07-production-scale-simulation/handlers.json \
  --input examples/local-parity-reference/07-production-scale-simulation/input.json \
  --compare-replayable --json

# 3. Verify compatibility against a replayable-enabled BYOC Enterprise target profile
rippflow verify-cloud examples/local-parity-reference/07-production-scale-simulation/workflow.yaml \
  --handlers examples/local-parity-reference/07-production-scale-simulation/handlers.json \
  --target-profile generic-byoc-replayable --json
```
