# Example 2 — Insurance Claims (`RF-LOCAL-PARITY-01`)

Demonstrates document validation, parallel multi-shard damage assessment + fraud scoring, fan-in adjudication, rework (`rerunPhase: assess_damage`), senior-adjuster human escalation, approval deadline expiration in virtual time, and duplicate submission protection.

## Agent Prompt

> "Build an insurance claims workflow in Rippflow that validates claim documents, runs damage assessment across shards in parallel with fraud scoring, supports rework reassessment, escalates high-risk claims with a 4-hour deadline, and verifies duplicate submission idempotency."

## CLI Instructions

```sh
rippflow validate examples/local-parity-reference/02-insurance-claims/workflow.yaml \
  --handlers examples/local-parity-reference/02-insurance-claims/handlers.json

rippflow run examples/local-parity-reference/02-insurance-claims/workflow.yaml \
  --handlers examples/local-parity-reference/02-insurance-claims/handlers.json \
  --input examples/local-parity-reference/02-insurance-claims/input.json \
  --shards panel-front,panel-rear --durable --json

rippflow simulate --workflow examples/local-parity-reference/02-insurance-claims/workflow.yaml \
  --scenario examples/local-parity-reference/02-insurance-claims/scenarios/positive.scenario.json --json
rippflow simulate --workflow examples/local-parity-reference/02-insurance-claims/workflow.yaml \
  --scenario examples/local-parity-reference/02-insurance-claims/scenarios/negative.scenario.json --json
rippflow simulate --workflow examples/local-parity-reference/02-insurance-claims/workflow.yaml \
  --scenario examples/local-parity-reference/02-insurance-claims/scenarios/recovery.scenario.json --json

rippflow verify-cloud examples/local-parity-reference/02-insurance-claims/workflow.yaml \
  --handlers examples/local-parity-reference/02-insurance-claims/handlers.json \
  --input examples/local-parity-reference/02-insurance-claims/input.json \
  --target-profile generic-shared --run-local-suite --json
```
