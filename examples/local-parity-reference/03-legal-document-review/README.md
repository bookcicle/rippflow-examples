# Example 3 — Legal Document Review (`RF-LOCAL-PARITY-01`)

Demonstrates agent clause classification, sensitive data redaction, General Counsel approval/rejection routing, JSON-Schema-validated structured reviewer input (`riskRating`, `counselInitials`), workflow version binding, auditable decision history, and restart persistence while awaiting human review.

## Agent Prompt

> "Build a legal document review workflow in Rippflow that classifies sensitive contract clauses, pauses for General Counsel approval with mandatory structured reviewer input (`riskRating` and `counselInitials`) and a comment, routes rejections to an audit archive, and survives runtime restarts while awaiting review."

## CLI Instructions

```sh
rippflow validate examples/local-parity-reference/03-legal-document-review/workflow.yaml \
  --handlers examples/local-parity-reference/03-legal-document-review/handlers.json

# Run durably (parks in waiting_for_approval releasing all worker & active workflow slots), then approve as a human operator
rippflow simulate --workflow examples/local-parity-reference/03-legal-document-review/workflow.yaml \
  --scenario examples/local-parity-reference/03-legal-document-review/scenarios/positive.scenario.json --json
rippflow simulate --workflow examples/local-parity-reference/03-legal-document-review/workflow.yaml \
  --scenario examples/local-parity-reference/03-legal-document-review/scenarios/negative.scenario.json --json
rippflow simulate --workflow examples/local-parity-reference/03-legal-document-review/workflow.yaml \
  --scenario examples/local-parity-reference/03-legal-document-review/scenarios/recovery.scenario.json --json

rippflow verify-cloud examples/local-parity-reference/03-legal-document-review/workflow.yaml \
  --handlers examples/local-parity-reference/03-legal-document-review/handlers.json \
  --target-profile generic-shared --json
```
