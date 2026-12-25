# Agent-Assisted WASI 0.2 WASM Handler Portability (`04-wasm-handler-portability-onboarding`)

Demonstrates adapting a canonical portable Rippflow workflow backed by a prebuilt WASI 0.2 Component Model (`rippflow:handler@1.0.0`, `wasm-micro`) handler (`../../local-parity-reference/dist/local_parity_handlers.wasm`) to **AWS Step Functions Standard** (via an AWS Lambda WASI 0.2 hosting adapter) and **Temporal TypeScript** (via a Node.js Temporal Activity wrapper) **without rewriting business logic**.

## Handler Execution Classifications & Anti-False-Positive Guarantees

Every step is classified into one of six explicit handler execution classifications across CLI, MCP, Stdio, compatibility reports, and differential parity receipts:

- `ORIGINAL_HANDLER_EXECUTED` — Original WASI 0.2 `.wasm` or native handler artifact executed directly on native Rippflow.
- `ADAPTED_HANDLER_EXECUTED` — Original `.wasm` artifact reused via an AWS Lambda or Temporal Activity hosting wrapper (or an explicitly disclosed, customer-verified business-logic rewrite).
- `GENERATED_SCAFFOLD` — Unadapted stub scaffold; blocks production deployment (`UNRESOLVED_PLACEHOLDER_HANDLER_BLOCKED`) and never qualifies for business-logic parity (`businessLogicParityVerified: false`).
- `MOCK_HANDLER` — Test double returning canned outputs; blocked from business-logic parity and production deployment.
- `PASSTHROUGH` — Identity echo handler; blocked from business-logic parity and production deployment.
- `UNBOUND` — Missing target handler binding; blocked from business-logic parity and production deployment.

## End-to-End CLI & Agent Workflow

```bash
export RIPPFLOW_ENABLE_DEPLOYMENT_PROVIDERS=1
cd examples/portable-deployment-providers/04-wasm-handler-portability-onboarding

# 1. Discover source WASM bindings, SHA-256 integrity, and target hosting extension slots
rippflow providers handlers inspect workflow.yaml --json

# 2. Validate adapted AWS Lambda & Temporal Activity wrappers
rippflow validate workflow.yaml --target step-functions --bindings bindings/step-functions.yaml --json
rippflow validate workflow.yaml --target temporal --bindings bindings/temporal.yaml --json

# 3. Verify adapted handlers against independent input/output fixtures and native Rippflow baseline
rippflow providers handlers verify workflow.yaml --target step-functions --fixtures fixtures.json --json
rippflow providers handlers verify workflow.yaml --target temporal --fixtures fixtures.json --json

# 4. Run cross-provider differential parity (positive path + transient retry recovery)
rippflow providers parity workflow.yaml --handlers handlers.json --input '{"customerId":"cust-2026-01"}' --json
rippflow providers parity workflow.yaml --handlers handlers.json --input '{"customerId":"cust-2026-02","simulateTransientFailurePhase":"provision_workspace"}' --json

# 5. Export self-contained Temporal Worker container & AWS Step Functions Lambda .zip deployment bundles
rippflow export workflow.yaml --target temporal --bindings bindings/temporal.yaml --iac docker --ci github --output ./exported-temporal
node ./exported-temporal/scripts/verify-production-readiness.js --require-linux-wasm-host
rippflow export workflow.yaml --target step-functions --bindings bindings/step-functions.yaml --iac cloudformation --ci github --output ./exported-step-functions
python3 ./exported-step-functions/scripts/verify-production-readiness.py --require-lambda-packages
```
