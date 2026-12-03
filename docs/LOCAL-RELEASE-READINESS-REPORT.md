# RF-EXAMPLES-01 — Local Release-Readiness Report

**Date:** 2026-12-03  
**Worktree Isolation Root:** `/mnt/barraford/projects/rust-lambda/.worktrees/rf-examples-01/`  
**Status:** **LOCAL RELEASE READY (100% local verification passed; zero remote pushes, merges, cloud deployments, or paid API calls performed)**

---

## 1. Repository & Branch Inventory

| Repository | Base Ref | Pinned Commit SHA | Isolated Worktree Branch | Local Commits | Primary Checkout Status |
|---|---|---|---|---|---|
| `bookcicle/rippflow-core` | `origin/release/wasm` | `68b14ded6fd8ef4537602872c151bea138b10f6a` | `feat/rf-examples-01-core-wasm` | 0 (clean) | Untouched (`main` @ `433fe55`) |
| `bookcicle/rippflow-cli` | `origin/release/wasm` | `ace646e4b7cf89a2319e11c5f7ddebd678145b97` | `feat/rf-examples-01-cli-wasm` | 1 (`eefb0a97`, `--max-invocations` / `--tenant`) | Untouched (`main` @ `422e5c8`) |
| `bookcicle/rippflow-docs` | `origin/release/wasm` | `b39982056e183a6f0c040380a16607e8c4f76114` | `feat/rf-examples-01-docs-wasm` | 0 (clean) | Untouched (`main` @ `5487f25`) |
| `bookcicle/ui` (ref pin) | `origin/release/wasm` | `e1a9f2339` | *(read-only pin)* | — | Untouched (`main` @ `4f02fa857`) |
| `bookcicle/rippflow-examples` | `origin/main` | `3615ae320157cbcfc1cebe15513e60afd4e66070` | `feat/rf-examples-01-wasm-sandbox` | 1 (all RF-EXAMPLES-01 deliverables) | Untouched (`main` @ `6d837c1` + untracked files preserved) |

- Parallel worktrees (`rf-wasm-03-integrated-manifest`, `rf-cust-deploy-01`, etc.): **100% untouched**.
- Distributable package hygiene: **Zero permanent path dependencies** from `rippflow-examples` into `rippflow-core` or `rippflow-cli`.

## 2. Exact Runtime & SDK Revisions

- **WIT ABI Contract:** `rippflow:handler@1.0.0` (`world rippflow-handler`), SHA-256 `7b0463d433a06b6f4265c5d0fc21fe70f893b0a895299a2f4fce026b1c0349e8` (`shared/wit/rippflow-handler-1.0.0.wit`)
- **Embedded Engine:** Wasmtime `49.0.7`, `linux-x64` engine fingerprint `02edd10a439355c8b1bcbd92f51de7cb7153c3969e1837fef08d54767a8c4f89`
- **Host Toolchains Verified (`rippflow wasm doctor --lang all --json`):**
  - Rust `1.100.1` (`wasm32-wasip2`, `wit-bindgen 0.57.1`) — **native build & execution ready** (bit-for-bit deterministic `.wasm` digests across rebuilds)
  - TypeScript / Node.js `v24.14.1` (`stripTypeScriptTypes` + `@bytecodealliance/componentize-js ^0.24.0` with `disableFeatures: ['http', 'fetch-event']`) — **native build & execution ready** (note: Wizer pre-init timestamps vary across fresh builds; `scripts/rf-examples build` compiles, validates, and refreshes `handlers.json` pins cleanly)

## 3. Compiled WASM Artifacts (11 Components Across 7 Reference Applications)

