# Reference Application 07 — Autonomous Software Supply Chain Security & Nightly Maintenance

**Polyglot WASI 0.2 Component Model Reference Application (Rust + TypeScript WASM)** targeting frozen `rippflow:handler@1.0.0` (`world rippflow-handler`) under strict `wasm-micro` sandbox caps.

Monitors the actual pinned `release/wasm` dependency graph across `rippflow-core`, `rippflow-cli`, `rippflow-docs`, and `rippflow-examples`, distinguishing **deployed artifact versions (`deployedVersion`)** from **repository lockfile versions (`repoVersion`)**, performing 100% deterministic triage BEFORE spending any LLM budget, running dual-model independent verification on plausible production vulnerabilities, and delivering strictly event-driven, deduplicated alerts.

---

## Architecture

```text
Live Pinned Worktrees (release/wasm) + Deployed Overlay + 8 Advisory Collector Interfaces (Local Fixtures Default)
          │
          ▼
┌────────────────────────────────────────────────────────────────────────────────────────┐
│ Phase 1: collect-and-normalize   [sc.rust — Rust wasm32-wasip2, root, <= 4 HTTP calls] │
│  • Acquires non-overlapping schedule lease (skips duplicate/overlapping slots)         │
│  • Deduplicates 8 advisory feeds by (CVE, package) preserving all authoritative URLs   │
│  • SemVer range evaluation on deployedVersion & repoVersion (deployed prioritized!)    │
│  • Deterministic 7-class classification BEFORE any LLM call (0 LLM calls on non-prod)  │
│  • Prompt-injection detection & sanitization of untrusted advisory descriptions        │
│  • Historical fingerprint comparison: admits ONLY new/changed prod or UNKNOWN findings │
└──────────────────────────────────────────┬─────────────────────────────────────────────┘
                                           ▼ (parallel per-shard fan-out: slot-0..slot-7)
┌────────────────────────────────────────────────────────────────────────────────────────┐
│ Phase 2: investigate-finding     [sc.rust — Rust wasm32-wasip2, per_shard, <= 4 calls]  │
│  • Non-prod / unchanged / duplicate slots: ZERO LLM calls                              │
│  • Admitted findings: Primary Analyst LLM (mock-alpha:meridian-fast-v1)                │
│                     + Independent Reviewer LLM (mock-beta:meridian-pro-v2)             │
│  • Automatic fallback failover (mock-gamma:meridian-reasoner-v1) on persistent 503     │
│  • Deterministic version matches NEVER overridden by LLMs                              │
│  • Generates 8-point Wasmtime AOT vs Guest update plan for Wasmtime/Cranelift CVEs     │
│  • Atomic budget ledger: 0 overshoot, graceful partial on 402, conservative retention  │
│    on 504 post-submission timeout, idempotency cache hits across SQLite edge recover   │
└──────────────────────────────────────────┬─────────────────────────────────────────────┘
                                           ▼ (fan_in_all)
┌────────────────────────────────────────────────────────────────────────────────────────┐
│ Phase 3: aggregate-and-notify    [sc.reporter_ts — TypeScript WASM, <= 4 HTTP calls]   │
│  • Enforces honest monitoring coverage: failed collector NEVER marked clean            │
│  • Event-driven notification policy: CRITICAL_ESCALATION / PRODUCTION_ALERT /          │
│    MONITORING_FAILURE_ALERT / NO_NOTIFICATION_REQUIRED (0 emails on clean scans!)      │
│  • Durable notification deduplication + retryable 503 delivery recovery                │
│  • Writes machine-readable `supply-chain-report.json`                                  │
└──────────────────────────────────────────┬─────────────────────────────────────────────┘
                                           ▼
┌────────────────────────────────────────────────────────────────────────────────────────┐
│ Phase 4: publish-reports         [sc.reporter_ts — TypeScript WASM, <= 4 HTTP calls]   │
│  • Writes `supply-chain-report.md`, `notification-email.json`,                         │
│    `weekly-trend-summary.json`, and `critical-alert.json` (when critical triggered)    │
└──────────────────────────────────────────┬─────────────────────────────────────────────┘
                                           ▼
┌────────────────────────────────────────────────────────────────────────────────────────┐
│ Phase 5: close-schedule          [sc.rust — Rust wasm32-wasip2, terminal, <= 3 calls]  │
│  • Records final budget snapshot, optional read-only repo inspection probe, and        │
│    completes schedule slot (skipped for duplicate-schedule runs)                       │
└────────────────────────────────────────────────────────────────────────────────────────┘
```

