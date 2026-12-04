# Reference Application 01 — Autonomous Software Engineering Agent

A WASM-first Rippflow enterprise reference application demonstrating an autonomous, bounded, human-governed software engineering workflow over a synthetic Meridian Scientific Python repository (`meridian-calibrator`, task `ENG-4021`).

All workflow-owned orchestration logic compiles to a single portable **WASI 0.2 Component Model** artifact (`dist/handler.wasm`, Rust `wasm32-wasip2`, 182 KiB) targeting the frozen `rippflow:handler@1.0.0` (`world rippflow-handler`) contract under strict `wasm-micro` sandbox caps.

---

## Architecture & Security Boundaries

```mermaid
flowchart LR
    A[analyze-and-plan<br/>WASM wasm-micro] --> B[generate-and-patch<br/>WASM wasm-micro]
    B --> C[execute-tests-and-verify<br/>WASM wasm-micro]
    C -- "outcome: rework (max_loops: 3)" --> B
    C -- "outcome: completed" --> D[generate-code-review<br/>WASM wasm-micro]
    D --> E[human-approval-gate<br/>async_tool · HMAC callback]
    E -- "COMPLETED (approved)" --> F[finalize-after-approval<br/>WASM wasm-micro · terminal]
    E -. "FAILED (rejected/cancelled)" .-> X[Terminated · No Package]
```

### Strict `wasm-micro` Isolation
- **Artifact:** `dist/handler.wasm` (`182,493` bytes), pinned in `handlers.json` via `wasmSha256: 5c94359e57f4a6127a16af8f75d89badb321119b75d0552ffc2cc81c591475be`.
- **Hard Sandbox Limits:** 32 MiB linear memory, 50M fuel, 5,000 ms timeout, 64 host calls, 256 KiB I/O, **max 4 outbound HTTP calls per invocation** (each phase issues strictly 1–3 calls), 64 KiB request / 256 KiB response body, 3,000 ms HTTP timeout, **0 filesystem preopens**, **0 env vars**.
- **Authorized Host Capability Broker (`rf-broker`):** Every external interaction (repository inspection, patching, test execution, LLM invocation, atomic budget ledger, artifact persistence, approval status) flows exclusively through `rippflow:handler/host@1.0.0::http-invoke` to `127.0.0.1` (`allowedHosts: ["127.0.0.1"]`).
- **Authorized Tool Boundary:** The host broker isolates a copy of the synthetic `meridian-calibrator` repository per run and enforces fail-closed HTTP 403 `UNAUTHORIZED_TOOL_OPERATION` on:
  - path traversal or absolute paths on inspection (e.g., `../../etc/passwd`),
  - patch writes outside `src/` or `tests/` (e.g., `README.md`),
  - non-allowlisted test commands (only `python_unittest` is permitted).
- **Authenticated Human Approval Gate (`type: async_tool`):** `human-approval-gate` suspends with `workerCapacityReleased: true` until an external reviewer posts an approval decision. `scripts/approval_gate_adapter.py` is a thin local callback bridge (zero business logic) that delivers Rippflow's scoped HMAC-authenticated `AsyncCallbackPayload` (`rfacb_v1_*`, never logged or exposed in reports).

---

## Files

| Path | Purpose |
|---|---|
| `guest/` | Rust `wasm32-wasip2` guest crate (`wit/rippflow-handler-1.0.0.wit`, `src/lib.rs`, native unit tests) |
| `dist/handler.wasm` | Compiled & validated WASI 0.2 component artifact (`182,493` bytes) |
| `workflow.yaml` / `workflow.json` | Primary Studio-compatible workflow with declarative `controls:`, `rerun_phase` rework loop, and `async_tool` approval gate |
| `workflow.edge.json` | Embedded Edge DAG variant (no `controls`/`rerun_phase`/`async_tool`) for SQLite WAL crash-recovery (`edge run/recover --db`) |
| `handlers.json` | Pinned `wasmSha256`, strict `wasm-micro` capability grants, and external `async_tool` launcher binding |
| `scripts/approval_gate_adapter.py` | Local `async_tool` callback bridge for `human-approval-gate` |
| `tests/run_scenarios.py` | Complete validation + 9-scenario end-to-end, failure-injection, crash-recovery & `rf-cert-harness` verification suite |
| `benchmark.json` | Measured local & Edge latencies, Wasmtime compile latency, hardware specs |
| `cloud-deployment.md` | Cloud IAM role connection & staged deployment specification |

---

## Workflow Stages & Wire Contracts

