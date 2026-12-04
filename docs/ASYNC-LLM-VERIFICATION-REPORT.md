# External `async_tool` (`llm_inference`) Worker Verification Report

- **Date:** 2026-12-04
- **Pinned Companion Revisions:** `bookcicle/rippflow-core@989aa0f9c4eeef4c41b0224bd7b2aabbff5e1c0b`, `bookcicle/rippflow-cli@471d20536303ad6bf72dc6088f8112d7cc2049a1`
- **Sanitized Machine-Readable Evidence:** [`certification/async-llm-live-evidence.json`](../certification/async-llm-live-evidence.json)
- **Contract Specification:** [`docs/ASYNC-LLM-WORKER-CONTRACT.md`](ASYNC-LLM-WORKER-CONTRACT.md)

---

## 1. Unit & Deterministic Mock-Worker CI Verification (`0` Live Requests)

| Verification Suite | Scope | Result | Live Calls |
|---|---|---|---|
| `cargo test --locked --workspace` | All 7 WASM guest crates + `llmResult` fail-closed schema validation | **PASS** (100%) | 0 |
| `cargo test --locked --manifest-path shared/Cargo.toml` | 19 tests incl. 9 `llm-providers` tests (per-attempt budget reservation, 5xx non-retryable unknown-outcome halt, pre-acceptance 429 retry respecting `--max-requests`) | **19 / 19 PASS** | 0 |
| `scripts/rf-examples validate` | All 7 apps (`workflow.yaml`, `workflow.json`, `handlers.json`, `handlers.local-live.json`, `controls validate`, `doctor`, `wasm validate`, pinned `wasmSha256`) | **7 / 7 VALID** | 0 |
| `scripts/test_async_llm_worker.py` | 10 deterministic mock-worker scenarios (with real credentials present in shell): all 5 AI apps' canonical `workflow.yaml`, bundled zero-config mock ignoring `RF_LLM_WORKER_URL`, fail-closed `handlers.local-live.json`, `403 ASYNC_CALLBACK_UNAUTHORIZED`, `200 duplicate:true`, `409 CALLBACK_REPLAY_CONFLICT`, timeout + late callback rejection, restart recovery across persistent worker SQLite (`providerSubmissions == 1`, `deduplicatedFromDurableStore == true`), upstream 5xx halt without retry, explicit job cancellation, and Edge/Cloud target capability gating | **10 / 10 PASS** | 0 |
| `scripts/rf-examples smoke` | All 7 reference apps end-to-end & failure-injection suites (76 scenarios + `rf-cert-harness` verifiers) | **7 / 7 PASS (76/76)** | 0 |

---

## 2. Bounded Live External-Worker Inference Matrix (`11 / 30` Session Requests Used)

- **Hard session ceiling:** `<= 30` live inference requests (`10` matrix requests across all 8 verified runs + `1` initial Bedrock run prior to telemetry key fix = **`11 / 30`** total, `0` retries, `0` failures, `0` timeouts).
- **Zero workflow or WASM guest edits:** Every run executed the app's ONE canonical `workflow.yaml` with `handlers.local-live.json` (`RF_LLM_BINDING_MODE=external_worker`). Switching mock -> Bedrock -> Gemini -> OpenAI changed ONLY the `rf-llm-worker` binding.
- **Cost & token accounting:** Provider-reported token counts (`usageSource: "provider_reported"`); `costMeasurement: "unknown"` (`billedCostUsd: null`); `--estimated-spend-guardrail-usd` explicitly labeled as an estimated uniform reference rate rather than a verified dollar billing cap.
- **Zero secret leakage:** Automated regex scan verified zero API keys (`sk-*`, `AIza*`), zero AWS credentials/account IDs, and zero `rfacb_v1_*` callback tokens in all reports, logs, and SQLite DBs.

