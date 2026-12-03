# RF-EXAMPLES-01 + RF-EXAMPLES-07 — WASM-First Enterprise Reference Applications Checklist (COMPLETE + ROUND 1 & ROUND 2 REMEDIATED)

**Worktree Isolation Root:** `/mnt/barraford/projects/rust-lambda/.worktrees/rf-examples-01/`  
**Primary Checkout Preservation:** Verified — all primary checkouts (`rippflow-core`, `rippflow-cli`, `rippflow-docs`, `rippflow-examples`, `bookcicle-ui-mono/ui`) and parallel worktrees (`rf-wasm-03-integrated-manifest`, `rf-cust-deploy-01`, etc.) remain completely untouched.  
**Network / Remote Policy:** Verified — 100% local development & certification (zero remote pushes, merges, cloud deployments, paid API calls, real emails, or customer data).

## Pinned `release/wasm` Runtime Dependency Matrix (All 5 Worktrees)

| Repository | Base Ref | Pinned Base SHA | Isolated Worktree Branch | Companion Local Commit(s) |
|---|---|---|---|---|
| `bookcicle/rippflow-core` | `origin/release/wasm` | `68b14ded6fd8ef4537602872c151bea138b10f6a` | `feat/rf-examples-01-core-wasm` | `7b55028e` (persisted `max_invocations`) + `989aa0f9` (atomic single-transaction recovery cap + `ownership_epoch` claim) |
| `bookcicle/rippflow-cli` | `origin/release/wasm` | `ace646e4b7cf89a2319e11c5f7ddebd678145b97` | `feat/rf-examples-01-cli-wasm` | `eefb0a97` (`--max-invocations`/`--tenant`) + `471d2053` (persisted cap recovery parity, rebuilt against Core `989aa0f9`) |
| `bookcicle/rippflow-docs` | `origin/release/wasm` | `b39982056e183a6f0c040380a16607e8c4f76114` | `feat/rf-examples-01-docs-wasm` | `d1d69220` (7-app public WASM guide + App 07 disclosures) + `c70afa44` (per-mutation lease fencing & atomic Core recovery sync) |
| `bookcicle/ui` | `origin/release/wasm` | `e1a9f2339364bd6e10b46be17101925f46ee8950` | `feat/rf-examples-01-ui-wasm` | `95550cb81` (`/docs/examples/wasm-enterprise/` & cohort `rf01-20261203`) + `0851d4bdd` (r2 sync & additive cohort `rf01-r2-20261203`) |
| `bookcicle/rippflow-examples` | `origin/main` | `3615ae320157cbcfc1cebe15513e60afd4e66070` | `feat/rf-examples-01-wasm-sandbox` | `0f7026b` + `0669dca` + `ad745c39` + Round 2 per-mutation lease fencing & CI pin sync |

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
- [x] **App 07 (`ai/software-supply-chain-security`):** Polyglot Rust (`324,563 B`, bit-reproducible SHA-256 `f6c0b9df3bafb082...`) + TS (`11.0 MiB`, sourceBundle `9b80144918f2071e...`), **18/18 scenarios PASS** (incl. Scenario 18 fenced lease-expiry reclaim & per-mutation fencing)

## Round 1 & Round 2 Pre-Push Review Remediations + 3 P0 Release Audits
- [x] **[R1-P1] Clean-checkout CI, locked dependencies & pre-refresh certified digest verification:** Consolidated all 8 Rust guests into locked root workspace (`--remap-path-prefix` path-independent bit-for-bit SHA-256), committed all 3 TS `package-lock.json` (`npm ci`), created `certification/certified-wasm-digests.json`, stopped silent `handlers.json` rewriting in `scripts/rf-examples build`, added `validate-wasm-portfolio` job in `.github/workflows/examples-validation.yml` pinned to `CORE=989aa0f9`, `CLI=471d2053`, `DOCS=c70afa44`, and verified clean `git archive HEAD` rebuild + pre-refresh digest check
- [x] **[R1-P1 + R2-P1] App 07 fenced schedule lease expiry, reclaim & per-mutation transactional fencing:** Added `lease_epoch`, `lease_expires_at_ms`, and atomic `ABANDONED_RECLAIMED` reclaim in `shared/artifact-adapters/src/supply_chain.rs`; required `(scheduleSlotId, runId, leaseEpoch)` and validated active lease ownership inside the exact same `BEGIN IMMEDIATE` transaction across ALL three lease-owned mutations (`upsert_finding`, `deliver_notification`, `complete_schedule_slot`); updated Rust/TS guests & `rf-broker` (`HTTP 409 LEASE_FENCED_OUT`); verified by unit test + E2E Scenario 18 (`6/6` missing-lease rejections, post-reclaim & mid-run stale attempts return `409` and leave `sc_findings`, `sc_notifications`, and `sc_scan_runs` 100% unchanged)
- [x] **[R1-P1] Hardened sandbox certification:** 2 positive controls (`echoMode == "echo"` via `rippflow dev`) + 12 exact-diagnostic negative/isolation probes: **14/14 PASS** + **5/5** Core replay/C2C suite PASS
- [x] **[R1-P2 + R2-P2] Atomic persisted `max_invocations` + `ownership_epoch` across sequential & concurrent `edge recover`:** Added `SqliteCheckpointStore::claim_recovery_ownership_atomic` (`rippflow-core` `989aa0f9`) resolving/persisting `max_invocations`, advancing `ownership_epoch`, and snapshotting completed shards in ONE `BEGIN IMMEDIATE` transaction; verified via Core `rf_edge_01_embedded_runtime_test` (11/11 PASS incl. 12-iteration concurrent barrier race), `wasm_w14_autonomous_and_durable_fencing_suite` (4/4 PASS), `sqlite_store::tests` (2/2 PASS), and `rippflow-cli` `edge::tests` (3/3 PASS)
- [x] **[Release Audit — CLI]:** Pinned companion CLI (`471d2053`) & Core (`989aa0f9`) in `README.md`, verified current CLI + older `origin/release/wasm` (`ace646e4`) compatibility
- [x] **[Release Audit — Documentation]:** Updated `rippflow-docs` (`d1d69220` + `c70afa44`) and `rippflow-examples` docs with all 7 apps / 76 scenarios, App 07 per-mutation lease guarantees, atomic Core recovery, and synthetic/simulated disclosures
- [x] **[Release Audit — Docs UI]:** Updated `bookcicle/ui` (`95550cb81` + `0851d4bdd`: `/docs/examples/wasm-enterprise/`, `tests/rippflow-deployment-docs.test.mjs`, immutable additive cohort `rippflow-wasm-examples-rf01-r2-20261203`), verified `build:rippflow:prod` + `assert:rippflow:docs` + `test:rippflow` (47/47) + `rippflow-deployment-docs.test.mjs` (13/13) + `sha256sum -c` & superset checks