---

## Authoritative Inventory (All 9 Categories) & 8 Advisory Collectors

- [`collectors/build_inventory.py`](collectors/build_inventory.py) extracts 32 pinned components directly from the live `release/wasm` worktrees (`rippflow-core/Cargo.toml` + `Cargo.lock`, `rippflow-cli/Cargo.toml` + `Cargo.lock`, `rippflow-docs/docs/wasm/release-wasm-manifest.json`, `rippflow-examples/shared/Cargo.toml`, `ai/*/guest-ts/package.json`) overlaid with [`fixtures/deployed-metadata-overlay.json`](fixtures/deployed-metadata-overlay.json):
  1. **Wasmtime & WASI:** `wasmtime 49.0.7`, `wasmtime-wasi 49.0.7` (`deployed`, `host_runtime`)
  2. **Cranelift & AOT:** `cranelift-codegen 0.136.7` (`deployed`, `supply_chain_toolchain`, absent from `wasm-runtime-aot-only`)
  3. **Rust Runner:** `tokio 1.54.1`, `rusqlite 0.41.1`, `serde_json 1.0.154`, `sha2 0.11.1`
  4. **HTTP, TLS & Crypto:** `reqwest 0.12.28`, `rustls 0.23.46`, `aws-lc-rs` (**deployed `1.18.2` vs repo `1.19.0`**), `ring 0.17.14`, `hyper 1.12.0`
  5. **Language SDKs & Toolchains:** `rustc 1.96.0`, `wasi-sdk 34.0`, `tinygo 0.44.0`, `swift-6.4.3-wasm-embedded`, `wit-bindgen-cli 0.63.0`, `wasm-tools 1.263.0`
  6. **Embedded Python & JS Runtimes:** `componentize-py 0.25.1`, `@bytecodealliance/componentize-js`
  7. **Experimental & Blocked Toolchains:** `kotlin-wasm-gc 2.4.21` (`experimental`), `dotnet-nativeaot-llvm 10.0.0-rc.1` (`experimental`), `dart-wasm 3.14.2` (`TOOLCHAIN_BLOCKED`)
  8. **AWS Runtime & Infrastructure:** `al2023-lambda-provided` (`versionAmbiguous: true`), `aws-sdk-s3/sqs/dynamodb/lambda`
  9. **Reference App & Dev Dependencies:** `wit-bindgen 0.57.1`, `wasm-guest-common 0.1.0`, `guest:serde_json 1.0.154` (`wasm32-wasip2`), `proptest 1.12.0` (`development_only`)
- [`collectors/advisory_collectors.py`](collectors/advisory_collectors.py) implements all 8 authorized sources (`github_security_advisories`, `osv`, `nvd_cve`, `cisa_kev`, `upstream_security_advisories`, `upstream_release_notes`, `repo_audit_tools`, `compiler_sdk_announcements`), strictly defaulting to local synthetic fixtures in [`fixtures/`](fixtures/) with zero external network calls.

---

## Strict `wasm-micro` Security & Governance Invariants