1. **`analyze-and-plan` (`swe-agent-wasm`):**
   - `POST /v1/swe/inspect` (inspects `task.json`, `src/calibrator.py`, `tests/test_calibrator.py`; 403 -> non-retryable `UNAUTHORIZED_TOOL_OPERATION`).
   - `POST /v1/llm/invoke` (`taskDomain: "swe_plan"`, durable `idempotencyKey: "{runId}:swe-plan"` so crash recovery hits the provider idempotency cache without repeating a completed LLM call).
2. **`generate-and-patch` (`swe-agent-wasm`):**
   - Uses `iteration = ctx.metadata.loop_count`.
   - `POST /v1/llm/invoke` (`taskDomain: "swe_patch"`, `idempotencyKey: "{runId}:swe-patch:{iteration}"`, passing `simulatePartialFirstAttempt` and `priorTestFailure`). Maps HTTP 402 -> permanent `BUDGET_EXHAUSTED`, HTTP 429 -> retryable `LLM_RATE_LIMITED` (with `retryAfterMs`).
   - `POST /v1/swe/apply-patch` (403 -> permanent `UNAUTHORIZED_TOOL_OPERATION`).
3. **`execute-tests-and-verify` (`swe-agent-wasm`):**
   - `POST /v1/swe/run-tests` (`tool: testTool`, default `"python_unittest"`).
   - Returns outcome `"rework"` on test failure (triggering `rerun_phase: generate-and-patch`, `max_loops: 3` with `priorTestFailure`), or `"completed"` when all tests pass.
4. **`generate-code-review` (`swe-agent-wasm`):**
   - `POST /v1/llm/invoke` (`taskDomain: "swe_review"`, `idempotencyKey: "{runId}:swe-review"`).
   - `POST /v1/artifacts/write-json` -> writes `swe-review-draft.json`.
5. **`human-approval-gate` (`swe-approval-gate`, `type: async_tool`):**
   - Suspends execution (`async_tool_suspended`, `workerCapacityReleased: true`) awaiting an authenticated `scoped_token_hmac` callback.
   - Approves via `status: "COMPLETED"` or fails closed via `status: "FAILED"` (`APPROVAL_CANCELLED` / `APPROVAL_REJECTED`).
6. **`finalize-after-approval` (`swe-agent-wasm`, `terminal: true`):**
   - `GET /v1/approvals/status?gateId={approvalGateId}` -> cross-checks broker record and callback approval; fails closed with `APPROVAL_REQUIRED` or `APPROVAL_REJECTED`.
   - `POST /v1/artifacts/write-json` -> writes `swe-final-package.json` verified independently by `rf-cert-harness verify-swe`.

---

## Operator / Developer Journey

### 1. Build, Unit-Test & Validate the WASM Component

```bash
cd ai/software-engineering-agent/guest
cargo test
rippflow wasm build --out ../dist/handler.wasm --json
cd ..
rippflow wasm validate dist/handler.wasm --json
```

### 2. Validate Workflows, Declarative Controls Policy & Handler Manifest

```bash
cd ai/software-engineering-agent
rippflow validate workflow.yaml --json
rippflow validate workflow.json --json
rippflow controls validate workflow.yaml --json
rippflow controls evaluate --dry-run workflow.yaml --json
rippflow edge validate --workflow-def workflow.edge.json --handlers handlers.json --json
rippflow doctor --handlers handlers.json
```

### 3. Run the Full 9-Scenario Certification & Failure-Injection Suite (Default Mock Mode)

```bash
python3 ai/software-engineering-agent/tests/run_scenarios.py
# Or from repository root:
scripts/rf-examples run software-engineering-agent
scripts/rf-examples run software-engineering-agent --representative
```

### 4. Run with a real model

Mock mode is strictly the default and never auto-switches when credentials exist. To run the isolated synthetic `meridian-calibrator` task (`ENG-4021`) with a real LLM — retaining the isolated repo tool boundary, `python3 -m unittest` verification, and authenticated HMAC `human-approval-gate` — pass `--mode live` from the repository root:

```bash
# Google Gemini (verified PASS end-to-end: swe_plan -> swe_patch -> unittest -> swe_review -> HMAC approval)
# Requires GEMINI_API_KEY or GOOGLE_GEMINI_API_KEY
scripts/rf-examples run software-engineering-agent --mode live \
  --provider gemini --model gemini-2.5-flash-lite \
  --max-requests 5 --max-retries 1 --max-output-tokens 640 --max-spend-usd 0.25

# AWS Bedrock (not yet exercised end-to-end on this app; requires active AWS SSO profile)
scripts/rf-examples run software-engineering-agent --mode live \
  --provider bedrock --model us.amazon.nova-micro-v1:0 \
  --aws-profile <your-sso-profile> --aws-region us-east-1 \
  --max-requests 5 --max-retries 1 --max-output-tokens 640 --max-spend-usd 0.25
```

