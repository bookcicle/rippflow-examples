# RF-EXAMPLES-01 + RF-EXAMPLES-07 — WASM-First Enterprise Reference Applications Checklist (COMPLETE + ROUNDS 1–5 REMEDIATED)

**Worktree Isolation Root:** `/mnt/barraford/projects/rust-lambda/.worktrees/rf-examples-01/`  
**Primary Checkout Preservation:** Verified — all primary checkouts (`rippflow-core`, `rippflow-cli`, `rippflow-docs`, `rippflow-examples`, `bookcicle-ui-mono/ui`) and parallel worktrees (`rf-wasm-03-integrated-manifest`, `rf-cust-deploy-01`, etc.) remain completely untouched.  
**Network / Remote Policy:** Verified — 100% local development, testing, and validation only (zero cloud deployments, remote pushes, merges, paid API calls, real emails, or customer data).

## Pinned `release/wasm` Runtime Dependency Matrix (All 5 Worktrees)

| Repository | Base Ref | Pinned Base SHA | Isolated Worktree Branch | Companion Local Commit(s) |
|---|---|---|---|---|
| `bookcicle/rippflow-core` | `origin/release/wasm` | `68b14ded6fd8ef4537602872c151bea138b10f6a` | `feat/rf-examples-01-core-wasm` | `7b55028e` + `989aa0f9` (atomic single-transaction recovery cap + `ownership_epoch` claim) |
| `bookcicle/rippflow-cli` | `origin/release/wasm` | `ace646e4b7cf89a2319e11c5f7ddebd678145b97` | `feat/rf-examples-01-cli-wasm` | `eefb0a97` + `471d2053` (persisted cap recovery parity, rebuilt against Core `989aa0f9`) |
| `bookcicle/rippflow-docs` | `origin/release/wasm` | `b39982056e183a6f0c040380a16607e8c4f76114` | `feat/rf-examples-01-docs-wasm` | `d1d69220` + `c70afa44` + `f43b868d` + `26e5b1975` + `5dad5767` (7-app guide, `executionId` lease binding, expired same-`runId` epoch advance & `sc-skips/` archive isolation) |
| `bookcicle/ui` | `origin/release/wasm` | `e1a9f2339364bd6e10b46be17101925f46ee8950` | `feat/rf-examples-01-ui-wasm` | `95550cb81` + `0851d4bdd` + `b7bdd2aca` + `ad83486d1` + `2bea92225` (`/docs/examples/wasm-enterprise/` & immutable additive cohorts `rf01`/`r2`/`r3`/`r4`/`r5`) |
| `bookcicle/rippflow-examples` | `origin/main` | `3615ae320157cbcfc1cebe15513e60afd4e66070` | `feat/rf-examples-01-wasm-sandbox` | `0f7026b` + `0669dca` + `ad745c39` + `bc32f190` + `bf041280` + `2174912a1` + Round 5 `executionId` active-scan lease ownership |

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
- [x] **App 07 (`ai/software-supply-chain-security`):** Polyglot Rust (`328,311 B`, bit-reproducible SHA-256 `0056d7c56fd0e51c...`) + TS (`11.0 MiB`, sourceBundle `46ae054bdaa162ac...`), **18/18 scenarios PASS**

## Rounds 1–5 Pre-Push Review Remediations + 3 P0 Release Audits
- [x] **[R1-P1] Clean-checkout CI, locked dependencies & pre-refresh certified digest verification:** Consolidated all 8 Rust guests into locked root workspace (`--remap-path-prefix` path-independent bit-for-bit SHA-256), committed all 3 TS `package-lock.json` (`npm ci`), created `certification/certified-wasm-digests.json`, stopped silent `handlers.json` rewriting, added `validate-wasm-portfolio` job in `.github/workflows/examples-validation.yml` pinned to `CORE=989aa0f9`, `CLI=471d2053`, `DOCS=5dad5767`, and verified clean `git archive HEAD` rebuild + pre-refresh digest check
- [x] **[R1–R5 P1/P2] App 07 execution-bound lease ownership, fenced lease expiry (pre-reclaim, post-reclaim & expired same-`runId` reacquisition), archive/published report integrity & benchmark provenance:** Bound schedule lease ownership and heartbeat renewal to `(scheduleSlotId, runId, owner_execution_id)` (`ctx.metadata.execution_id`) with `prev_expires > now_ms` so active-scan duplicates with the same `scheduleSlotId` & `runId` are rejected (`DUPLICATE_SCHEDULE_SLOT_RUNNING`) and expired reacquisition always advances `leaseEpoch`; required `(scheduleSlotId, runId, executionId, leaseEpoch)` + authoritative wall-clock TTL check inside `BEGIN IMMEDIATE` across ALL 4 lease-owned mutations (`upsert_finding`, `deliver_notification`, `publish_report_artifact`, `complete_schedule_slot`); fenced BOTH published reports and `sc-runs/` archives (`HTTP 409 LEASE_FENCED_OUT` on direct write); routed skipped scans to `sc-skips/<runId>/<executionId>/` (and execution-scoped `sc-work/<runId>/<executionId>/`); preserved historical 17-scenario `benchmark.json` untouched alongside additive `benchmark-current.json`; verified via unit tests + Scenarios 12 & 18 (incl. Step 8 real second WASM execution during active lease)
- [x] **[R1-P1] Hardened sandbox certification:** 2 positive controls (`echoMode == "echo"` via `rippflow dev`) + 12 exact-diagnostic negative/isolation probes: **14/14 PASS** + **5/5** Core replay/C2C suite PASS
- [x] **[R1-P2 + R2-P2] Atomic persisted `max_invocations` + `ownership_epoch` across sequential & concurrent `edge recover`:** `SqliteCheckpointStore::claim_recovery_ownership_atomic` (`rippflow-core` `989aa0f9`), verified via Core `rf_edge_01_embedded_runtime_test` (11/11 PASS incl. 12-iteration concurrent barrier race), `wasm_w14_autonomous_and_durable_fencing_suite` (4/4 PASS), `sqlite_store::tests` (2/2 PASS), and `rippflow-cli` `edge::tests` (3/3 PASS)
- [x] **[Release Audits — CLI, Docs & Docs UI]:** All 3 P0 audits complete and verified locally (`rippflow-docs` `5dad5767`, `bookcicle/ui` `2bea92225` with `build:rippflow:prod`, `assert:rippflow:docs`, 60/60 unit/Playwright tests, additive `r5` cohort `sha256sum -c` + superset checks)