- **Pinned Component Artifacts (`handlers.json`, `handlers.local-live.json`, & `certification/certified-wasm-digests.json`):**
  - `sc.rust` -> `dist/supply_chain_rust.wasm` (`395,752` bytes, bit-reproducible SHA-256 `27ae3eb12c6a95ac717cb96499c13a92645b09f9de88133ebdae91b2fb816152`)
  - `sc.reporter_ts` -> `dist/reporter_ts.wasm` (TypeScript `@bytecodealliance/componentize-js` with `disableFeatures: ['http', 'fetch-event']`; certified source+WIT+lockfile bundle SHA-256 `46ae054bdaa162ace5bbbb76fde199955df94de4e859c03591dace0feb008976`, `package-lock.json` SHA-256 `e99a6dbf5a1deef828d4a7a21a24fe10192747e441918bd493c7a19e082aa0f5`)
  - `llm_inference` -> canonical [`workflow.yaml`](workflow.yaml) routes admitted findings through `prepare-investigation` -> `llm-investigate` (`type: async_tool`, `tool: llm_inference`, `role: primary`) -> `prepare-review` -> `llm-review` (`type: async_tool`, `tool: llm_inference`, `role: reviewer`) -> `record-finding` (validates distinct reviewer model + lease-fenced upsert). Non-prod/unchanged/duplicate shards emit `deterministic_done` and skip both `llm_inference` phases completely (`0` LLM calls). Legacy inline-broker [`workflow.json`](workflow.json) is preserved for embedded Edge SQLite and 18-scenario fault-injection parity.
- **Hard Limits Enforced Every Invocation:** 32 MiB linear memory, 50M fuel, 5,000 ms timeout, 64 host calls, 256 KiB payload caps, <= 4 external HTTP calls (`127.0.0.1` allowlist only), 0 filesystem preopens, 0 env vars.
- **Deterministic Authority & Fail-Closed Governance:**
  - LLMs NEVER override deterministic SemVer matching (`overrideDeterministicVersionMatch === false`).
  - Schedule lease ownership and heartbeat renewal are bound to the owning execution (`owner_execution_id` = `ctx.metadata.execution_id`), so a second execution arriving during an active unexpired scan—even with the exact same `scheduleSlotId` and `runId`—is rejected (`DUPLICATE_SCHEDULE_SLOT_RUNNING`) and cannot share the lease. Every lease-owned mutation (`findings/upsert`, `notify`, `reports/publish`, and `schedule/complete`) requires non-empty `(scheduleSlotId, runId, executionId, leaseEpoch)` and validates active, **unexpired** lease ownership against the authoritative broker wall clock inside the same `BEGIN IMMEDIATE` SQLite transaction so missing, unauthorized, expired (including prior to reclaim), or reclaimed/stale leases fail closed (`HTTP 409 LEASE_FENCED_OUT`) without altering `sc_findings`, `sc_notifications`, archived/published reports, or `sc_scan_runs`. Only unexpired heartbeats from the owning execution preserve `leaseEpoch`; reacquiring an expired lease (even with the same `runId`) always issues a strictly higher `leaseEpoch` so the prior epoch stays permanently fenced.
  - Active lease owners archive under `sc-runs/<runId>/` and promote published top-level reports atomically via `/v1/supply-chain/reports/publish`. Skipped duplicate/overlapping scans write ONLY under delivery-scoped `sc-skips/<runId>/<executionId>/` (so even replaying the exact original `runId` preserves both published and archived reports byte-for-byte), and direct un-fenced writes to published reports or `sc-runs/` archives via `/v1/artifacts/write-json` fail closed (`HTTP 409 LEASE_FENCED_OUT`).
  - `ACCEPTED_RISK` transitions fail closed (`HTTP 403 UNAUTHORIZED_RISK_ACCEPTANCE`) without an explicit human approver.
  - Repository inspection during monitoring is strictly read-only (`HTTP 403 READ_ONLY_REPO_VIOLATION` on mutating modes).
  - Optional remediation lives in the separate human-gated [`workflow.remediation.yaml`](workflow.remediation.yaml) (`controls.gates`), which fails closed without explicit human authorization (`HTTP 403 UNAUTHORIZED_REMEDIATION`) and unconditionally forbids `auto_merge`, `merge_main`, `production_deploy`, and `release_promotion`.

---

## Build, Validate & Run All 18 Certification Scenarios

