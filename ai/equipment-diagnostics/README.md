# Reference Application 05 — Industrial Equipment Diagnostics

**Air-Gapped Offline Edge + Connectivity-Gated Cloud LLM Diagnostics** built on Rippflow's portable **WASI 0.2 Component Model** (`rippflow:handler@1.0.0`, strict `wasm-micro` envelope, embedded Wasmtime `49.0.7` with zero containers).

---

## Critical Edge & Safety Invariants

1. **ZERO Autonomous Physical Equipment Actuation:**
   - Every diagnostic output, recommended procedure, service history entry, and persisted artifact (`diagnostics-service-record.json`) explicitly asserts `"autonomousActuationAttempted": false` and `"advisoryOnly": true`.
   - `diag.cloud` fail-closes with `SAFETY_INVARIANT_VIOLATION` if an upstream LLM payload ever returns `autonomousActuationPermitted: true`.
   - All procedures are advisory-only technician checklists requiring manual hardware safety interlock verification and human technician acknowledgement.
2. **True Air-Gapped Offline WASM Execution (`dist/offline_diag.wasm`):**
   - `diag.offline` declares `"httpOutbound": { "enabled": false, "allowedHosts": [], "allowLoopbackForLocalDev": false }` in [`handlers.json`](handlers.json) and [`handlers.offline.json`](handlers.offline.json).
   - Zero network access, zero filesystem preopens, zero environment variables.
   - Empirically verified in Scenario 2: standalone `rippflow edge run --db` succeeds with **no broker running**, AND an explicit host-boundary probe confirms Wasmtime rejects outbound HTTP with `WASM_CAPABILITY_DENIED`.
3. **Honest Edge vs. Cloud Boundaries:**
   - **100% Offline:** Threshold evaluation (`temperatureK`, `pressurePa`, `calibrationOffsetNm`, `componentHealth.*`), embedded Meridian Scientific service catalog lookup, full local deterministic procedures (`E-THERM-401`, `E-CAL-109`, `E-FLOW-308`), safe offline interim containment checklists (`E-VAC-204`, `E-RF-512`, `E-OPT-615`), and durable SQLite WAL crash recovery (`rippflow edge run --db` / `edge recover --db`).
   - **Connectivity-Gated:** Optional cloud LLM root-cause analysis (`cloud-assisted-analysis`), fleet technician acknowledgement polling, and central service history publishing (`verify-and-publish`).
   - **No Unimplemented State-Migration Claims:** Rippflow Edge does **not** automatically migrate or sync local SQLite WAL checkpoints to Rippflow Cloud. When offline, `cloud-assisted-analysis` emits `"deferredSyncQueued": true` with the safe offline interim checklist so operators or an external host sync worker can explicitly reconcile once connectivity returns.

---

## Architecture

```
┌────────────────────────────────────────────────────────────────────────────┐
│  Phase 1: local-threshold-triage   [diag.offline -> dist/offline_diag.wasm] │
│  • httpOutbound.enabled = false (100% air-gapped, 0 network calls)         │
│  • Deterministic threshold checks + embedded Meridian service catalog      │
│  • E-THERM-401 / E-CAL-109 / E-FLOW-308 -> local_deterministic (0 LLM $)   │
│  • E-VAC-204   / E-RF-512  / E-OPT-615  -> cloud_assisted + safe interim   │
│  • Asserts autonomousActuationAttempted = false                            │
└────────────────────────────────────┬───────────────────────────────────────┘
                                     │ (SQLite WAL durable checkpoint in Edge)
                                     ▼
┌────────────────────────────────────────────────────────────────────────────┐
│  Phase 2: cloud-assisted-analysis  [diag.cloud -> dist/cloud_diag.wasm]    │
│  • httpOutbound.enabled = true (allowedHosts: ["127.0.0.1"])               │
│  • If !requiresCloudLlm: skips LLM (0 HTTP calls, 0 LLM spend)             │
│  • If offline / persistent 503 (!strict): degrades safely                  │
│    (cloudAnalysisUsed=false, deferredSyncQueued=true, interim checklist)   │
│  • If online: GET /v1/devices/telemetry + POST /v1/llm/invoke (<= 2 HTTP)  │
└────────────────────────────────────┬───────────────────────────────────────┘
                                     │
                                     ▼ (optional workflow.async.yaml)
┌────────────────────────────────────────────────────────────────────────────┐
│  Optional Phase 2.5: technician-ack-gate [async_tool: diag.technician_ack] │
│  • Authenticated scoped_token_hmac callback (`scripts/technician_ack_*`)   │
│  • Releases worker capacity immediately while awaiting field technician    │
└────────────────────────────────────┬───────────────────────────────────────┘
                                     │
                                     ▼
┌────────────────────────────────────────────────────────────────────────────┐
│  Phase 3: verify-and-publish (terminal) [diag.cloud -> dist/cloud_diag.wasm]│
│  • Strictly 4 HTTP calls (<= wasm-micro max_external_http_calls=4):        │
│    1. GET  /v1/approvals/status?gateId=...   (deduped tech ack check)      │
│    2. GET  /v1/devices/telemetry?deviceId=...&postService=true             │
│       -> Deterministic in-WASM post-service threshold validation:          │
│          temp <= 298.0K, pressure <= 0.05Pa, cal <= 0.4nm, health >= 0.85  │
│          Pass -> finalStatus="resolved", escalated=false                   │
│          Fail -> finalStatus="escalated_unresolved", escalated=true        │
│    3. POST /v1/devices/service-history       (publish service record)      │
│    4. POST /v1/artifacts/write-json          (diagnostics-service-record)  │
└────────────────────────────────────────────────────────────────────────────┘
```

