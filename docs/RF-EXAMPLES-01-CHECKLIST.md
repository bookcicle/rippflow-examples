# RF-EXAMPLES-01 + RF-EXAMPLES-07 — WASM-First Enterprise Reference Applications Checklist (COMPLETE + PRE-PUSH REMEDIATED)

**Worktree Isolation Root:** `/mnt/barraford/projects/rust-lambda/.worktrees/rf-examples-01/`  
**Primary Checkout Preservation:** Verified — all primary checkouts (`rippflow-core`, `rippflow-cli`, `rippflow-docs`, `rippflow-examples`, `bookcicle-ui-mono/ui`) and parallel worktrees (`rf-wasm-03-integrated-manifest`, `rf-cust-deploy-01`, etc.) remain completely untouched.  
**Network / Remote Policy:** Verified — 100% local development & certification (zero remote pushes, merges, cloud deployments, paid API calls, real emails, or customer data).

## Pinned `release/wasm` Runtime Dependency Matrix (All 5 Worktrees)

| Repository | Base Ref | Pinned Base SHA | Isolated Worktree Branch | Companion Local Commit(s) |
|---|---|---|---|---|
| `bookcicle/rippflow-core` | `origin/release/wasm` | `68b14ded6fd8ef4537602872c151bea138b10f6a` | `feat/rf-examples-01-core-wasm` | `7b55028e` (persisted `max_invocations` across `edge recover`) |
| `bookcicle/rippflow-cli` | `origin/release/wasm` | `ace646e4b7cf89a2319e11c5f7ddebd678145b97` | `feat/rf-examples-01-cli-wasm` | `eefb0a97` (`--max-invocations`/`--tenant`) + `471d2053` (persisted cap recovery parity) |
| `bookcicle/rippflow-docs` | `origin/release/wasm` | `b39982056e183a6f0c040380a16607e8c4f76114` | `feat/rf-examples-01-docs-wasm` | `d1d69220` (7-app public WASM guide + App 07 local/synthetic disclosures) |
| `bookcicle/ui` | `origin/release/wasm` | `e1a9f2339364bd6e10b46be17101925f46ee8950` | `feat/rf-examples-01-ui-wasm` | `95550cb81` (`/docs/examples/wasm-enterprise/`, nav/search/sitemap, 60/60 tests, additive cohort) |
| `bookcicle/rippflow-examples` | `origin/main` | `3615ae320157cbcfc1cebe15513e60afd4e66070` | `feat/rf-examples-01-wasm-sandbox` | `0f7026b` + `0669dca` + pre-push remediation commit |

---

## Phases 0–6 — Core Foundation & All 7 WASM-First Enterprise Reference Applications
- [x] **Phase 0:** Isolated worktrees off `origin/release/wasm`, pinned WIT ABI `rippflow:handler@1.0.0`, release CLI build, `docs/runtime-dependency-manifest.json`, `docs/DEFECT-AND-CAPABILITY-GAP-REGISTER.md`
- [x] **Phase 1:** Shared foundation (`meridian-gen`, `wasm-guest-common`, `llm-providers`, `budget-accounting`, `artifact-adapters`, `failure-injection`, `test-harness`) — **12/12 unit tests PASS**
- [x] **App 01 (`ai/software-engineering-agent`):** Rust (`wasm32-wasip2`, `182,477 B`), 9/9 scenarios PASS
- [x] **App 02 (`deterministic/million-file-processing`):** Rust (`wasm32-wasip2`, `233,773 B`), 10/10 scenarios PASS (incl. 1,000-file / 100-shard SQLite edge run)
- [x] **App 03 (`ai/insurance-claims`):** Polyglot Rust (`250,646 B`) + TS (`11.0 MiB`), 10/10 scenarios + 10-claim smoke batch PASS
- [x] **App 04 (`deterministic/enterprise-etl`):** Rust (`wasm32-wasip2`, `280,900 B`), 10/10 scenarios PASS
- [x] **App 05 (`ai/equipment-diagnostics`):** Dual Rust (`152,372 B` air-gapped `httpOutbound: false` + `191,552 B` cloud-assisted), 9/9 scenarios PASS
- [x] **App 06 (`ai/model-evaluation`):** Polyglot Rust (`199,215 B`) + TS (`11.0 MiB`), 10/10 scenarios PASS
- [x] **App 07 (`ai/software-supply-chain-security`):** Polyglot Rust (`320,172 B`) + TS (`11.0 MiB`), **18/18 scenarios PASS** (incl. Scenario 18 fenced lease-expiry reclaim for abandoned nightly slots)