```bash
# 1. Build & test Rust WASM guest (wasm32-wasip2)
(cd guest-rust && cargo test && cargo build --target wasm32-wasip2 --release \
  && cp target/wasm32-wasip2/release/supply_chain_rust_guest.wasm ../dist/supply_chain_rust.wasm)

# 2. Build & test TypeScript WASM guest (Node 24 + componentize-js)
(cd guest-ts && npm ci && npm test && npm run build)

# 3. Validate workflows, controls, handlers, Edge config & WASM components
RIPPFLOW=../../../rippflow-cli/target/release/rippflow
$RIPPFLOW validate workflow.yaml --json
$RIPPFLOW validate workflow.json --json
$RIPPFLOW validate workflow.remediation.yaml --json
$RIPPFLOW controls validate workflow.yaml --json
$RIPPFLOW controls validate workflow.remediation.yaml --json
$RIPPFLOW doctor --handlers handlers.json
$RIPPFLOW edge validate --workflow-def workflow.json --handlers handlers.json --json
$RIPPFLOW wasm validate dist/supply_chain_rust.wasm --json
$RIPPFLOW wasm validate dist/reporter_ts.wasm --json

# 4. Run the complete 18-scenario certification + failure-injection + rf-cert-harness suite (Default Mock Mode)
python3 tests/run_scenarios.py
# Or from repository root:
scripts/rf-examples run software-supply-chain-security
scripts/rf-examples run software-supply-chain-security --representative
```

### Run with a real model

Mock mode is strictly the default (`handlers.json`, `0` outbound provider calls even when credentials exist). Live mode runs canonical [`workflow.yaml`](workflow.yaml) with [`handlers.local-live.json`](handlers.local-live.json) + `rf-llm-worker` on a **single synthetic scan** (`fixtures/advisories-patch-update.json`, 1 admitted finding = 2 external `llm_inference` callbacks: `role: primary` + `role: reviewer`) with **live scheduling disabled**, **real email delivery disabled** (`realEmailDeliveryEnabled: false`), **repository mutations disabled** (`realRepoMutationsEnabled: false`), and **remediation disabled**. Because App 07 enforces independent dual-model verification, live mode requires **distinct** primary and reviewer models (failing closed with `DISTINCT_REVIEWER_MODEL_REQUIRED` if identical or omitted — never silently falling back to mock):

```bash
# Verified PASS: AWS Bedrock primary analyst + Google Gemini independent reviewer via external rf-llm-worker
# Requires active AWS SSO profile AND GEMINI_API_KEY / GOOGLE_GEMINI_API_KEY
scripts/rf-examples run software-supply-chain-security --mode live \
  --provider bedrock --model us.amazon.nova-micro-v1:0 \
  --reviewer-provider gemini --reviewer-model gemini-2.5-flash-lite \
  --aws-profile <your-sso-profile> --aws-region us-east-1 \
  --max-requests 3 --max-retries 1 --max-output-tokens 768 \
  --upstream-timeout-ms 30000 --estimated-spend-guardrail-usd 0.15

# Or connect to an independently started dual-role rf-llm-worker:
#   ./shared/target/release/rf-llm-worker --listen 127.0.0.1:49200 --mode live \
#     --provider bedrock --model us.amazon.nova-micro-v1:0 \
#     --reviewer-provider gemini --reviewer-model gemini-2.5-flash-lite \
#     --aws-profile <your-sso-profile> --aws-region us-east-1 \
#     --max-requests 3 --max-retries 1 --max-output-tokens 768 \
#     --upstream-timeout-ms 30000 --estimated-spend-guardrail-usd 0.15
#   scripts/rf-examples run software-supply-chain-security --mode live \
#     --provider bedrock --model us.amazon.nova-micro-v1:0 \
#     --reviewer-provider gemini --reviewer-model gemini-2.5-flash-lite \
#     --worker-url http://127.0.0.1:49200
```

