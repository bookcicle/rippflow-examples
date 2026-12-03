# RF-EXAMPLES-01 + RF-EXAMPLES-07 — Local Release-Readiness Report

**Date:** 2026-12-03  
**Worktree Isolation Root:** `/mnt/barraford/projects/rust-lambda/.worktrees/rf-examples-01/`  
**Status:** **LOCAL RELEASE READY (100% local + clean-checkout verification passed across all 7 apps, 11 WASM components, 76 scenarios, and all 3 P0 audits; zero remote pushes, merges, cloud deployments, real emails, or paid API calls performed)**

---

## 1. Repository & Branch Inventory (All 5 Isolated Worktrees)

| Repository | Base Ref | Pinned Base SHA | Isolated Worktree Branch | Companion Local Commits | Primary Checkout Status |
|---|---|---|---|---|---|
| `bookcicle/rippflow-core` | `origin/release/wasm` | `68b14ded6fd8ef4537602872c151bea138b10f6a` | `feat/rf-examples-01-core-wasm` | 1 (`7b55028e`: persist `max_invocations` in SQLite checkpoints & honor across `resume_task`) | Untouched (`main` @ `433fe55`) |
| `bookcicle/rippflow-cli` | `origin/release/wasm` | `ace646e4b7cf89a2319e11c5f7ddebd678145b97` | `feat/rf-examples-01-cli-wasm` | 2 (`eefb0a97`: `--max-invocations`/`--tenant`; `471d2053`: preserve persisted cap across `edge recover`/`daemon` + bidirectional CLI test) | Untouched (`main` @ `422e5c8`) |
| `bookcicle/rippflow-docs` | `origin/release/wasm` | `b39982056e183a6f0c040380a16607e8c4f76114` | `feat/rf-examples-01-docs-wasm` | 1 (`d1d69220`: 7-app public WASM guide + developer journey + App 07 local/synthetic disclosures) | Untouched (`main` @ `5487f25`) |
| `bookcicle/ui` | `origin/release/wasm` | `e1a9f2339364bd6e10b46be17101925f46ee8950` | `feat/rf-examples-01-ui-wasm` | 1 (`95550cb81`: `/docs/examples/wasm-enterprise/` catalog, nav/search/sitemap links, tests, & immutable additive cohort `rippflow-wasm-examples-rf01-20261203`) | Untouched (`main` @ `4f02fa857`) |
| `bookcicle/rippflow-examples` | `origin/main` | `3615ae320157cbcfc1cebe15513e60afd4e66070` | `feat/rf-examples-01-wasm-sandbox` | 3 (`0f7026b` RF-EXAMPLES-01 + `0669dca` RF-EXAMPLES-07 + pre-push remediation commit) | Untouched (`main` @ `6d837c1` + untracked files preserved) |

- Parallel worktrees (`rf-wasm-03-integrated-manifest`, `rf-cust-deploy-01`, etc.): **100% untouched**.
- Distributable package hygiene: **Zero permanent path dependencies** from `rippflow-examples` into `rippflow-core` or `rippflow-cli`.

## 2. Exact Runtime & Locked Toolchain Revisions

