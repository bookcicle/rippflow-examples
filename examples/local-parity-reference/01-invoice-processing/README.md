# Example 1 — Invoice Processing (`RF-LOCAL-PARITY-01`)

Demonstrates portable WASI 0.2 (`wasm-micro`) invoice extraction, duplicate detection, 100 RPM AI provider pacing, token and `$50.00` USD execution budgets, human approval above `$10,000`, GL-account rework (`rerunPhase`), idempotent payment disbursement protection, and crash recovery.

## Agent Prompt

> "Use Rippflow to build an invoice processing automation. Limit the AI provider to 100 requests per minute, enforce a $50 execution budget, require human approval above $10,000, retry transient failures and test recovery after a worker interruption."

## CLI Instructions (Zero Cloud Credentials Required)

```sh
# 1. Validate definition, pacing, controls, and portable WASM handler manifest
rippflow validate examples/local-parity-reference/01-invoice-processing/workflow.yaml \
  --handlers examples/local-parity-reference/01-invoice-processing/handlers.json

# 2. Execute durably on SQLite with standard offline fixture
rippflow run examples/local-parity-reference/01-invoice-processing/workflow.yaml \
  --handlers examples/local-parity-reference/01-invoice-processing/handlers.json \
  --input examples/local-parity-reference/01-invoice-processing/input.json \
  --durable --json

# 3. Run deterministic positive, negative (budget exhaustion), and crash-recovery scenarios
rippflow simulate --workflow examples/local-parity-reference/01-invoice-processing/workflow.yaml \
  --scenario examples/local-parity-reference/01-invoice-processing/scenarios/positive.scenario.json --json
rippflow simulate --workflow examples/local-parity-reference/01-invoice-processing/workflow.yaml \
  --scenario examples/local-parity-reference/01-invoice-processing/scenarios/negative.scenario.json --json
rippflow simulate --workflow examples/local-parity-reference/01-invoice-processing/workflow.yaml \
  --scenario examples/local-parity-reference/01-invoice-processing/scenarios/recovery.scenario.json --json

# 4. Verify cloud compatibility & generate Level 4 verification evidence report
rippflow verify-cloud examples/local-parity-reference/01-invoice-processing/workflow.yaml \
  --handlers examples/local-parity-reference/01-invoice-processing/handlers.json \
  --input examples/local-parity-reference/01-invoice-processing/input.json \
  --target-profile generic-shared --run-local-suite --json
```

## Capability Requirements

- Runtime group: `wasm-micro` (`rippflow:handler@1.0.0`)
- Governance: `workflow-pacing-v1`, `controls.budgets`, `controls.gates`
