# RF-EXAMPLES-01 — WASM-First Enterprise Reference Applications Checklist (COMPLETE)

**Worktree Isolation Root:** `/mnt/barraford/projects/rust-lambda/.worktrees/rf-examples-01/`  
**Primary Checkout Preservation:** Verified — all primary checkouts (`rippflow-core`, `rippflow-cli`, `rippflow-docs`, `rippflow-examples`) and parallel worktrees (`rf-wasm-03-integrated-manifest`, `rf-cust-deploy-01`, etc.) remain completely untouched.  
**Network / Remote Policy:** Verified — 100% local development & certification (zero remote pushes, merges, cloud deployments, paid API calls, or customer data).

## Pinned `release/wasm` Runtime Dependency Matrix

| Repository | Base Ref | Pinned Commit SHA | Isolated Worktree Branch | Companion Local Commit |
|---|---|---|---|---|
| `bookcicle/rippflow-core` | `origin/release/wasm` | `68b14ded6fd8ef4537602872c151bea138b10f6a` | `feat/rf-examples-01-core-wasm` | *(clean)* |
| `bookcicle/rippflow-cli` | `origin/release/wasm` | `ace646e4b7cf89a2319e11c5f7ddebd678145b97` | `feat/rf-examples-01-cli-wasm` | `eefb0a97` (`--max-invocations`, `--tenant`) |
| `bookcicle/rippflow-docs` | `origin/release/wasm` | `b39982056e183a6f0c040380a16607e8c4f76114` | `feat/rf-examples-01-docs-wasm` | *(clean)* |
| `bookcicle/ui` (ref only) | `origin/release/wasm` | `e1a9f2339` | *(read-only reference)* | — |
| `bookcicle/rippflow-examples` | `origin/main` | `3615ae320157cbcfc1cebe15513e60afd4e66070` | `feat/rf-examples-01-wasm-sandbox` | *(RF-EXAMPLES-01 local commit)* |

---

## Phase 0 — Discovery & Worktree Isolation
- [x] Inspect workspace repositories, `release/wasm` branches, active parallel worktrees, and installed toolchains
- [x] Verify exact `origin/release/wasm` SHAs (Core `68b14de`, integrated Wave 2 CLI `ace646e` replacing pre-squash `51ecf37`, Docs `b399820`, UI `e1a9f2339`)
- [x] Create isolated local worktrees under `/mnt/barraford/projects/rust-lambda/.worktrees/rf-examples-01/`
- [x] Audit canonical `rippflow:handler@1.0.0` WIT contract, `WasmCapabilityGrant`, `WasmLogicalGuestConfig`, `WorkflowControlState`, `EdgeExecutor`, `SqliteCheckpointStore`, and `LocalEngine`
- [x] Complete local `rippflow` CLI release build from `release/wasm` worktree and capture `rippflow wasm doctor`, `inspect-limits`, `policy inspect`, and `governor inspect` evidence
- [x] Commit machine-readable runtime dependency manifest (`docs/runtime-dependency-manifest.json`) and defect/capability gap register (`docs/DEFECT-AND-CAPABILITY-GAP-REGISTER.md`)