- **WIT ABI Contract:** `rippflow:handler@1.0.0` (`world rippflow-handler`), SHA-256 `7b0463d433a06b6f4265c5d0fc21fe70f893b0a895299a2f4fce026b1c0349e8` (`shared/wit/rippflow-handler-1.0.0.wit`)
- **Embedded Engine:** Wasmtime `49.0.7`, `linux-x64` engine fingerprint `02edd10a439355c8b1bcbd92f51de7cb7153c3969e1837fef08d54767a8c4f89`
- **Pinned Toolchains & Locked Dependencies:**
  - **Rust `1.100.1`** (`wasm32-wasip2`, `wit-bindgen 0.57.1`), consolidated workspace `Cargo.lock` (`--locked`) + canonical `RUSTFLAGS="--remap-path-prefix=<REPO_ROOT>=/rf-src --remap-path-prefix=<CARGO_HOME>=/cargo"` — **100% path-independent bit-for-bit deterministic `.wasm` SHA-256 digests** verified across distinct checkout directories (`/mnt/barraford/...` vs clean `/tmp/rf-clean-checkout-repro`).
  - **Node.js `v24.14.1`** (`stripTypeScriptTypes` + `@bytecodealliance/componentize-js 0.24.0` with `disableFeatures: ['http', 'fetch-event']`), installed strictly via `npm ci --no-audit --no-fund` from committed `package-lock.json` lockfiles across all 3 TS guests (`ai/model-evaluation/guest-ts`, `ai/insurance-claims/guest-ts`, `ai/software-supply-chain-security/guest-ts`). Because upstream Wizer/StarlingMonkey pre-initialization runs inside a randomized temp directory (`Math.random()` in `prepWorkDir()`), TS `.wasm` bytes vary slightly across invocations; `scripts/rf-examples build --verify-certified-digests` enforces fail-closed verification of every TS guest's deterministic `sourceBundleSha256` + `packageLockSha256` against `certification/certified-wasm-digests.json` plus `rippflow wasm validate` BEFORE any `--sync-wizer-pins` step.

## 3. Compiled WASM Artifacts (11 Components Across 7 Reference Applications)

Authoritative certified digest manifest: [`certification/certified-wasm-digests.json`](../certification/certified-wasm-digests.json).

| # | Application | Artifact | Language | Size | Reproducibility Policy & Certified Digest |
|---|---|---|---|---:|---|
| 01 | `ai/software-engineering-agent` | `dist/handler.wasm` | Rust (`wasm32-wasip2`) | `182,477 B` | **Strict bit-for-bit SHA-256:** `ddfb1fa8b9c6af313d974db162c92a692f5fe661beef8a1091ca3c159bea5244` |
| 02 | `deterministic/million-file-processing` | `dist/handler.wasm` | Rust (`wasm32-wasip2`) | `233,773 B` | **Strict bit-for-bit SHA-256:** `7ea04a17c016e4ab0829c562415397662efaaba7628bc5b0e0def6d811d0faeb` |
| 03 | `ai/insurance-claims` | `dist/claims_rust.wasm` | Rust (`wasm32-wasip2`) | `250,646 B` | **Strict bit-for-bit SHA-256:** `78768304ec7393f6e96caeb25cee548d59df992fdb524f102ed7fd969f273b85` |
| 03 | `ai/insurance-claims` | `dist/policy_ts.wasm` | TypeScript (`componentize-js`) | `11,481,446 B` | **Source+WIT+Lockfile SHA-256:** `a05cf5880d663c39...` (`package-lock.json`: `f5a9969a98015330...`) + `wasm validate` PASS |
| 04 | `deterministic/enterprise-etl` | `dist/handler.wasm` | Rust (`wasm32-wasip2`) | `280,900 B` | **Strict bit-for-bit SHA-256:** `d9fcea7faf2f5da5d389c39713263e9e7a9858a193b137da24c3bed54de4ab50` |
| 05 | `ai/equipment-diagnostics` | `dist/offline_diag.wasm` | Rust (`wasm32-wasip2`, air-gapped) | `152,372 B` | **Strict bit-for-bit SHA-256:** `fcf8539e5881f07ccd0539c320a61fb634fe259c12f95d45266ca4d41e38162d` |
| 05 | `ai/equipment-diagnostics` | `dist/cloud_diag.wasm` | Rust (`wasm32-wasip2`) | `191,552 B` | **Strict bit-for-bit SHA-256:** `8f0b13f1a4d981138495af23d100dd1e2b5b17b677594b9c697b35625117ff36` |
| 06 | `ai/model-evaluation` | `dist/evaluator_rust.wasm` | Rust (`wasm32-wasip2`) | `199,215 B` | **Strict bit-for-bit SHA-256:** `b84113f31dac9a975b723aa43d52416dece9a3b30dd2c06242d931af89ebc7de` |
| 06 | `ai/model-evaluation` | `dist/scorer_ts.wasm` | TypeScript (`componentize-js`) | `11,492,922 B` | **Source+WIT+Lockfile SHA-256:** `73267b34f7062470...` (`package-lock.json`: `92dcf04a472d275d...`) + `wasm validate` PASS |
| 07 | `ai/software-supply-chain-security` | `dist/supply_chain_rust.wasm` | Rust (`wasm32-wasip2`) | `320,172 B` | **Strict bit-for-bit SHA-256:** `78f740ef0b4cce896367738ae58ed2a0975836b62f06cdaebb0bdce79a7576ca` |
| 07 | `ai/software-supply-chain-security` | `dist/reporter_ts.wasm` | TypeScript (`componentize-js`) | `11,528,173 B` | **Source+WIT+Lockfile SHA-256:** `b9d00a3846b7bab5...` (`package-lock.json`: `e99a6dbf5a1deef8...`) + `wasm validate` PASS |