| # | Application | Artifact | Language | Size | Bit-Reproducible SHA-256 / Latest Validated Pin |
|---|---|---|---|---:|---|
| 01 | `ai/software-engineering-agent` | `dist/handler.wasm` | Rust (`wasm32-wasip2`) | `182,493 B` | `5c94359e57f4a6127a16af8f75d89badb321119b75d0552ffc2cc81c591475be` |
| 02 | `deterministic/million-file-processing` | `dist/handler.wasm` | Rust (`wasm32-wasip2`) | `233,837 B` | `6dc1ace223636dbd89891de8c9983e46dd62f27a43fc4a0ede98edeffb972f63` |
| 03 | `ai/insurance-claims` | `dist/claims_rust.wasm` | Rust (`wasm32-wasip2`) | `250,678 B` | `7df562ecc8780b21108d2a7289a1a75c3ce2169f09d01af3e5a94d3706dbaeb3` |
| 03 | `ai/insurance-claims` | `dist/policy_ts.wasm` | TypeScript (`componentize-js`) | `11,481,503 B` | `656562e710134159...` (refreshed by `scripts/rf-examples build`) |
| 04 | `deterministic/enterprise-etl` | `dist/handler.wasm` | Rust (`wasm32-wasip2`) | `280,916 B` | `aa440c3cd3ba733e8dfc96dbea12993f45de649a56af6969b427441f7460e9a2` |
| 05 | `ai/equipment-diagnostics` | `dist/offline_diag.wasm` | Rust (`wasm32-wasip2`, air-gapped) | `152,372 B` | `2cb77e54f3c5c024fd6efcfac13253f032b7f6d9ab697358ee1df1032975675b` |
| 05 | `ai/equipment-diagnostics` | `dist/cloud_diag.wasm` | Rust (`wasm32-wasip2`) | `191,568 B` | `5682e509f875b2a22530576a19320ad9d87106bf0648bdeb0a403e8c21b8d782` |
| 06 | `ai/model-evaluation` | `dist/evaluator_rust.wasm` | Rust (`wasm32-wasip2`) | `199,199 B` | `634713c3b5d312dc4b4e6ed47efabbcbdede581d4137db3f3695229ee24e604c` |
| 06 | `ai/model-evaluation` | `dist/scorer_ts.wasm` | TypeScript (`componentize-js`) | `11,492,903 B` | `9ac15c46af5b03c5...` (refreshed by `scripts/rf-examples build`) |
| 07 | `ai/software-supply-chain-security` | `dist/supply_chain_rust.wasm` | Rust (`wasm32-wasip2`) | `317,735 B` | `abd83ab6aebd5cff...` |
| 07 | `ai/software-supply-chain-security` | `dist/reporter_ts.wasm` | TypeScript (`componentize-js`) | `11,528,605 B` | `c46c280c707b2420...` (refreshed by `scripts/rf-examples build`) |

## 4. Verification Summary

- **Shared Foundation Unit Tests (`cargo test --release --manifest-path shared/Cargo.toml`):** 11/11 passed (`meridian-gen`, `budget-accounting`, `failure-injection`, `llm-providers`, `artifact-adapters` incl. `supply_chain`).
- **Meridian Scientific Generator (`meridian-gen`) + Live Supply Chain Inventory (`collectors/build_inventory.py`):** Smoke/Small/Enterprise estimator + 32-component live pinned worktree inventory across all 9 categories verified.
- **Guest Unit Tests:** 44/44 passed across all Rust (`cargo test`) and TypeScript (`npm test`) guest crates.
- **CLI Companion Fix Tests (`cargo test --release --bin rippflow edge::tests`):** 2/2 passed.
- **Adversarial WASM Security & Resource-Limit Suite:** 11/11 passed (`unauthorizedImportRejected`, `tamperedSha256Rejected`, `fakeElfRejected`, `memoryLimitEnforced`, `fuelLimitEnforced`, `unauthorizedHttpDenied`, `hostFilesystemDenied`, `rawSocketDenied`, `internalContextDenied`, `forgedAuthHeaderDenied`, `hostEnvZeroVarsExposed`).
- **Core Replay & Cross-Guest Isolation Suite (`rippflow-core::wasm_round3_replay_and_c2c_isolation_suite`):** 5/5 passed in `6.96 s` (including `p1_r3_a_replay_http_receipt_enforcement_zero_network_side_effects` and `c2c_01_through_c2c_30_concurrent_isolation_and_host_boundary`).
- **End-to-End Application & Failure-Injection Suites:** **75/75 scenarios + 10-claim smoke batch PASS** across all 7 reference apps (incl. all 17 RF-EXAMPLES-07 security intelligence, event-driven notification, and remediation-gate scenarios), with independent ground-truth reconciliation via `rf-cert-harness`.
- **Certification Matrix & Reproducible Benchmarks:** Committed in `certification/WASM-CERTIFICATION-MATRIX.md` ([JSON](../certification/wasm-certification-matrix.json)) and `benchmarks/BENCHMARK-REPORT.md` ([JSON](../benchmarks/benchmark-results.json)).

## 5. P0 Repository Audit Record (CLI, Documentation, and Docs UI)

