# Unified Deployment Providers & Agent-Native MCP (`RF-PLUGIN-AGENT-01`)

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Advanced** · 10 min · Local preview, Step Functions, and Temporal

**Goal** — Verify portable customer onboarding, native Mode B Temporal TypeScript, and fail-closed pacing.

**Flow** — Author once → run cross-engine parity → export Step Functions or Temporal

**Requirements** — Python 3, optional Node 20+ & Temporal CLI

**Run the tests** from the repository root

```sh
python3 -m unittest discover -s examples/portable-deployment-providers -p 'test_*.py' -v
```

**Try changing it** — Switch bindings/step-functions.yaml, bindings/temporal.yaml, and bindings/rippflow-cloud.yaml.

**Next** — [Portable and native Step Functions](../../examples/portable-step-functions/README.md)
<!-- catalog:end -->

> **Preview Gate:** External deployment providers are feature-gated during preview qualification. Enable with `RIPPFLOW_ENABLE_DEPLOYMENT_PROVIDERS=1` (or in Rippflow Stdio under **Settings → Experimental → Portable Deployment Providers**).

This directory demonstrates how a single Rippflow installation and MCP configuration (`rippflow mcp serve`) enables developers and AI coding agents to author, validate, locally execute, differentially compare, and export workflows across **native Rippflow**, **AWS Step Functions Standard**, and **Temporal TypeScript** without duplicating workflow graphs or locking customer runtime artifacts to Rippflow Cloud.

## Projects Included

1. [`01-cross-provider-customer-onboarding/`](./01-cross-provider-customer-onboarding) — **Mode A Portable Workflow:**
   - Single canonical `workflow.yaml` + shared Python handler (`handlers/onboarding_handler.py`) + target-specific binding files (`bindings/step-functions.yaml`, `bindings/temporal.yaml`, `bindings/rippflow-cloud.yaml`).
   - Supports native local execution, Step Functions target-aware local execution & CloudFormation/OIDC CI export, Temporal TypeScript compilation & real local dev-server execution with `Worker.runReplayHistory`, and cross-provider differential parity (`rippflow providers parity`).
2. [`02-native-temporal-typescript-order/`](./02-native-temporal-typescript-order) — **Mode B Existing Native Temporal TypeScript Application:**
   - Standard `@temporalio/*` TypeScript project (`package.json`, `src/workflows.ts`, `src/activities.ts`, `src/worker.ts`, `src/client.ts`) opened, statically discovered, locally executed, and additively augmented with Docker, ECS Fargate CloudFormation, and OIDC CI/CD **without** reverse-compiling into `workflow.yaml`.
   - For native Amazon States Language (`*.asl.json`) Mode B examples, see [`../portable-step-functions/09-native-asl-progressive-portability/`](../portable-step-functions/09-native-asl-progressive-portability).
3. [`03-fail-closed-global-pacing/`](./03-fail-closed-global-pacing) — **Fail-Closed Unsupported Capability Guard:**
   - Uses Rippflow's distributed `controls.pacing` (`requestsPerSecond`, `burst`). Validates natively for Rippflow, and fails closed with exact source-level diagnostics (`SFN_GLOBAL_PACING_UNSUPPORTED` on Step Functions and `TEMPORAL_PACING_UNSUPPORTED` on Temporal) rather than silently discarding pacing guarantees.
4. [`04-wasm-handler-portability-onboarding/`](./04-wasm-handler-portability-onboarding) — **Agent-Assisted WASI 0.2 WASM Handler Portability:**
   - Reuses the unmodified WASI 0.2 (`rippflow:handler@1.0.0`) `local_parity_handlers.wasm` artifact across native Rippflow (`ORIGINAL_HANDLER_EXECUTED`), AWS Lambda hosting adapters (`ADAPTED_HANDLER_EXECUTED`), and Temporal TypeScript Activity wrappers (`ADAPTED_HANDLER_EXECUTED`), verified against independent `fixtures.json` scenarios with anti-false-positive parity and `UNRESOLVED_PLACEHOLDER_HANDLER_BLOCKED` production gates.

## Quick Verification

```bash
# 1. Run the self-contained example verification suite
python3 -m unittest discover -s examples/portable-deployment-providers -p 'test_*.py' -v

# 2. Discover installed providers & offline provider documentation
export RIPPFLOW_ENABLE_DEPLOYMENT_PROVIDERS=1
rippflow providers list --json
rippflow providers docs step-functions --topic compatibility
rippflow providers docs temporal --topic history-replay

# 3. Validate & run cross-provider differential parity on 01-cross-provider-customer-onboarding
cd examples/portable-deployment-providers/01-cross-provider-customer-onboarding
rippflow validate workflow.yaml --target step-functions --bindings bindings/step-functions.yaml
rippflow validate workflow.yaml --target temporal --bindings bindings/temporal.yaml
rippflow providers parity workflow.yaml --handlers handlers.json --input input.json --json

# 4. Inspect existing native Mode B Temporal TypeScript app without conversion
cd ../02-native-temporal-typescript-order
rippflow validate . --target temporal --json
```

## Agent-First MCP Prompt

With Rippflow registered in Claude Code, Codex, Gemini CLI, or Antigravity (`rippflow mcp setup --client all`), ask your agent:

> *"Discover Rippflow's installed deployment providers, read their offline documentation, validate and run `01-cross-provider-customer-onboarding` across native Rippflow, Temporal, and Step Functions, and explain what deploying or migrating each target involves."*