## 4. Verification Summary (Including Pre-Push Review Remediations)

1. **[P1] Clean-Checkout CI, Locked Dependencies & Pre-Refresh Certified Digest Verification:**
   - Added `validate-wasm-portfolio` job in `.github/workflows/examples-validation.yml` pinned to Rust `1.100.1` (`wasm32-wasip2`), Node `24.14.1`, and companion Core (`7b55028e`), CLI (`471d2053`), and Docs (`d1d69220`) SHAs.
   - Committed `package-lock.json` for all 3 TS guests (`npm ci`), consolidated all 8 Rust WASM guests into the locked root workspace `Cargo.lock` (`cargo build --locked`), and stopped silent manifest rewriting in `scripts/rf-examples build`.
   - **Clean-checkout proof:** Exported repository (excluding `target/`, `dist/*.wasm`, `node_modules/`) into `/tmp/rf-clean-checkout-repro` and verified `scripts/rf-examples build --clean-npm --verify-certified-digests` passed 8/8 Rust bit-for-bit SHA-256 + 3/3 TS source+WIT+lockfile SHA-256 with ZERO changes to `handlers*.json`, followed by `--sync-wizer-pins` and `scripts/rf-examples validate` (7/7 PASS).
2. **[P1] App 07 Fenced Schedule Lease Expiry & Reclaim:**
   - Added `lease_epoch`, `lease_expires_at_ms`, and `reclaimed_from_run_id` to `sc_scan_runs` in `shared/artifact-adapters/src/supply_chain.rs` with atomic `BEGIN IMMEDIATE` TTL-based fenced reclaim (`ABANDONED_RECLAIMED`) and HTTP `409` `LEASE_FENCED_OUT` enforcement on stale writers in `complete_schedule_slot`.
   - Verified via unit test `supply_chain::tests::reclaims_abandoned_expired_schedule_slot_and_fences_stale_writer` (`12/12` shared unit tests PASS) AND end-to-end App 07 **Scenario 18** (`18_abandoned_slot_fenced_reclaim`, confirming active unexpired overlap rejection `OVERLAPPING_SCAN_IN_PROGRESS`, abandoned slot transition to `ABANDONED_RECLAIMED`, later nightly slot admission/completion with `leaseEpoch == 2`, and HTTP `409 LEASE_FENCED_OUT` rejection of stale writer).