- **Verified provider & target status:** Local live `rf-llm-worker` with AWS Bedrock (`us.amazon.nova-micro-v1:0`, Primary Analyst, `1,202 ms`) + Google Gemini (`gemini-2.5-flash-lite`, Independent Reviewer, `621 ms`) verified PASS end-to-end (`overrideDeterministicVersionMatch: false`, authoritative `review.reviewerModel: "gemini-2.5-flash-lite"`, `realEmailSent: false`, `verifySupplyChainPassed: true`); OpenAI is supported via the same binding without editing `workflow.yaml` or WASM guests (not yet live-exercised on this app). Edge `async_tool` fails closed (`EDGE_ASYNC_TOOL_UNSUPPORTED`); Cloud (`../../bindings/cloud/`) is **UNVERIFIED** (`wasm-runtime-v1`).
- **Hard ceilings vs. estimated spend guardrail:** `--max-requests` (per upstream attempt), `--max-retries` (`<= 1`, pre-acceptance only; HTTP `5xx` and timeouts halt without retry), `--max-input-tokens`, `--max-output-tokens`, and `--upstream-timeout-ms` are hard enforced ceilings; `--estimated-spend-guardrail-usd` (alias `--max-spend-usd`) is an estimated reference guardrail (`costMeasurement: "unknown"`, `billedCostUsd: null`).
- **Expected startup output:** prints sanitized `Mode: LIVE`, worker URL, `Primary Target`, `Reviewer Target`, AWS profile/region, `Credential Source`, and limits; finishes with `overallStatus: "CRITICAL_ESCALATION"`, `realEmailSent: false`, measured tokens, and `costMeasurement: "unknown"`.
- **Return to mock mode:** omit `--mode live` (or pass `--mode mock --representative`).
- **Troubleshooting:** omitting or duplicating `--reviewer-provider`/`--reviewer-model` fails closed pre-run (`DISTINCT_REVIEWER_MODEL_REQUIRED`); missing credentials fail closed (`LIVE_LLM_MISSING_CREDENTIALS`); unavailable models return `LIVE_MODEL_ACCESS_ERROR`; unreachable worker returns `LIVE_LLM_WORKER_UNAVAILABLE`; upstream HTTP `5xx` / timeout halts conservatively (`LIVE_LLM_HALTED`).

### Additional Artifacts

- [`docs/sample-nightly-report.md`](docs/sample-nightly-report.md): Genuine nightly Markdown report rendered directly inside `dist/reporter_ts.wasm`.
- **Current 18-Scenario Certification & Benchmark Evidence:**
  - [`benchmark-current.json`](benchmark-current.json): Current 18/18 scenario run (`sc.rust` SHA-256 `0056d7c56fd0e51c...`), including distinct- and same-`runId` skip isolation (`sc-skips/<runId>/<executionId>/`, Scenario 12), pre-reclaim expiry + same-`runId` expired reacquisition epoch fencing, and active-scan duplicate `executionId` isolation (Scenario 18).
  - [`../../certification/wasm-certification-matrix.json`](../../certification/wasm-certification-matrix.json) & [`../../certification/certified-wasm-digests.json`](../../certification/certified-wasm-digests.json): Current portfolio certification matrix and certified digest manifest.
- **Historical 17-Scenario Baseline Evidence (Preserved Untouched):**
  - [`benchmark.json`](benchmark.json): Historical 17/17 scenario snapshot from initial `RF-EXAMPLES-07` commit `0669dca` (pre-remediation digests `2739368a...` / `550010fe...`; kept unmodified for immutable provenance).
- [`schedule.json`](schedule.json): Nightly `0 2 * * *` (02:00 UTC) schedule, incremental cursor, budget, notification, and safety switches (`realNightlyEnabled: false`, `realEmailDeliveryEnabled: false`, `realRepoMutationsEnabled: false`).
- [`cloud-deployment.md`](cloud-deployment.md): Production AWS deployment plan (EventBridge Scheduler, customer IAM connections, DynamoDB/SQLite parity, SES/SNS disabled until authorized, KMS-free guest isolation).