| # | App & Case | Provider & Model | Worker Mode | Workflow / Binding | Result | Live Req | `callbackWaitMs` | Inference Latency | Provider Tokens | Key Verified Invariants |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | `model-evaluation` (`EVAL-EXT-01`) | AWS Bedrock `us.amazon.nova-micro-v1:0` (`bookcicle-admin`, `us-east-1`) | Managed `rf-llm-worker` | `workflow.yaml` + `handlers.local-live.json` | **PASS** | 1 | `1,373 ms` | `735 ms` | `113` (`85 in / 28 out`) | `qualityScore: 1.0`, `scorer_ts.wasm`, `liveProviderResultsIncluded: true`, `workerCapacityReleased: true` |
| 2 | `model-evaluation` (`EVAL-EXT-01`) | Google Gemini `gemini-2.5-flash-lite` | Managed `rf-llm-worker` | Same `workflow.yaml`, WASM & input (`models: ["async:primary"]`) | **PASS** | 1 | `451 ms` | `455 ms` | `124` (`83 in / 41 out`) | `qualityScore: 1.0`, `scorer_ts.wasm`, zero workflow/guest/input changes vs Bedrock |
| 3 | `model-evaluation` (`EVAL-EXT-01`) | OpenAI `gpt-4o-mini` | Managed `rf-llm-worker` | Same `workflow.yaml`, WASM & input (`models: ["async:primary"]`) | **PASS** | 1 | `1,918 ms` | `1,921 ms` | `122` (`88 in / 34 out`) | `qualityScore: 1.0`, `scorer_ts.wasm`, zero workflow/guest/input changes vs Bedrock/Gemini |
| 4 | **`software-engineering-agent` (`ENG-4021`)** | **OpenAI `gpt-4o-mini`** *(previously timed out inline > 2,850 ms)* | Managed `rf-llm-worker` (`--upstream-timeout-ms 45000`) | `workflow.yaml` + `handlers.local-live.json` | **PASS** | 3 | `1,973 ms` (`plan`), **`3,353 ms` (`patch`)**, `1,707 ms` (`review`), `69 ms` (`approval`) | `1,977 ms` / **`3,356 ms`** / `1,711 ms` | `1,751` (`1,439 in / 312 out`) | **Unblocked `swe_patch` > 3,000 ms without weakening `wasm-micro`!** `4` async suspensions (`allWorkerCapacityReleased: true`), `python3 -m unittest` PASS, HMAC human approval enforced, `verify-swe` PASS |
| 5 | `insurance-claims` (`CLM-2026-00001`) | Google Gemini `gemini-2.5-flash-lite` | **Independent pre-started `rf-llm-worker` (`--worker-url`)** | `workflow.yaml` + `handlers.local-live.json` | **PASS** | 1 | `604 ms` (`extract`), `25 ms` (`adjuster`) | `552 ms` | `205` (`153 in / 52 out`) | Independent worker process verified; `policy_ts.wasm` authoritative (`4,125,000` cents), `llmMadeBindingDecision: false`, `verify-claims` PASS |
| 6 | `equipment-diagnostics` (`MS-DEV-00001` offline control) | Bedrock configured (`--control-offline`) | Managed `rf-llm-worker` | `workflow.yaml` + `handlers.local-live.json` | **PASS** | **0** | none (`0` dispatches) | `0 ms` | `0` | `local-threshold-triage --(local_resolved)--> verify-and-publish` skipped `llm-diagnose` completely (`0` worker submits, `verify-diagnostics` PASS) |
| 7 | `equipment-diagnostics` (`MS-DEV-00002` cloud-assisted) | AWS Bedrock `us.amazon.nova-micro-v1:0` | Managed `rf-llm-worker` | `workflow.yaml` + `handlers.local-live.json` | **PASS** | 1 | `1,026 ms` | `1,029 ms` | `380` (`245 in / 135 out`) | `cloudAnalysisUsed: true`, `advisoryOnly: true`, `autonomousActuationAttempted: false`, `verify-diagnostics` PASS |
| 8 | `software-supply-chain-security` (`CVE-2026-9001`, synthetic fixture) | AWS Bedrock primary (`us.amazon.nova-micro-v1:0`) + Google Gemini distinct reviewer (`gemini-2.5-flash-lite`) | Managed `rf-llm-worker` | `workflow.yaml` + `handlers.local-live.json` | **PASS** | 2 | `1,199 ms` (`investigate`), `618 ms` (`review`) | `1,202 ms` / `621 ms` | `1,148` (`845 in / 303 out`) | `reviewerModel: "gemini-2.5-flash-lite"`, `overrideDeterministicVersionMatch: false`, `realEmailSent: false`, `realRepoMutationsEnabled: false`, `verify-supply-chain` PASS |

---

## 3. Target Capability Matrix & Unverified Boundaries

| Target | Mode | Status | Diagnostic / Notes |
|---|---|---|---|
| **Local (`--target local`)** | `mock` (default) | **VERIFIED PASS** | Bundled deterministic worker or `RF_MOCK_LLM_WORKER_URL`; credentials stripped; `0` provider calls. |
| **Local (`--target local`)** | `live` (explicit) | **VERIFIED PASS** | Independent `rf-llm-worker --mode live` (`--worker-url` or managed); authenticated `scoped_token_hmac` callbacks; `workerCapacityReleased: true`. |
| **Edge (`--target edge`)** | Offline air-gapped (`equipment-diagnostics --control-offline --mode mock`) | **VERIFIED PASS** | Executes `workflow.offline.json` + `handlers.offline.json` via `rippflow edge run --db` (`httpOutbound: false`, `0` network, `0` LLM). |
| **Edge (`--target edge`)** | Canonical `workflow.yaml` (`type: async_tool`) | **UNSUPPORTED (Fail-Closed)** | Pinned `rippflow-core` (`src/edge/executor.rs:260`) rejects `type: async_tool`, `controls:`, and `rerun_phase` -> fails closed with `EDGE_ASYNC_TOOL_UNSUPPORTED`. |
| **Rippflow Cloud (`--target cloud`)** | `external_https` / `aws_lambda` (`Event`) | **UNVERIFIED (Fail-Closed)** | Missing installation capability `wasm-runtime-v1`; `scripts/rf-examples run --target cloud` fails closed with `CLOUD_WASM_RUNTIME_UNVERIFIED`. Binding templates in `bindings/cloud/` require a separately authorized Cloud acceptance run once `wasm-runtime-v1` is available. |