3. **[P1] Hardened Sandbox Certification (Positive Controls + Exact Structured Diagnostics):**
   - Strengthened `certification/run_certification_matrix.py` to execute **2 positive controls** (`positiveControlGuestExecuted`, `positiveControlHttpCapGuestExecuted`) verifying `rippflow dev --handlers handlers.json` reaches guest execution (`exitCode == 0`, `status == "completed"`, `echoMode == "echo"`), plus **12 exact-diagnostic probes** verifying `error.code` and exact sandbox/limit tokens (`WASM_UNAUTHORIZED_IMPORT`, `WASM_ARTIFACT_INTEGRITY_MISMATCH`, `WASM_PRECOMPILED_ARTIFACT_REJECTED`, `WASM_MEMORY_LIMIT_EXCEEDED` `33554432`, `WASM_FUEL_EXHAUSTED` `50000000`, default-deny HTTP, SSRF `169.254.169.254` allowlist denial with HTTP enabled, `FS_ACCESS_DENIED`, `RAW_SOCKET_DENIED`, `__signingKey` internal context denial, `X-Rippflow-Auth` forged header denial with HTTP enabled, and `envVarCount == 0`): **14/14 PASS**.
4. **[P2] Persisted `max_invocations` Cap Across `edge run` / `edge recover`:**
   - Persisted nullable `max_invocations` column in SQLite `rippflow_tasks` (`rippflow-core` `7b55028e`) and wired explicit `--max-invocations` override tracking in `rippflow-cli` (`471d2053`, including `edge-runtime/src/linux.rs`).
   - Verified BOTH directions (`< 1000` cap retained on default recovery instead of silently expanding to `1000`; `> 1000` cap preserved on default recovery past invocation `1000`; explicit override works when requested):
     - `rippflow-core` `rf_edge_01_embedded_runtime_test`: **10/10 PASS** (incl. `test_edge_recovery_preserves_persisted_max_invocations_both_directions`)
     - `rippflow-core` `sqlite_store::tests`: **2/2 PASS**
     - `rippflow-cli` `edge::tests`: **3/3 PASS** (incl. `edge_run_and_recover_preserve_persisted_max_invocations_both_directions`)
5. **Workspace & Full Portfolio Certification:**
   - Root workspace (`cargo build --locked --bins && cargo test --locked --workspace`): **39/39 PASS** (legacy handlers + all 8 Rust WASM guests).
   - Shared foundation (`cargo test --locked --release --manifest-path shared/Cargo.toml`): **12/12 PASS**.
   - Core replay & cross-guest isolation (`rippflow-core::wasm_round3_replay_and_c2c_isolation_suite`, release mode): **5/5 PASS** (`6.79 s`).
   - Full 7-application E2E & failure-injection suite (`python3 certification/run_certification_matrix.py`): **7/7 apps / 76/76 scenarios + 10-claim smoke batch PASS** with independent `rf-cert-harness` reconciliation (`software-engineering-agent` 9, `million-file-processing` 10, `insurance-claims` 10 + 10-claim batch, `enterprise-etl` 10, `equipment-diagnostics` 9, `model-evaluation` 10, `software-supply-chain-security` 18).
   - Certification matrix & benchmarks: [`certification/WASM-CERTIFICATION-MATRIX.md`](../certification/WASM-CERTIFICATION-MATRIX.md) ([JSON](../certification/wasm-certification-matrix.json)) and [`benchmarks/BENCHMARK-REPORT.md`](../benchmarks/BENCHMARK-REPORT.md) ([JSON](../benchmarks/benchmark-results.json)).

## 5. P0 Repository Audit Record (CLI, Documentation, and Docs UI — All Closed)