1. **CLI Audit (`bookcicle/rippflow-cli`):**
   - **Reviewed:** `src/wasm_cli.rs`, `src/wasm_dx.rs`, `src/handler.rs`, `src/engine.rs`, `src/edge.rs`, `edge-support/src/invoker.rs`, `edge-support/src/manifest.rs`.
   - **Changes made:** Added `--max-invocations <1..=1000000>` and `--tenant <id>` support to `rippflow edge run` / `edge recover` in isolated worktree branch `feat/rf-examples-01-cli-wasm` (local commit `eefb0a97394a4e1e06a8445118f47baca86b27db`, derived from `origin/release/wasm` `ace646e4`).
   - **Verification:** `cargo fmt -- --check src/edge.rs`, `cargo build --release --bin rippflow`, `cargo test --release --bin rippflow edge::tests` (2 passed, 0 failed), plus full 6-app `scripts/rf-examples validate` and certification matrix against the rebuilt binary.
   - **Tracked non-blocking CLI gaps:** `GAP-01` (runtime `controls:` enforcement), `GAP-02` (WASM `async_continuation` wiring), `GAP-04` (Edge SQLite HTTP receipt store), `GAP-05` (local dev `runtimeGroup` envelope selection), `GAP-08` (8-worker `LocalEngine` vs 4-slot governor HTTP cap), `GAP-09` (`edge recover` default tenant), `GAP-10` (`doctor --handlers --json`) documented in [DEFECT-AND-CAPABILITY-GAP-REGISTER.md](DEFECT-AND-CAPABILITY-GAP-REGISTER.md).

2. **Documentation Audit (`bookcicle/rippflow-docs` & `bookcicle/rippflow-examples`):**
   - **Reviewed:** `bookcicle/rippflow-docs` (`origin/release/wasm` @ `b399820`, `docs/wasm/*`, `docs/public/wasm-runtime.md`) and `bookcicle/rippflow-examples`.
   - **Changes made:** Complete architecture, specification, evidence, cloud IAM deployment, failure-recovery, and developer journey documentation authored inside `rippflow-examples` (`README.md`, 6 app `README.md` + `cloud-deployment.md`, `docs/DEFECT-AND-CAPABILITY-GAP-REGISTER.md`, `docs/CLOUD-IAM-COMPATIBILITY.md`, `docs/runtime-dependency-manifest.json`, `certification/WASM-CERTIFICATION-MATRIX.md`, `benchmarks/BENCHMARK-REPORT.md`).
   - **Conclusion for `bookcicle/rippflow-docs`:** **No direct mutation in this local-only phase** (`origin/release/wasm` preserved intact per RF-EXAMPLES-01 constraints; sync `rippflow-docs` cross-links to the 6 public examples once `release/wasm` and `rippflow-examples` branches are explicitly authorized for push/PR).

3. **Docs UI Audit (`bookcicle/ui`):**
   - **Reviewed:** `bookcicle/ui` (`origin/release/wasm` @ `e1a9f2339`, RF-WASM-02 docs sync PR #1637).
   - **Conclusion:** **No impact in this local-only examples phase** — per RF-EXAMPLES-01 constraints, no remote branches, UI deployments, or public Cloud WASM docs changes are published yet; customer-facing Docs UI links to the six WASM enterprise reference applications should be synced in a companion `bookcicle/ui` PR when `rippflow-examples` `release/wasm` is promoted publicly.

## 6. Recommended Next Steps for Integrating into the WASM Release Process

1. Review local commits on `feat/rf-examples-01-wasm-sandbox` (`rippflow-examples`) and `feat/rf-examples-01-cli-wasm` (`rippflow-cli`, commit `eefb0a97`).
2. Prioritize resolving `GAP-08` (`WasmRuntimeGovernor` HTTP concurrency retryability vs `LocalEngine` 8-worker fan-out), `GAP-02` (WASM `async_continuation` suspension in CLI/Edge), and `GAP-01` (wiring `WorkflowControlState` budgets into `LocalEngine`/`EdgeExecutor`).
3. Add a `release/wasm` CI job in `rippflow-examples` executing `scripts/rf-examples build && scripts/rf-examples validate && scripts/rf-examples smoke` against the pinned `release/wasm` CLI artifact.
4. Once Cloud Controller advertises `wasm-runtime-v1` and `release/1.11.0-replayable` consolidates onto `release/wasm`, run these exact six applications unmodified as Cloud Durable and Cloud Replayable acceptance workloads.
