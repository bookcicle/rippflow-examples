# Example 5 — Customer Onboarding (`RF-LOCAL-PARITY-01`)

Demonstrates idempotent workspace provisioning, external KYC verification, declarative saga compensation (`compensate_workspace`) on KYC failure or timeout, network-interruption idempotent retries, and restart recovery.

## Agent Prompt

> "Build a customer onboarding workflow in Rippflow that provisions a customer workspace idempotently, verifies KYC, automatically runs a compensation rollback phase if KYC fails or times out, and tests idempotent retry recovery."

## CLI Instructions

```sh
rippflow validate examples/local-parity-reference/05-customer-onboarding/workflow.yaml \
  --handlers examples/local-parity-reference/05-customer-onboarding/handlers.json

rippflow run examples/local-parity-reference/05-customer-onboarding/workflow.yaml \
  --handlers examples/local-parity-reference/05-customer-onboarding/handlers.json \
  --input examples/local-parity-reference/05-customer-onboarding/input.json \
  --durable --json

rippflow simulate --workflow examples/local-parity-reference/05-customer-onboarding/workflow.yaml \
  --scenario examples/local-parity-reference/05-customer-onboarding/scenarios/positive.scenario.json --json
rippflow simulate --workflow examples/local-parity-reference/05-customer-onboarding/workflow.yaml \
  --scenario examples/local-parity-reference/05-customer-onboarding/scenarios/negative.scenario.json --json
rippflow simulate --workflow examples/local-parity-reference/05-customer-onboarding/workflow.yaml \
  --scenario examples/local-parity-reference/05-customer-onboarding/scenarios/recovery.scenario.json --json

rippflow verify-cloud examples/local-parity-reference/05-customer-onboarding/workflow.yaml \
  --handlers examples/local-parity-reference/05-customer-onboarding/handlers.json \
  --input examples/local-parity-reference/05-customer-onboarding/input.json \
  --target-profile generic-shared --run-local-suite --json
```