### Files & Artifacts

| Path | Role |
|---|---|
| `guest-offline/` -> `dist/offline_diag.wasm` | Air-gapped Rust `wasm32-wasip2` guest (`152,372` bytes, `httpOutbound.enabled: false`) |
| `guest-cloud/` -> `dist/cloud_diag.wasm` | Connectivity-gated Rust `wasm32-wasip2` guest (`191,568` bytes, `allowedHosts: ["127.0.0.1"]`) |
| `workflow.json` | 3-phase DAG compatible with BOTH `rippflow dev` and `rippflow edge run --db` / `edge recover --db` |
| `workflow.yaml` | Studio-compatible YAML with declarative `controls:` budget & limits (`rippflow controls validate`) |
| `workflow.async.yaml` | 4-phase workflow with authenticated `async_tool` `technician-ack-gate` callback |
| `workflow.offline.json` | Standalone 1-phase air-gapped offline diagnostic workflow (zero broker, zero network) |
| `handlers.json` / `handlers.offline.json` | Least-privilege capability manifests with pinned `wasmSha256` digests |
| `scripts/build.sh` | Runs Rust unit tests, compiles both `.wasm` components, validates against `wasm-micro` |
| `scripts/technician_ack_adapter.py` & `technician_ack_worker.py` | External `async_tool` launcher + delayed authenticated callback worker |
| `tests/run_scenarios.py` | Automated end-to-end, failure-injection, crash-recovery, and `rf-cert-harness` suite (all 9 scenarios) |
| `benchmark.json` | Measured latency & artifact profile (cold offline edge, 3-phase edge, SQLite crash recovery) |
| `cloud-deployment.md` | IAM role connection contract, zero-credential model, and honest edge/cloud deployment boundaries |

---

## Build, Validate & Run (Operator Journey)

### 1. Build & Validate Both WASM Components

```bash
./scripts/build.sh
```

Expected pinned artifacts (`wasm-micro` strict envelope):
- `dist/offline_diag.wasm`: `152,372` bytes — SHA-256 `2cb77e54f3c5c024fd6efcfac13253f032b7f6d9ab697358ee1df1032975675b`
- `dist/cloud_diag.wasm`: `191,568` bytes — SHA-256 `5682e509f875b2a22530576a19320ad9d87106bf0648bdeb0a403e8c21b8d782`

### 2. Validate Workflows, Controls Policies & Handler Manifests

```bash
RIPPFLOW=/mnt/barraford/projects/rust-lambda/.worktrees/rf-examples-01/rippflow-cli/target/release/rippflow

$RIPPFLOW validate workflow.json --handlers handlers.json --json
$RIPPFLOW validate workflow.yaml --handlers handlers.json --json
$RIPPFLOW validate workflow.async.yaml --handlers handlers.json --json
$RIPPFLOW validate workflow.offline.json --handlers handlers.offline.json --json
$RIPPFLOW controls validate workflow.yaml --json
$RIPPFLOW controls validate workflow.async.yaml --json
$RIPPFLOW edge validate --workflow-def workflow.json --handlers handlers.json --json
$RIPPFLOW edge validate --workflow-def workflow.offline.json --handlers handlers.offline.json --json
$RIPPFLOW doctor --handlers handlers.json
$RIPPFLOW doctor --handlers handlers.offline.json
```

### 3. Run Standalone 100% Air-Gapped Offline Edge Diagnostics (Zero Network / Zero Broker)

```bash
$RIPPFLOW edge run \
  --workflow-def workflow.offline.json \
  --handlers handlers.offline.json \
  --db /tmp/meridian-offline.db \
  --input '{"deviceId":"MS-DEV-00001","faultCode":"E-THERM-401","online":false,"telemetry":{"temperatureK":312.4,"pressurePa":0.008,"calibrationOffsetNm":0.08,"componentHealth":{"cryoHead":0.52,"turboPump":0.94,"rfAmplifier":0.97,"opticsBench":0.98}}}' \
  --json
```

### 4. Run All 9 End-to-End, Failure-Injection & Certification Scenarios (Default Mock / Offline Mode)

```bash
python3 tests/run_scenarios.py
# Or from repository root:
scripts/rf-examples run equipment-diagnostics
scripts/rf-examples run equipment-diagnostics --representative
scripts/rf-examples run equipment-diagnostics --representative --control-offline
```