1. **CLI Audit (`bookcicle/rippflow-cli` & `bookcicle/rippflow-core`):**
   - **Reviewed:** `rippflow-cli/src/edge.rs`, `rippflow-cli/edge-runtime/src/linux.rs`, `rippflow-cli/src/wasm_cli.rs`, `rippflow-cli/src/handler.rs`, `rippflow-cli/src/engine.rs`, `rippflow-core/src/edge/executor.rs`, `rippflow-core/src/edge/sqlite_store.rs`, `rippflow-examples/README.md`.
   - **Changes made:**
     - `rippflow-core` (`feat/rf-examples-01-core-wasm`, commit `7b55028e`): persisted `max_invocations` in `rippflow_tasks` and enforced persisted cap on `EdgeExecutor::resume_task` unless explicitly overridden.
     - `rippflow-cli` (`feat/rf-examples-01-cli-wasm`, commits `eefb0a97` + `471d2053`): added `--max-invocations` and `--tenant` on `edge run`/`recover`/`daemon` and wired explicit override presence into `EdgeExecutor`.
     - `rippflow-examples/README.md`: pinned exact tested companion CLI (`471d2053`) and Core (`7b55028e`) revisions in Quick Start / Prerequisites alongside older `origin/release/wasm` (`ace646e4`) compatibility behavior.
   - **Verification (current + older-version compatibility):**
     - Current companion CLI (`471d2053` + Core `7b55028e`): `cargo test --test rf_edge_01_embedded_runtime_test` (10/10 PASS), `cargo test --bin rippflow edge::tests` (3/3 PASS), `cargo check --manifest-path edge-runtime/Cargo.toml --features sqlite,license` (PASS), `scripts/rf-examples validate` (7/7 PASS), `certification/run_certification_matrix.py` (7/7 apps, 76/76 scenarios, 14/14 probes PASS).
     - Older `origin/release/wasm` CLI (`ace646e4` + Core `68b14ded`, tested in isolated detached worktree): `scripts/rf-examples validate` **7/7 PASS**, `rippflow edge validate` **PASS**, while `edge run --max-invocations 2000` and `edge run --tenant edge-local` fail closed with exit `1` (`unknown edge option '--max-invocations'` / `unknown edge option '--tenant'`), confirming why the companion CLI pin is required for >1,000-invocation SQLite edge runs and persisted-cap recovery.
   - **Tracked non-blocking CLI gaps:** `GAP-01`, `GAP-02`, `GAP-04`, `GAP-05`, `GAP-08`, `GAP-09`, `GAP-10` documented in [DEFECT-AND-CAPABILITY-GAP-REGISTER.md](DEFECT-AND-CAPABILITY-GAP-REGISTER.md) (`GAP-03` CLI/Core `max_invocations` resolved).

2. **Documentation Audit (`bookcicle/rippflow-docs` & `bookcicle/rippflow-examples`):**
   - **Reviewed:** `bookcicle/rippflow-docs` (`docs/public/wasm-runtime.md`, `docs/wasm/11-developer-journey-and-examples.md`) and `bookcicle/rippflow-examples` (`README.md`, all 7 app `README.md` + `cloud-deployment.md`, `docs/LOCAL-RELEASE-READINESS-REPORT.md`, `docs/DEFECT-AND-CAPABILITY-GAP-REGISTER.md`, `docs/runtime-dependency-manifest.json`, `certification/certified-wasm-digests.json`).
   - **Changes made:**
     - `bookcicle/rippflow-docs` (`feat/rf-examples-01-docs-wasm`, commit `d1d69220`): updated `docs/public/wasm-runtime.md` (Section 5) and `docs/wasm/11-developer-journey-and-examples.md` (Section 11.7) with all 7 WASM-first enterprise reference applications, clean-checkout digest verification commands, companion CLI/Core compatibility (`471d2053`/`7b55028e` vs `ace646e4`), deferred Cloud WASM (`wasm-runtime-v1`) boundary, and explicit App 07 disclosure (**synthetic advisory fixtures**, **simulated local email delivery**, **disabled live nightly scheduling**, and **disabled repository mutations**).
     - `bookcicle/rippflow-examples`: synchronized `README.md`, `docs/LOCAL-RELEASE-READINESS-REPORT.md`, `docs/DEFECT-AND-CAPABILITY-GAP-REGISTER.md`, and `docs/runtime-dependency-manifest.json` cleanly to all 7 apps / 11 components / 76 scenarios.
   - **Verification:** Verified all relative Markdown links in `rippflow-docs` (`[OK]`), verified `examples-validation.yml` YAML syntax (`WORKFLOW YAML VALID`) and public repository hygiene grep (`HYGIENE CHECK PASSED`).