## Phase 1 — Shared Foundation & Meridian Scientific Generator
- [x] Establish `rippflow-examples` WASM workspace layout (`shared/`, `ai/`, `deterministic/`, `benchmarks/`, `certification/`, `scripts/`, `docs/`) and update `.gitignore` for generated datasets & build outputs
- [x] Build `shared/meridian-gen`: multithreaded seeded Rust generator ("Meridian Scientific") with Smoke/Small/Standard/Large/Enterprise + custom profiles, 7 physical file formats, configurable defects/duplicates/missing files, streaming manifests, independent ground-truth manifests, checksums, disk-space estimator, marker-safe cleanup, and 10-event on-demand stream
- [x] Build `shared/wasm-guest-common`: pure-Rust `wasm32-wasip2` guest utilities over `rippflow:handler@1.0.0`
- [x] Build `shared/llm-providers`: deterministic mock + fail-closed spending-gated OpenAI-compatible provider broker
- [x] Build `shared/budget-accounting`: atomic concurrent budget reservation/commit/release/retry/cancellation/unknown-timeout-outcome ledger (explicitly labeled `application_level_host_broker`)
- [x] Build `shared/artifact-adapters`: local filesystem + AWS customer-owned IAM-role-connection-compatible S3 contract (zero guest credentials), ETL commit/watermark SQLite adapter, isolated SWE repo/test runner, and Meridian instrument simulator
- [x] Build `shared/failure-injection`: deterministic 11-boundary fault injector
- [x] Build `shared/test-harness` (`rf-broker` + independent `rf-cert-harness`) & `scripts/rf-examples` unified developer task interface + verified Rust & TypeScript polyglot WASM builds

## Phase 2 — Deterministic Workloads
- [x] **App 02 — Million-File Processing Pipeline (`deterministic/million-file-processing`):** Rust `wasm32-wasip2` (`228 KiB`), 4 unit tests, 10/10 scenarios PASS (incl. 1,000-file / 100-shard Small profile in `177 ms` SQLite edge run, 914 `.msz` independently decoded & CRC-32 verified, durable vs ephemeral bit-for-bit equivalence)
- [x] **App 04 — Enterprise Data ETL (`deterministic/enterprise-etl`):** Rust `wasm32-wasip2` (`274 KiB`), 5 unit tests, 10/10 scenarios PASS (full + incremental batch-2, 50 late arrivals, pre/post-commit crash fencing proving zero lost records & zero premature watermark advance, bit-for-bit deterministic output across 2-shard & 4-shard topologies)

## Phase 3 — AI Workloads
- [x] **App 06 — AI Model Evaluation & Benchmarking (`ai/model-evaluation`):** **Polyglot Rust (`195 KiB`) + TypeScript (`11.0 MiB`) WASM**, 9 unit tests, 10/10 scenarios PASS (all 7 eval categories × 3 models, 4-worker concurrent budget contention with 0 overshoot, conservative timeout retention, 429 retry, 503 fallback, selective rerun, live provider fail-closed)
- [x] **App 01 — Autonomous Software Engineering Agent (`ai/software-engineering-agent`):** Rust `wasm32-wasip2` (`178 KiB`), 4 unit tests, 9/9 scenarios PASS (iterative `rework` self-correction loop, isolated synthetic Meridian calibrator repo, 403 unauthorized tool rejection, idempotent LLM crash recovery, authenticated HMAC `async_tool` approval, duplicate/conflict/forged callback defense, live SIGTERM cancellation)

## Phase 4 — Long-Running & Edge Workloads
- [x] **App 03 — Insurance Claims Processing (`ai/insurance-claims`):** **Polyglot Rust (`245 KiB`) + TypeScript (`11.0 MiB`) WASM**, 12 unit tests, 10/10 scenarios + 10-claim smoke batch PASS (advisory LLM extraction + deterministic TS policy rules engine, zero autonomous binding LLM decisions, missing/contradictory evidence detection, durable evidence & adjuster approval waits, timeout escalation)
- [x] **App 05 — Industrial Equipment Diagnostics (`ai/equipment-diagnostics`):** Dual Rust `wasm32-wasip2` (`149 KiB` air-gapped `offline_diag.wasm` with `httpOutbound.enabled: false` + `188 KiB` `cloud_diag.wasm`), 9 unit tests, 9/9 scenarios PASS (empirical `WASM_CAPABILITY_DENIED` offline boundary proof, `41.5 ms` standalone offline SQLite edge run, `32.6 ms` crash recovery, outage degradation, technician ack callback, unresolved escalation, zero autonomous actuation)