- **Provider latency note (`wasm-micro` 3,000 ms outbound HTTP cap):** Full-file code generation (`swe_patch`) must finish within `--live-http-timeout-ms` (<= 2,900 ms inside `wasm-micro`'s 3 s outbound cap). `gemini-2.5-flash-lite` completed all 3 phases (`868 ms` / `841 ms` / `712 ms`) and passed `rf-cert-harness verify-swe`. `openai:gpt-4o-mini` completed `swe_plan` (`1,685 ms`) but timed out on `swe_patch` (> `2,850 ms`), triggering `LLM_TIMEOUT_UNKNOWN_OUTCOME` and halting blind retries cleanly.
- **Expected startup output:** prints sanitized `Mode: LIVE`, target model, `Credential Source`, and limits; suspends at `human-approval-gate`, resumes after approval, and reports `independentUnittestAndVerifySwePassed: true` with `costMeasurement: "unknown"`.
- **Return to mock mode:** omit `--mode live` (or pass `--mode mock --representative`).
- **Troubleshooting:** `LIVE_LLM_MISSING_CREDENTIALS` indicates missing API key/SSO session; `LIVE_MODEL_ACCESS_ERROR` indicates unavailable model; `LLM_TIMEOUT_UNKNOWN_OUTCOME` halts retries conservatively when a model exceeds `wasm-micro`'s 3 s outbound HTTP timeout.

---

## Certified Demonstration Scenarios (9/9 PASS)

All 9 scenarios execute against the real `rippflow` CLI, Wasmtime `49.0.7` (`wasm-micro`), SQLite WAL checkpoints, `local_async` HMAC callback ingress, `rf-broker`, and independent `rf-cert-harness verify-swe` (using isolated `/tmp` scratch directories and synthetic Meridian Scientific data only):

| # | Scenario | Verified Invariant |
|---|---|---|
| 1 | Happy path + human approval | Suspends at `human-approval-gate` (`workerCapacityReleased: true`), zero leaked `rfacb_v1_` tokens, passes independent `python3 -m unittest` & `rf-cert-harness verify-swe` |
| 2 | Test failure + self-correction | `simulatePartialFirstAttempt: true` fails `test_clamps_non_negative` on `loop=0` (`rework`), adds `max(0.0, ...)` clamp on `loop=1` (`completed`), passes `verify-swe` |
| 3 | LLM HTTP 429 rate limiting | Injected `Http429RateLimit` fires on hit 1 of `swe_patch`, Rippflow schedules retry cleanly, budget reservation released & reconciled cleanly, passes `verify-swe` |
| 4 | Hard budget exhaustion | Tight ceiling (250 µUSD) admits `swe_plan` (72 µUSD committed), denies `swe_patch` with permanent `BUDGET_EXHAUSTED`, zero ceiling overshoot, no final package |
| 5 | Worker crash after LLM call | `edge run --db` terminates after `swe_plan` succeeds & before SQLite commit; `edge recover --db` hits `totalIdempotencyCacheHits: 1` (`swe_plan` fresh calls == 1), passes `verify-swe` |
| 6 | Runtime restart during approval wait | `edge run --db` durably checkpoints 4 phases and stops with `APPROVAL_REQUIRED`; after approval arrives, `edge recover --db` restores all 4 checkpoints (0 repeated LLM calls) and finalizes |
| 7 | Duplicate approval callbacks | Deduplicated at `rf-broker` (`duplicateCallback: true`) AND Rippflow `local_async` ingress (exact duplicate -> 200 `duplicate: true`, mutated replay -> 409 `CALLBACK_REPLAY_CONFLICT`, forged token -> 403 `ASYNC_CALLBACK_UNAUTHORIZED`); `finalize-after-approval` runs strictly once |
| 8 | Explicit cancellation | Both `decision: "cancelled"` (`APPROVAL_CANCELLED`) and live `SIGTERM` during `async_tool_suspended` (`status: "cancelled"`, rc 130) terminate cleanly with zero final package |
| 9 | Unauthorized tool rejection | `rm_rf_shell`, `../../etc/passwd`, and patching `README.md` outside `src/`/`tests/` all fail closed with HTTP 403 `UNAUTHORIZED_TOOL_OPERATION` (`rejectedOperations: 3`) |