## Pre-Push Review Remediation (All 4 Technical Findings + 3 P0 Release Audits)
- [x] **[P1] Clean-checkout CI, locked dependencies & pre-refresh certified digest verification:** Consolidated all 8 Rust guests into locked root workspace (`--remap-path-prefix` path-independent bit-for-bit SHA-256), committed all 3 TS `package-lock.json` (`npm ci`), created `certification/certified-wasm-digests.json`, stopped silent `handlers.json` rewriting in `scripts/rf-examples build` (`--verify-certified-digests` vs `--sync-wizer-pins` vs `--refresh-pins`), added `validate-wasm-portfolio` job in `.github/workflows/examples-validation.yml`, and verified full clean-checkout build + pre-refresh digest check in `/tmp/rf-clean-checkout-repro`
- [x] **[P1] App 07 fenced schedule lease expiry & reclaim:** Added `lease_epoch`, `lease_expires_at_ms`, and atomic `ABANDONED_RECLAIMED` reclaim + HTTP `409 LEASE_FENCED_OUT` writer fencing in `shared/artifact-adapters/src/supply_chain.rs` + Rust/TS guest propagation; verified by unit test + E2E Scenario 18
- [x] **[P1] Hardened sandbox certification:** Added 2 positive controls (`echoMode == "echo"` via `rippflow dev`) + 12 exact-diagnostic negative/isolation probes (incl. SSRF allowlist denial and `X-Rippflow-Auth` header spoof denial with `httpOutbound: true`): **14/14 PASS** + **5/5** Core replay/C2C suite PASS (`6.79 s`)
- [x] **[P2] Persisted `max_invocations` across `edge run` / `edge recover`:** Persisted nullable `max_invocations` in SQLite `rippflow_tasks` (`rippflow-core` `7b55028e`) and wired explicit override detection in `rippflow-cli` (`471d2053`); verified both `< 1000` and `> 1000` directions via Core (10/10) and CLI (3/3) tests
- [x] **[Release Audit — CLI]:** Pinned companion CLI (`471d2053`) & Core (`7b55028e`) in `README.md`, empirically tested both current CLI and older `origin/release/wasm` (`ace646e4`: 7/7 `validate` PASS, `--max-invocations`/`--tenant` fail closed on `edge run`)
- [x] **[Release Audit — Documentation]:** Updated `rippflow-docs` (`d1d69220`: `docs/public/wasm-runtime.md`, `docs/wasm/11-developer-journey-and-examples.md`) and `rippflow-examples/docs/LOCAL-RELEASE-READINESS-REPORT.md` to 7 apps / 76 scenarios with explicit App 07 synthetic/simulated/disabled-live-scheduling disclosures
- [x] **[Release Audit — Docs UI]:** Updated `bookcicle/ui` (`95550cb81`: `/docs/examples/wasm-enterprise/`, `/docs/examples/`, `/docs/wasm-runtime/`, `tests/rippflow-deployment-docs.test.mjs`, immutable additive cohort `rippflow-wasm-examples-rf01-20261203`), verified `build:rippflow:prod` + `assert:rippflow:docs` (59 pages, 334 search records, `<= 300` word prose) + `test:rippflow` (47/47) + `rippflow-deployment-docs.test.mjs` (13/13)
