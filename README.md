# Rippflow Public Examples

Official example repository for [Rippflow](https://rippflow.bookcicle.com). The primary enterprise and classic example catalogs are **WASM-first** on Rippflow's portable WASI 0.2 Component Model architecture (`rippflow:handler@1.0.0`, `wasm-micro`), paired with authenticated **`type: async_tool`** external host workers (`scoped_token_hmac`) for long-running LLM, git, shell, and human-approval side effects, plus a dedicated [`examples/native/`](examples/native/README.md) reference suite for supported **Native Handler SDKs** (Rust, TypeScript/Node.js, Python — native execution remains fully supported and is not deprecated).

## Execution Models & Architecture (`16` Certified WASM Components + Native Handler Reference Suite)

| Execution Model | Location | Purpose & Security Boundary |
| --- | --- | --- |
| **WASM Workflow Handlers (WASM-first default)** | `ai/*`, `deterministic/*`, `examples/*` (`examples/wasm-guests/`) | 16 WASI 0.2 components (`wasm-micro`, deny-by-default FS/env/sockets, 12 bit-reproducible Rust + 4 locked TS) |
| **Native Workflow Handlers** | [`examples/native/`](examples/native/README.md) | Minimal reference handlers for qualified native runtimes (Rust, TypeScript/Node.js, Python) speaking stdin/stdout JSON |
| **External Workers** | `type: async_tool` (`scripts/llm_async_launcher.py`, `examples/pr-pipeline`, etc.) & Cloud `sqs_queue` | Long-running LLM, git, shell, and human-approval side effects outside `wasm-micro` with authenticated callbacks |
| **HTTP-Authenticated Receiving Services** | `RF-HTTP-AUTH-01` verification SDKs (`rippflow-http-auth`, `@rippflow/http-auth`) | Customer services verifying `rippflow-http-signature/v1` (ML-DSA-65 default) on Rippflow outbound HTTP requests |
| **Host Capability Proxies** | [`examples/wasm-guests/aws_capability_proxy.py`](examples/wasm-guests/aws_capability_proxy.py) | Local-only (`--backend local`) simulation proxy; `--backend aws` fails closed (`AWS_BACKEND_DEFERRED_CALLER_AUTH_REQUIRED`) pending full caller-to-role authorization contract (`GAP-13`) |

## WASM-First Enterprise Reference Applications (`RF-EXAMPLES-01` + `RF-EXAMPLES-07`)

Seven production-oriented enterprise workloads modeled around **Meridian Scientific** (Apps 01–06) and Rippflow's own software supply chain security intelligence (App 07). All workflow-owned business logic compiles to real **WASI 0.2 Component Model `.wasm` guests** and executes locally through Rippflow's embedded Wasmtime `48.0.11` LTS sandbox — **zero AWS account, zero paid LLM API keys, zero containers, zero customer data, zero real email sends**.

### Quick Start

```sh
# 1. Build shared Meridian Scientific generator, capability broker, verifier, and all 16 WASM components
#    Verifies all 12 bit-reproducible Rust .wasm digests + 4 locked TypeScript source/package-lock.json
#    digests against certification/certified-wasm-digests.json BEFORE any pin refresh (fail-closed)
scripts/rf-examples build --clean-npm --verify-certified-digests

# 2. On a fresh checkout, sync only the 4 non-deterministic TS Wizer runtime pins after step 1 passes
scripts/rf-examples build --sync-wizer-pins

# 3. Validate all 25 workflows (7 enterprise + 18 classic/edge/cloud/async/dev-automation), controls, handlers, and wasmSha256 pins
scripts/rf-examples validate

# 4. Generate and checksum-verify the Meridian Scientific synthetic dataset (smoke|small|standard|large|enterprise)
scripts/rf-examples data --profile smoke

# 5. Run all 7 enterprise reference application end-to-end & failure-injection suites (76 scenarios + independent verifiers)
scripts/rf-examples smoke

# 6. Run all converted classic, edge (dev + SQLite edge), cloud-connector, and async WASM examples end-to-end
python3 scripts/test_classic_wasm_examples.py

# 7. Run the deterministic external async_tool (`llm_inference`) mock-worker verification suite (0 live calls)
python3 scripts/test_async_llm_worker.py

# 8. Run the hardened 17-capability WASM certification matrix (14 positive-control + exact-diagnostic probes) & benchmarks
python3 certification/run_certification_matrix.py
python3 benchmarks/run_benchmarks.py

# 9. Safely remove generated datasets and temporary artifacts
scripts/rf-examples clean
```

### Run with a real model (External `async_tool` Worker Architecture)

**Mock mode is always the strict default** (`scripts/rf-examples run <app>` and `scripts/rf-examples smoke`). Credentials in your shell **never** activate live provider calls.

All five AI reference applications declare a **stable logical async tool** (`type: async_tool`, `tool: llm_inference`, `service: llm_inference`) in their canonical `workflow.yaml`. Model mode (`mock` vs `live`), provider/model (`bedrock`, `gemini`, `openai`), and execution target (`local`, `edge`, `cloud`) are **independent configuration axes** resolved purely through deployment bindings (`handlers.json` for local mock vs `handlers.local-live.json` + `RF_LLM_WORKER_URL` for local live) — **zero edits to `workflow.yaml` or WASM guests**. Because real LLM inference runs outside `wasm-micro` inside the standalone `rf-llm-worker` process and resumes via authenticated `scoped_token_hmac` callbacks (`workerCapacityReleased: true`), long-running model responses (such as OpenAI `gpt-4o-mini` code patching at >3 s) complete cleanly without relaxing `wasm-micro`'s strict 3,000 ms outbound HTTP cap.

#### Option A — Run an independent `rf-llm-worker` process (two-terminal local live journey)

```sh
# Terminal 1: Start rf-llm-worker independently with explicit live provider, model, and safety limits
# (Credentials stay strictly inside this worker process; never passed to WASM guests or workflow payloads.)
./shared/target/release/rf-llm-worker \
  --bind 127.0.0.1:8787 \
  --mode live \
  --provider gemini --model gemini-2.5-flash-lite \
  --max-requests 4 --max-retries 1 \
  --max-input-tokens 4000 --max-output-tokens 1024 \
  --estimated-spend-guardrail-usd 0.15 \
  --upstream-timeout-ms 30000 \
  --jobs-db /tmp/rf-llm-worker.sqlite

# Terminal 2: Run any AI reference app against the running worker (same workflow.yaml & WASM digests!)
scripts/rf-examples run insurance-claims --mode live \
  --worker-url http://127.0.0.1:8787 \
  --provider gemini --model gemini-2.5-flash-lite
```

#### Option B — One-command managed local live runs (Bedrock, Gemini, OpenAI)

```sh
# AWS Bedrock (requires active AWS SSO session: `aws sso login --profile <profile>`)
scripts/rf-examples run model-evaluation --mode live \
  --provider bedrock --model us.amazon.nova-micro-v1:0 \
  --aws-profile <your-sso-profile> --aws-region us-east-1 \
  --max-requests 2 --max-retries 1 --max-output-tokens 512 --estimated-spend-guardrail-usd 0.10

# Google Gemini (requires GOOGLE_GEMINI_API_KEY, GEMINI_API_KEY, or GOOGLE_API_KEY)
scripts/rf-examples run model-evaluation --mode live \
  --provider gemini --model gemini-2.5-flash-lite \
  --max-requests 2 --max-retries 1 --max-output-tokens 512 --estimated-spend-guardrail-usd 0.10

# OpenAI (requires OPENAI_API_KEY) — SWE Agent unblocked via async_tool callback (>3s patch inference!)
scripts/rf-examples run software-engineering-agent --mode live \
  --provider openai --model gpt-4o-mini \
  --max-requests 6 --max-retries 1 --max-output-tokens 1024 \
  --estimated-spend-guardrail-usd 0.25 --upstream-timeout-ms 45000

# Dual-model supply-chain scan (distinct primary + reviewer models; email & repo mutations stay disabled)
scripts/rf-examples run software-supply-chain-security --mode live \
  --provider bedrock --model us.amazon.nova-micro-v1:0 \
  --reviewer-provider gemini --reviewer-model gemini-2.5-flash-lite \
  --aws-profile <your-sso-profile> --aws-region us-east-1 \
  --max-requests 4 --max-retries 1 --max-output-tokens 1024 --estimated-spend-guardrail-usd 0.15

# Return to deterministic mock mode (0 live calls, even with credentials present)
scripts/rf-examples run model-evaluation
scripts/rf-examples run model-evaluation --representative
```

**Limits & accounting honesty:** `--max-requests` (counts every submitted upstream attempt including retries), `--max-retries` (`0` or `1`, strictly pre-acceptance connect/transient-429 only), `--max-input-tokens`, `--max-output-tokens`, and `--upstream-timeout-ms` are **hard enforced ceilings**. `--estimated-spend-guardrail-usd` (legacy alias `--max-spend-usd`) is an **estimated uniform reference-rate guardrail**, **not** a verified provider-specific dollar billing cap; live runs report provider-reported tokens and `costMeasurement: "unknown"` (`billedCostUsd: null`). Every upstream HTTP `5xx` or post-submission timeout is treated as an unknown billing outcome — the worker never auto-retries, retains the reservation conservatively, and halts further submissions (`LIVE_LLM_HALTED`).

#### Verified App × Provider × Target Support Matrix

| Application | Local Mock (`handlers.json`) | Local Live (`handlers.local-live.json` + `rf-llm-worker`) | Edge (`--target edge`) | Rippflow Cloud (`--target cloud`) |
|---|---|---|---|---|
| `deterministic/million-file-processing` | **Verified PASS** (offline) | Not applicable (`LIVE_LLM_NOT_APPLICABLE`) | **Verified PASS** (SQLite DAG) | **UNVERIFIED** (`wasm-runtime-v1`) |
| `deterministic/enterprise-etl` | **Verified PASS** (offline) | Not applicable (`LIVE_LLM_NOT_APPLICABLE`) | **Verified PASS** (SQLite DAG) | **UNVERIFIED** (`wasm-runtime-v1`) |
| `ai/model-evaluation` (`EVAL-EXT-01`) | **Verified PASS** | **Verified PASS**: Bedrock (`us.amazon.nova-micro-v1:0`), Gemini (`gemini-2.5-flash-lite`), OpenAI (`gpt-4o-mini`) — identical `workflow.yaml`, WASM & input | **Unsupported** for `async_tool` (`EDGE_ASYNC_TOOL_UNSUPPORTED`); inline `workflow.json` Edge DAG verified | **UNVERIFIED** (`bindings/cloud/` templates) |
| `ai/software-engineering-agent` (`ENG-4021`) | **Verified PASS** | **Verified PASS**: OpenAI (`gpt-4o-mini`, `3,356 ms` async `swe_patch` + `unittest` + HMAC approval + `verify-swe`) | **Unsupported** for `async_tool` / `rerun_phase`; `workflow.edge.json` SQLite DAG verified | **UNVERIFIED** (`bindings/cloud/` templates) |
| `ai/insurance-claims` (`CLM-2026-00001`) | **Verified PASS** | **Verified PASS**: Gemini (`gemini-2.5-flash-lite`, independent `--worker-url`, `policy_ts.wasm` authoritative) | **Unsupported** for `async_tool`; `workflow.edge.json` SQLite DAG verified | **UNVERIFIED** (`bindings/cloud/` templates) |
| `ai/equipment-diagnostics` (`MS-DEV-00001` / `00002`) | **Verified PASS** | **Verified PASS**: Bedrock (`us.amazon.nova-micro-v1:0` — offline control = `0` calls / `0` dispatches; cloud-assisted PASS, advisory-only) | **Verified PASS (air-gapped offline only)**: `--target edge --control-offline --mode mock` (`workflow.offline.json`, `0` network); `async_tool` unsupported | **UNVERIFIED** (`bindings/cloud/` templates) |
| `ai/software-supply-chain-security` (`CVE-2026-9001`) | **Verified PASS** | **Verified PASS**: Bedrock primary (`us.amazon.nova-micro-v1:0`) + Gemini distinct reviewer (`gemini-2.5-flash-lite`), synthetic fixtures, email & repo mutations disabled | **Unsupported** for `async_tool`; `workflow.json` SQLite DAG verified | **UNVERIFIED** (`bindings/cloud/` templates) |

**Failure diagnostics & recovery:**
- `EXTERNAL_LLM_WORKER_UNAVAILABLE` / `LIVE_WORKER_MODE_MISMATCH`: Start `rf-llm-worker --mode live` and set `RF_LLM_WORKER_URL` / `--worker-url` (live bindings never fall back silently to mock).
- `LIVE_LLM_MISSING_CREDENTIALS`: Run `aws sso login --profile <profile>` for Bedrock, or export `GOOGLE_GEMINI_API_KEY` / `GEMINI_API_KEY` (Gemini) or `OPENAI_API_KEY` (OpenAI).
- `LIVE_UPSTREAM_5XX_UNKNOWN_OUTCOME` / `LLM_TIMEOUT_UNKNOWN_OUTCOME`: Provider returned HTTP `5xx` or exceeded `--upstream-timeout-ms`; worker retains the attempt reservation without auto-retrying and halts further submissions to prevent unbudgeted duplicate charges. Inspect `GET /v1/worker/stats` before restarting a fresh worker.
- `EDGE_ASYNC_TOOL_UNSUPPORTED`: Embedded Edge does not support `type: async_tool` (`rippflow-core/src/edge/executor.rs`); use `--target local` for external-worker LLM execution or `--target edge --control-offline --mode mock` for air-gapped `equipment-diagnostics`.
- `CLOUD_WASM_RUNTIME_UNVERIFIED`: Rippflow Cloud WASM requires Controller capability `wasm-runtime-v1` and a separately authorized Cloud acceptance run; see unverified binding examples in [`bindings/cloud/`](bindings/cloud/) and [`docs/ASYNC-LLM-WORKER-CONTRACT.md`](docs/ASYNC-LLM-WORKER-CONTRACT.md).

> **Local & App 07 Execution Boundaries:** All seven reference applications run locally (`rippflow dev`) and on SQLite WAL edge (`rippflow edge run` / `edge recover`) using deterministic synthetic datasets and mock LLM providers by default. **App 07 (`ai/software-supply-chain-security`)** executes exclusively against **synthetic advisory fixtures**, **simulated local email delivery** (`realEmailDeliveryEnabled: false`), **disabled live nightly scheduling** (`realNightlyEnabled: false`), and **disabled repository mutations** (`realRepoMutationsEnabled: false`), with execution-bound lease ownership (`owner_execution_id` = `ctx.metadata.execution_id`, rejecting active same-slot/same-`runId` duplicates as `DUPLICATE_SCHEDULE_SLOT_RUNNING`), fenced lease-expiry reclaim (always issuing a new `leaseEpoch` on expired reacquisition), lease-fenced `sc-runs/<runId>/` archives + published reports, delivery-scoped `sc-skips/<runId>/<executionId>/` skip records, and same-transaction `(scheduleSlotId, runId, executionId, leaseEpoch)` + mutation-time TTL-expiry verification across finding upserts, notifications, published reports, and schedule completion. Live Cloud WASM execution remains deferred pending Controller capability `wasm-runtime-v1`.

### Enterprise WASM Reference Catalog

| # | Application | Directory | WASM Guest Languages | Execution Modes Certified | Key Capabilities Demonstrated | Quick Run |
|---|---|---|---|---|---|---|
| 01 | **Autonomous Software Engineering Agent** | [`ai/software-engineering-agent/`](ai/software-engineering-agent/README.md) | Rust (`wasm32-wasip2`) | Local (`dev`), Edge SQLite (`edge run/recover`) | Iterative `rework` self-correction loop, isolated repo & allowlisted test worker (403 rejection), idempotent LLM recovery, authenticated HMAC `async_tool` human approval, SIGTERM cancellation | `scripts/rf-examples run software-engineering-agent` |
| 02 | **Million-File Processing Pipeline** | [`deterministic/million-file-processing/`](deterministic/million-file-processing/README.md) | Rust (`wasm32-wasip2`) | Local (`dev`), Edge SQLite (`edge run/recover`) | Dynamic `per_shard` fan-out & `fan_in_all` reconciliation, deterministic SHA-256 + `MSR1` RLE compression, idempotent batch writes, 1,000-file / 100-shard Small profile, exact completion accounting (0 silent data loss) | `scripts/rf-examples run million-file-processing` |
| 03 | **Insurance Claims Processing** | [`ai/insurance-claims/`](ai/insurance-claims/README.md) | **Polyglot:** Rust (`wasm32-wasip2`) + **TypeScript** (`componentize-js`) | Local (`dev`), Edge SQLite (`edge run/recover`) | Mixed advisory LLM extraction + deterministic TypeScript WASM policy rules engine (LLM never makes binding decisions), missing/contradictory evidence detection, durable adjuster approval waits, duplicate/forged callback defense, timeout escalation | `scripts/rf-examples run insurance-claims` |
| 04 | **Enterprise Data ETL** | [`deterministic/enterprise-etl/`](deterministic/enterprise-etl/README.md) | Rust (`wasm32-wasip2`) | Local (`dev`), Edge SQLite (`edge run/recover`) | Multi-stage snapshot -> partition transform -> join/dedup/quarantine -> commit-fenced SQLite load & watermark advance, schema v1/v2 normalization, incremental batch-2 + late-arriving records, pre/post-commit crash fencing | `scripts/rf-examples run enterprise-etl` |
| 05 | **Industrial Equipment Diagnostics** | [`ai/equipment-diagnostics/`](ai/equipment-diagnostics/README.md) | Rust (`wasm32-wasip2` dual guest) | **Air-Gapped Offline Edge** (`httpOutbound: false`), Edge SQLite, Local (`dev`) | 100% air-gapped offline threshold triage (`0` network / `0` LLM calls), connectivity-gated cloud LLM diagnostics, network outage graceful degradation, technician ack callback, unresolved fault escalation, zero autonomous actuation | `scripts/rf-examples run equipment-diagnostics` |
| 06 | **AI Model Evaluation & Benchmarking** | [`ai/model-evaluation/`](ai/model-evaluation/README.md) | **Polyglot:** Rust (`wasm32-wasip2`) + **TypeScript** (`componentize-js`) | Local (`dev`), Edge SQLite (`edge run/recover`) | 7 synthetic evaluation categories × 3 models, atomic concurrent shared budget reservations (0 overshoot), conservative timeout retention, HTTP 429 retry & HTTP 503 automatic model fallback, selective rerun, mock vs live fail-closed separation | `scripts/rf-examples run model-evaluation` |
| 07 | **Autonomous Software Supply Chain Security & Nightly Maintenance** | [`ai/software-supply-chain-security/`](ai/software-supply-chain-security/README.md) | **Polyglot:** Rust (`wasm32-wasip2`) + **TypeScript** (`componentize-js`) | Local (`dev`), Edge SQLite (`edge run/recover`), Scheduled (`02:00 UTC` config) | Authoritative lockfile vs deployed inventory across 9 categories, 8 advisory collectors, deterministic SemVer & 7-class production-impact triage, primary + independent reviewer LLM agents, 8-point Wasmtime AOT vs Guest plan, durable 10-state SQLite lifecycle, event-driven notifications (`NO_NOTIFICATION_REQUIRED` on clean scans), prompt-injection defense, human-gated remediation lane | `scripts/rf-examples run software-supply-chain-security` |

### Shared Infrastructure, Certification & Benchmarks

- **Meridian Scientific Dataset & Event-Stream Generator:** [`shared/meridian-gen/`](shared/meridian-gen/Cargo.toml) (`estimate`, `generate [--incremental]`, `verify`, `clean`, `stream` across 10 enterprise event types and `smoke`/`small`/`standard`/`large`/`enterprise` profiles up to 1,000,000 files & 7,650,000 ETL records).
- **Shared Capability Brokers & Independent Verifiers:** [`shared/llm-providers/`](shared/llm-providers/Cargo.toml), [`shared/budget-accounting/`](shared/budget-accounting/Cargo.toml), [`shared/artifact-adapters/`](shared/artifact-adapters/Cargo.toml), [`shared/failure-injection/`](shared/failure-injection/Cargo.toml), [`shared/test-harness/`](shared/test-harness/Cargo.toml), [`shared/wasm-guest-common/`](shared/wasm-guest-common/Cargo.toml).
- **Certification & Benchmarks:**
  - [WASM Runtime Certification Matrix](certification/WASM-CERTIFICATION-MATRIX.md) ([JSON](certification/wasm-certification-matrix.json))
  - [Reproducible Local Benchmark Report](benchmarks/BENCHMARK-REPORT.md) ([JSON](benchmarks/benchmark-results.json))
  - [Runtime Dependency Manifest](docs/runtime-dependency-manifest.json)
  - [External `async_tool` (`llm_inference`) Worker Contract](docs/ASYNC-LLM-WORKER-CONTRACT.md)
  - [External Async LLM Worker Verification Report](docs/ASYNC-LLM-VERIFICATION-REPORT.md) ([JSON](certification/async-llm-live-evidence.json))
  - [Defect & Product Capability Gap Register](docs/DEFECT-AND-CAPABILITY-GAP-REGISTER.md)
  - [Cloud IAM Connection Compatibility & Staged Readiness](docs/CLOUD-IAM-COMPATIBILITY.md)
  - [Local Release-Readiness Report](docs/LOCAL-RELEASE-READINESS-REPORT.md)

---

## Prerequisites

- **Pinned companion `rippflow` CLI (`0.1.4`, Wasmtime `48.0.11` LTS on `1.12.0` / `main`)** on `PATH` or via `RIPPFLOW_BIN`:
  - **Certified full-portfolio revision:** companion `release/wasm` CLI commit `471d20536303ad6bf72dc6088f8112d7cc2049a1` built against companion Core commit `989aa0f9c4eeef4c41b0224bd7b2aabbff5e1c0b` (derived from `origin/release/wasm` CLI `ace646e4` / Core `68b14ded`). Adds `--max-invocations` and `--tenant` on `edge run` / `edge daemon` and atomically resolves persisted `max_invocations` alongside `ownership_epoch` in one `BEGIN IMMEDIATE` SQLite transaction so sequential and concurrent `edge recover` preserve both `< 1000` and `> 1000` caps unless explicitly overridden.
  - **Older `release/wasm` (`ace646e4` / Core `68b14ded`) compatibility:** validates all 7 apps (`scripts/rf-examples validate` 7/7 PASS) and runs local `rippflow dev` workflows and default-cap (`<= 1000`) `edge run`/`recover` runs, but rejects `--max-invocations` and `--tenant` on `edge run` (needed for App 02 1,000-file / 100-shard SQLite edge run and persisted-cap recovery tests).
- **Rust `1.100.1` (`cargo` + `rustup target add wasm32-wasip2`)** — compiles all native shared tools (`--locked`) and all **12** bit-for-bit path-independent Rust WASM components (`--locked`)
- **Node.js `24.14.1` (`npm ci`)** — compiles all **4** TypeScript WASM components (`@bytecodealliance/componentize-js`) strictly from committed `package-lock.json` lockfiles
- **Python 3** (`pyyaml`, optional `pytest` for `examples/{pr-pipeline,release-train,nightwatch}`) — runs `scripts/rf-examples`, verification suites, and external `type: async_tool` host workers

Build all 16 WASM components (including `examples/wasm-guests/dist/*.wasm`) before running any example below:

```sh
scripts/rf-examples build --clean-npm --verify-certified-digests
scripts/rf-examples build --sync-wizer-pins
```

## Core, Edge, Cloud, Async & Dev-Automation WASM Example Catalog

Every workflow below runs its inline compute & orchestration phases inside **`wasm-micro`** (WASI 0.2 `.wasm` components built under [`examples/wasm-guests/`](examples/wasm-guests/README.md)) and isolates external host side effects strictly behind authenticated **`type: async_tool`** workers:

| Directory | Description | WASM Component / Architecture | Primary CLI Command |
|---|---|---|---|
| [`examples/wasm-guests/`](examples/wasm-guests/README.md) | Five shared WASI 0.2 WASM guests (`classic_rust`, `classic_ts`, `edge_wasm`, `cloud_connectors`, `dev_automation`) | Rust (`wasm32-wasip2`) + TypeScript (`componentize-js`) | `scripts/rf-examples build --app examples-wasm --verify-certified-digests` |
| [`examples/polyglot/`](examples/polyglot/README.md) | Polyglot WASM pipeline (Rust WASM + TypeScript WASM) with `stmt-feb.pdf` shard rework | `classic_rust.wasm` + `classic_ts.wasm` | `(cd examples/polyglot && rippflow dev polyglot.workflow.json --handlers polyglot.handlers.json --shards stmt-jan.pdf,stmt-feb.pdf)` |
| [`examples/media/`](examples/media/README.md) | Media segment transcoding, loudness QA rework, and HLS fan-in | `classic_rust.wasm` (`wasm-micro`) | `(cd examples/media && rippflow dev media.workflow.json --handlers media.handlers.json --shards scene-01.mp4,scene-02.mp4)` |
| [`examples/resume/`](examples/resume/README.md) | Eight-phase parallel branching and converging DAG | `classic_rust.wasm` (`wasm-micro`) | `(cd examples/resume && rippflow dev resume.workflow.json --handlers resume.handlers.json)` |
| [`examples/failure/`](examples/failure/README.md) | Transient rework recovery (`recoverable-item.bin`) and fail-closed crash (`fatal-crash.bin`) | `classic_rust.wasm` (`wasm-micro`) | `(cd examples/failure && rippflow dev failure.workflow.json --handlers failure.handlers.json --shards ok-item.bin,recoverable-item.bin)` |
| [`examples/fintech-reconciliation/`](examples/fintech-reconciliation/README.md) | Statement reconciliation with DPI rework loop | `classic_rust.wasm` (`wasm-micro`) | `(cd examples/fintech-reconciliation && rippflow dev workflow.json --handlers handlers.json --shards stmt-jan.pdf,stmt-feb.pdf)` |
| [`examples/hello/`](examples/hello/README.md) | Minimal 2-phase WASI 0.2 WASM starter | `classic_rust.wasm` (`wasm-micro`) | `(cd examples/hello && rippflow dev workflow.json --handlers handlers.json)` |
| [`examples/edge-native/`](examples/edge-native/README.md) | Air-gapped edge workflows (`sensor`, `vision`, `document`, `recovery`) certified on `dev` + SQLite `edge run` | `edge_wasm.wasm` (`httpOutbound: false`) | `(cd examples/edge-native/sensor && rippflow edge run --workflow workflow.json --handlers handlers.json --input input.json --db /tmp/sensor.db)` |
| [`examples/scoped-iam/`](examples/scoped-iam/README.md) | Host-mediated least-privilege local simulation proxy (`orders.read`, allow/deny verified; mock + `--backend local`, AWS STS deferred pending host caller-auth signing) | `cloud_connectors.wasm` + `aws_capability_proxy.py` | `(cd examples/scoped-iam && rippflow dev workflow.json --handlers handlers.json)` |
| [`examples/s3-pipeline/`](examples/s3-pipeline/README.md) | S3 pull -> air-gapped mutate (`httpOutbound: false`) -> S3 push (mock + local simulation proxy; AWS STS deferred pending host caller-auth signing) | `cloud_connectors.wasm` + `aws_capability_proxy.py` | `(cd examples/s3-pipeline && rippflow dev workflow.json --handlers handlers.json --shards a,b)` |
| [`examples/governed-tools/`](examples/governed-tools/) | Governed MCP reads, approval-gated CRM writes, and budgeted research | Policy contracts (`controls validate`) | `rippflow tools validate examples/governed-tools/example-1-mcp-read/tool.yaml` |
| [`examples/async-research-agent/`](examples/async-research-agent/README.md) | Durable `async_tool` callback + WASM `ingest-corpus` / `publish-brief` + control policy | `classic_rust.wasm` + `async_tool` | `(cd examples/async-research-agent && rippflow validate workflow.yaml --handlers handlers.json)` |
| [`examples/async-callback/`](examples/async-callback/README.md) | Authenticated async callback adapter and HMAC test suite | External callback library | `python3 -m unittest discover -s examples/async-callback -p 'test_*.py'` |
| [`examples/local-async-tools/`](examples/local-async-tools/README.md) | Project-mode `async_tool` callbacks joined by WASM `finish` phase | `classic_rust.wasm` + `async_tool` | `(cd examples/local-async-tools && rippflow dev --timeout-seconds 30)` |
| [`examples/multi-model-review/`](examples/multi-model-review/README.md) | Project-mode multi-reviewer `async_tool` fan-out + WASM `publish_pr`/`decision`/`human_gate` | `classic_rust.wasm` + `async_tool` | `(cd examples/multi-model-review && rippflow dev --input input.json --timeout-seconds 30)` |
| [`examples/pr-pipeline/`](examples/pr-pipeline/README.md) | Autonomous multi-repo PR authoring & review pipeline | `dev_automation.wasm` + `async_tool` workers | `(cd examples/pr-pipeline && pytest -v)` |
| [`examples/release-train/`](examples/release-train/README.md) | Coordinated multi-repo release train (`local` + `cloud`) | `dev_automation.wasm` + `async_tool` workers | `(cd examples/release-train && pytest -v)` |
| [`examples/nightwatch/`](examples/nightwatch/README.md) | Nightly repository hygiene, upgrade & benchmark workflow | `dev_automation.wasm` + `async_tool` workers | `(cd examples/nightwatch && pytest -v)` |
| [`examples/native/`](examples/native/README.md) | Minimal Native Handler reference suite (Rust, TypeScript/Node.js, Python — stdin/stdout JSON contract; native execution remains supported) | Native subprocess handlers (`rust-light`, `node-standard`, `python-light`) | `python3 -m unittest discover -s examples/native -p 'test_*.py' -v` |
| [`plugins/`](plugins/README.md) | Chat agent plugins proving CLI, Python stdio, and Node.js stdio transports | Studio / Chat plugin contracts | `python3 -m unittest discover -s plugins -p "test_*.py"` |