### 5. Run with a real model

Offline deterministic triage (`dist/offline_diag.wasm`) never has network access (`httpOutbound.enabled: false`). For connectivity-gated cloud diagnostics (`MS-DEV-00002` / `E-VAC-204`), mock mode is the strict default and never auto-switches when credentials exist. To test the cloud-assisted phase against a real LLM while preserving `advisoryOnly: true`, `autonomousActuationAttempted: false`, technician acknowledgement, and post-service telemetry validation, pass `--mode live` from the repository root:

```bash
# Offline control in live mode (verified PASS: MS-DEV-00001 / E-THERM-401 makes 0 live LLM calls!)
scripts/rf-examples run equipment-diagnostics --mode live --control-offline \
  --provider bedrock --model us.amazon.nova-micro-v1:0 \
  --aws-profile <your-sso-profile> --aws-region us-east-1 \
  --max-requests 2 --max-retries 1 --max-spend-usd 0.10

# Cloud-assisted live diagnosis on AWS Bedrock (verified PASS: 1 Bedrock Converse call, verify-diagnostics PASS)
scripts/rf-examples run equipment-diagnostics --mode live \
  --provider bedrock --model us.amazon.nova-micro-v1:0 \
  --aws-profile <your-sso-profile> --aws-region us-east-1 \
  --max-requests 2 --max-retries 1 --max-output-tokens 512 --max-spend-usd 0.10
```

- **Verified provider status:** AWS Bedrock (`us.amazon.nova-micro-v1:0`) verified PASS on both the offline control (`0` calls) and cloud-assisted (`1` call) paths; Gemini and OpenAI are supported by the host adapter (not yet exercised on this app).
- **Expected startup output:** prints sanitized `Mode: LIVE`, target model, AWS profile/region, `Credential Source`, and limits; finishes with `advisoryOnly: true`, `autonomousActuationAttempted: false`, `verifyDiagnosticsPassed: true`, measured provider tokens, and `costMeasurement: "unknown"`.
- **Return to mock mode:** omit `--mode live` (or pass `--mode mock --representative`).
- **Troubleshooting:** expired SSO sessions fail closed pre-run (`LIVE_LLM_MISSING_CREDENTIALS` -> run `aws sso login --profile <profile>`); region/profile errors return `LIVE_MODEL_ACCESS_ERROR` or `LIVE_REGION_ERROR`.

---

## Verified 9-Scenario Certification Matrix

Every scenario runs against the real `rippflow` CLI (`dev`, `edge run --db`, `edge recover --db`), `meridian-gen`, `rf-broker`, and independent verifier `rf-cert-harness verify-diagnostics`:

| # | Scenario | Mode / Runtime | Verified Invariant |
|---|---|---|---|
| 1 | Normal equipment fault (`MS-DEV-00003` / `E-CAL-109`) | `rippflow dev` (`workflow.json`) | Resolved end-to-end, `autonomousActuationAttempted: false`, `rf-cert-harness` PASS |
| 2 | Local deterministic resolution (`MS-DEV-00001` / `E-THERM-401`) | `rippflow edge run --db` (`workflow.offline.json` + `workflow.json`) | Standalone offline execution with 0 network / 0 LLM calls; Wasmtime host probe proves `WASM_CAPABILITY_DENIED` on `http_invoke` |
| 3 | Cloud-assisted diagnosis (`MS-DEV-00002` / `E-VAC-204`, online) | `rippflow dev` (`workflow.yaml` with `controls:`) | Budget-tracked LLM diagnosis (`605` micro-USD simulated mock), post-service validation PASS |
| 4 | Network outage before cloud analysis (`online: false`) | `rippflow dev` (`workflow.json`) | Both payload-offline and broker-offline degrade cleanly (`deferredSyncQueued: true`, 0 LLM calls, interim checklist) |
| 5 | Network outage during workflow execution (HTTP 503) | `rippflow dev` (`workflow.json`) + fault injector | Transient 503 recovers automatically via retry; sustained 503 degrades gracefully to offline interim procedure |
| 6 | Device restart (SQLite WAL checkpoint -> recovery) | `rippflow edge run --db` -> `rippflow edge recover --db` | Pre-reboot SQLite WAL retains `local-threshold-triage` checkpoint; `edge recover` resumes 1 task skipping completed phase |
| 7 | Delayed technician acknowledgement | `rippflow dev` (`workflow.async.yaml`) | Authenticated `scoped_token_hmac` `async_tool` callback resumes workflow after 1.2s delay (`workerCapacityReleased: true`) |
| 8 | Duplicate technician event | `rippflow dev` (`workflow.json`) | Duplicate `/v1/approvals/submit` returns `duplicateCallback: true` (`deliveryCount: 2`), exactly 1 service history record published |
| 9 | Unresolved fault escalation | `rippflow dev` (`workflow.json`) + `post-service-state resolved:false` | Persistent telemetry violations trigger `finalStatus: "escalated_unresolved"`, `escalated: true`, `autonomousActuationAttempted: false` |