3. **Docs UI Audit (`bookcicle/ui`):**
   - **Reviewed:** `bookcicle/ui` (`src/rippflow/docsExamples.mjs`, `src/rippflow/docsEnvironments.mjs`, `src/rippflow/docsContent.mjs`, `tests/rippflow-deployment-docs.test.mjs`, `scripts/rippflow/assert-docs-build.mjs`, `.github/workflows/rippflow-execution-environments.yml`).
   - **Changes made (`feat/rf-examples-01-ui-wasm`, commit `95550cb81`):**
     - Added customer-facing Docs UI catalog page `/docs/examples/wasm-enterprise/` (`src/rippflow/docsExamples.mjs`) covering all 7 WASM-first enterprise reference applications, clean-checkout digest verification commands, companion CLI/Core compatibility, App 07 synthetic/simulated/disabled-live-scheduling disclosures, and deferred Cloud WASM (`wasm-runtime-v1`) gating.
     - Wired navigation & cross-links from both `/docs/examples/` and `/docs/wasm-runtime/` (`src/rippflow/docsEnvironments.mjs`) while preserving the `<= 300` word prose gate.
     - Added content/navigation/search/sitemap assertions in `tests/rippflow-deployment-docs.test.mjs` and immutable additive acceptance cohort `docs/acceptance/rippflow-wasm-examples-rf01-20261203/` (leaving `rippflow-wasm-w14-closure-20261202/` untouched) wired into `.github/workflows/rippflow-execution-environments.yml`.
   - **Verification:**
     - `npm run build:rippflow:prod`: **PASS**
     - `npm run assert:rippflow:docs`: **PASS** (`Verified 59 documentation pages (production mode), internal links, anchors, downloads and 334 search records`; prose `<= 300` words on all ordinary pages)
     - `npm run test:rippflow`: **47/47 PASS**
     - `node --test tests/rippflow-deployment-docs.test.mjs`: **13/13 PASS** (including new `RF-EXAMPLES-01+07` content, link, search, and sitemap assertions)
     - Built `dist-rippflow/docs/examples/wasm-enterprise/index.html` active sidebar nav (`aria-current="page"`), App 07 disclosures, `dist-rippflow/docs-search.json` (4 indexed section records), and `sha256sum -c` + superset checks: **PASS**

## 6. Next Steps Upon Explicit Push / PR Authorization

1. Open coordinated companion PRs (authored by `abarraford-ai`, review requested from `abarrafo`) across:
   - `bookcicle/rippflow-core` (`feat/rf-examples-01-core-wasm`, `7b55028e`) -> `release/wasm`
   - `bookcicle/rippflow-cli` (`feat/rf-examples-01-cli-wasm`, `eefb0a97` + `471d2053`) -> `release/wasm`
   - `bookcicle/rippflow-docs` (`feat/rf-examples-01-docs-wasm`, `d1d69220`) -> `release/wasm`
   - `bookcicle/ui` (`feat/rf-examples-01-ui-wasm`, `95550cb81`) -> `release/wasm`
   - `bookcicle/rippflow-examples` (`feat/rf-examples-01-wasm-sandbox`) -> `main` (or `release/wasm` once created)
2. Prioritize resolving `GAP-08` (`WasmRuntimeGovernor` HTTP concurrency retryability vs `LocalEngine` 8-worker fan-out), `GAP-02` (WASM `async_continuation` suspension in CLI/Edge), and `GAP-01` (wiring `WorkflowControlState` budgets into `LocalEngine`/`EdgeExecutor`).
3. Once Cloud Controller advertises `wasm-runtime-v1` and `release/1.11.0-replayable` consolidates onto `release/wasm`, execute all seven reference applications unmodified as Cloud Durable and Cloud Replayable acceptance workloads.