## Phase 5 — Certification, Failure Injection & Benchmarks
- [x] Execute all 6 apps through actual `release/wasm` `rippflow` CLI (`dev` & `edge run/recover --db`) — 58/58 scenarios PASS
- [x] Complete 17-capability WASM Runtime Certification Matrix (`certification/WASM-CERTIFICATION-MATRIX.md` & `.json`)
- [x] Execute 11/11 adversarial security & resource-limit probes (`allPassed: true`) and 5/5 `rippflow-core` replay & cross-guest isolation suite (`6.91 s`, PASS)
- [x] Produce reproducible local performance & cost benchmarks (`benchmarks/BENCHMARK-REPORT.md` & `.json`)
- [x] Correct genuine CLI defect (`--max-invocations`, `--tenant`) in isolated branch `feat/rf-examples-01-cli-wasm` (`eefb0a97`) and record all 10 findings in `docs/DEFECT-AND-CAPABILITY-GAP-REGISTER.md`

## Phase 6 — Local Release Readiness & Hygiene Audit
- [x] Validate clean `scripts/rf-examples build && scripts/rf-examples validate && scripts/rf-examples clean` cycle
- [x] Verify dependency pins (`docs/runtime-dependency-manifest.json`) & zero permanent path dependencies in distributable packages
- [x] Complete all 7 app READMEs, catalog (`README.md`), Cloud IAM docs, and Local Release-Readiness Report (`docs/LOCAL-RELEASE-READINESS-REPORT.md`)
- [x] Complete P0 CLI, Documentation, and Docs UI audits
- [x] Commit cleanly locally as `abarraford-ai` with spotless `git status` across all worktrees and untouched primary checkouts (zero remote pushes/merges/deploys)

## RF-EXAMPLES-07 — Autonomous Software Supply Chain Security & Nightly Maintenance
- [x] Extend shared SQLite registry (`SupplyChainRegistryAdapter`), LLM primary + independent reviewer mock domains, `rf-broker` `/v1/supply-chain/*` routes, and independent `rf-cert-harness verify-supply-chain` verifier (11/11 shared tests PASS)
- [x] Build live pinned worktree inventory extractor (`collectors/build_inventory.py`, 32 components across all 9 categories explicitly separating `deployedVersion` vs `repoVersion`) & 8-feed collector interface + synthetic fixtures (`advisories-mixed`, `clean`, `patch-update`, `feed-failure`)
- [x] Implement polyglot WASM guests: Rust `supply_chain_rust.wasm` (`310 KiB`, deterministic SemVer matching, multi-source dedup, 7-class event-driven pre-triage, prompt-injection sanitization, dual-model investigation, 8-point Wasmtime AOT vs Guest plan) + TypeScript `reporter_ts.wasm` (`11.0 MiB`, event-driven notification gating & `NO_NOTIFICATION_REQUIRED` clean-scan suppression, Markdown/JSON/email/trend report generation)
- [x] Create `workflow.yaml` (`controls validate` PASS), `workflow.json` (`edge validate` PASS), human-gated `workflow.remediation.yaml` (`controls validate` PASS, zero auto-merge/deploy), `schedule.json` (`02:00 UTC`, all live switches disabled), `docs/sample-nightly-report.md`, `cloud-deployment.md`, and `README.md`
- [x] Certify all **17/17 scenarios** (critical Wasmtime host vuln, guest-only dep, unaffected version, 5-feed dedup, clean scan `NO_NOTIFICATION_REQUIRED`, patch update, conflicting LLM review, prompt-injection defense + read-only repo 403, LLM 503 failover, budget exhaustion + conservative timeout retention, parallel restart recovery, duplicate schedule event, failed feed collection, email failure retry, duplicate notification suppression, unauthorized remediation/risk acceptance 403, live worktree inventory)
- [x] Integrate App 07 into `scripts/rf-examples`, `certification/run_certification_matrix.py`, `benchmarks/run_benchmarks.py`, `README.md`, and commit cleanly locally as `abarraford-ai`
