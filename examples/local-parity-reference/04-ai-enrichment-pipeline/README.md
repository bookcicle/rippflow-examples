# Example 4 — AI Enrichment Pipeline (`RF-LOCAL-PARITY-01`)

Demonstrates 120 RPM GCRA provider pacing (`maxInFlight: 5`), token execution budgets, HTTP 429 provider throttling with `Retry-After`, primary-to-fallback multi-provider failover on retry exhaustion, partial shard crash recovery, and deadlock-free continuation under external queue saturation.

## Agent Prompt

> "Build an AI enrichment pipeline in Rippflow with 120 RPM provider pacing, a 100,000 input-token budget, HTTP 429 throttling recovery, automatic failover to a secondary simulated provider when primary retries exhaust, and crash recovery under queue saturation."

## CLI Instructions

```sh
rippflow validate examples/local-parity-reference/04-ai-enrichment-pipeline/workflow.yaml \
  --handlers examples/local-parity-reference/04-ai-enrichment-pipeline/handlers.json

rippflow run examples/local-parity-reference/04-ai-enrichment-pipeline/workflow.yaml \
  --handlers examples/local-parity-reference/04-ai-enrichment-pipeline/handlers.json \
  --input examples/local-parity-reference/04-ai-enrichment-pipeline/input.json \
  --shards rec-0,rec-1,rec-2 --durable --json

rippflow simulate --workflow examples/local-parity-reference/04-ai-enrichment-pipeline/workflow.yaml \
  --scenario examples/local-parity-reference/04-ai-enrichment-pipeline/scenarios/positive.scenario.json --json
rippflow simulate --workflow examples/local-parity-reference/04-ai-enrichment-pipeline/workflow.yaml \
  --scenario examples/local-parity-reference/04-ai-enrichment-pipeline/scenarios/negative.scenario.json --json
rippflow simulate --workflow examples/local-parity-reference/04-ai-enrichment-pipeline/workflow.yaml \
  --scenario examples/local-parity-reference/04-ai-enrichment-pipeline/scenarios/recovery.scenario.json --json

rippflow verify-cloud examples/local-parity-reference/04-ai-enrichment-pipeline/workflow.yaml \
  --handlers examples/local-parity-reference/04-ai-enrichment-pipeline/handlers.json \
  --input examples/local-parity-reference/04-ai-enrichment-pipeline/input.json \
  --target-profile generic-shared --run-local-suite --json
```
