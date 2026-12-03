# Cloud Deployment Architecture — Autonomous Software Engineering Agent

This document specifies how Reference Application 01 (`ai/software-engineering-agent`) transitions from certified local & edge execution to Rippflow Cloud without changing the portable `dist/handler.wasm` (`rippflow:handler@1.0.0`) guest component.

## Staged Execution Readiness (Honest Status)

| Execution Target | Status | Notes |
|---|---|---|
| Local WASM Execution (`rippflow run` / `dev`) | **Certified** | Embedded Wasmtime `49.0.7`, `wasm-micro` caps, `rerun_phase` loop, authenticated `scoped_token_hmac` `async_tool` callback ingress. |
| Native Edge / Device SQLite (`rippflow edge run/recover --db`) | **Certified** | Durable SQLite WAL checkpoints across crashes, `ownership_epoch` fencing, zero repeated LLM calls on recovery. |
| Rippflow Cloud Managed WASM Runtime | **Staged / Pending Controller WASM Runtime v1** | Same `dist/handler.wasm` artifact & `workflow.yaml` `controls:` contract; do not deploy live cloud infra during local certification. |

## Security & Credential Isolation Invariants

1. **Zero AWS Credentials in WASM Guest Memory:**
   - The `swe-agent-wasm` guest has **0 filesystem preopens** and **0 environment variables**.
   - It never receives `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, or an assumed Lambda IAM execution role.
   - Artifact storage in Cloud uses a customer-owned IAM role connection reference (`StorageConnectionRef::AwsIamRoleConnection` with an opaque `connectionId`, `bucket`, `prefix`, and `region`) resolved exclusively by the trusted Rippflow host capability broker.
2. **Host-Authorized Outbound HTTP Capability (`wasmCapabilities.httpOutbound`):**
   - Local development restricts egress to loopback (`allowedHosts: ["127.0.0.1"]`, `allowLoopbackForLocalDev: true`).
   - Production Cloud manifests replace loopback with HTTPS-only internal capability broker endpoints:
     ```json
     "wasmCapabilities": {
       "httpOutbound": {
         "enabled": true,
         "allowedHosts": ["swe-broker.internal.meridian.example"],
         "allowedPorts": [443],
         "requireHttps": true,
         "allowLoopbackForLocalDev": false
       },
       "contextMutations": { "enabled": false },
       "allowAsyncContinuation": false
     }
     ```
   - Requests from the guest can opt into host-side `X-Rippflow-Auth` cryptographic request signing (`sign-rippflow-auth: true`) without ever exposing signing keys to guest linear memory.
3. **Isolated Code-Execution Boundary:**
   - Untrusted code patching and test execution (`python3 -m unittest`) NEVER run inside the WASM orchestrator or the control plane.
   - In Cloud, `/v1/swe/*` routes terminate at an ephemeral isolated sandbox worker pool (e.g., Firecracker microVM / ECS Fargate task with read-only base image, strict tool allowlist `["python_unittest"]`, and path confinement to `src/` and `tests/`).

## Declarative `controls:` & Authenticated Human Approval Gate in Cloud

`workflow.yaml` already pins Rippflow's declarative `controls:` policy (`policyDigest: rfpol_v1_5fcec15bda42aa8a9509eefe93d5a43354ca6da973a85c40742776ccbb1a193a`), validated offline with `rippflow controls validate workflow.yaml --json`:

- **Limits:** `maxIterations: 4`, `maxPhaseExecutions: 16`, `maxToolCalls: 12`, `maxExternalRequests: 24`, `maxDuration: 15m`, `maxRetries: 3`, `violation: terminate`.
- **Budgets:** Hard ceilings on `model_cost` (`$0.50` total, `$0.10` max exposure per operation) and `tokens_output` (`50,000` tokens). Locally, atomic budget reservation/reconciliation is enforced by the application-level `rf-broker` ledger (`AtomicBudgetLedger`); in Rippflow Cloud, the Controller evaluates the same declarative `controls.budgets` rules alongside provider-side spend accounting.
- **Human Approval Gate (`human-approval-gate`):**
  - Uses `type: async_tool` with `callback: { required: true, authenticated: true, timeout: 60s, authMode: scoped_token_hmac }`.
  - In Cloud, replace `scripts/approval_gate_adapter.py` with an HTTPS webhook / Step-less external approval UI that receives `AsyncToolRequest`, displays `swe-review-draft.json` to an authorized reviewer, and posts `AsyncCallbackPayload` back to Rippflow's authenticated callback ingress (supporting `scoped_token_hmac` or `verified_iam` with `allowedPrincipalArn`).
  - Rippflow's callback coordinator enforces single-settlement idempotency (`200 duplicate: true` on exact retry, `409 CALLBACK_REPLAY_CONFLICT` on mutated replay, `403 ASYNC_CALLBACK_UNAUTHORIZED` on forged/expired tokens), and `finalize-after-approval` re-verifies the approval record fail-closed before publishing `swe-final-package.json`.

## Live LLM Provider Safety Gate

- Local development and CI ALWAYS run in `deterministic_mock` mode (zero paid API keys).
- Enabling an OpenAI-compatible live provider endpoint requires explicit opt-in environment variables on the trusted host broker (`RIPPFLOW_EXAMPLES_ALLOW_LIVE_LLM=1` AND `RIPPFLOW_EXAMPLES_MAX_SPEND_USD=<positive_cap>`) and never exposes provider API keys to WASM guest code.
