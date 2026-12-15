# RF-EXAMPLES-01 + RF-EXAMPLES-07 — Product Feedback, Runtime Defect & Capability Gap Register

This register records genuine runtime, CLI, SDK, and product capability gaps surfaced during discovery, implementation, and local certification of the seven WASM-first enterprise reference applications against the pinned `release/wasm` baseline:

- `bookcicle/rippflow-core` @ `68b14ded6fd8ef4537602872c151bea138b10f6a` (companion fixes `7b55028e` + `989aa0f9c4eeef4c41b0224bd7b2aabbff5e1c0b`)
- `bookcicle/rippflow-cli` @ `ace646e4b7cf89a2319e11c5f7ddebd678145b97` (companion fixes `eefb0a97` + `471d20536303ad6bf72dc6088f8112d7cc2049a1`)
- `bookcicle/rippflow-docs` @ `b39982056e183a6f0c040380a16607e8c4f76114` (companion docs `d1d69220` + `c70afa44` + `f43b868d` + `26e5b1975` + `5dad57677cd2f8ca673428b2b4f682ae8cb9c8f5`)
- `bookcicle/ui` @ `e1a9f2339364bd6e10b46be17101925f46ee8950` (companion Docs UI `95550cb81` + `0851d4bdd` + `b7bdd2aca` + `ad83486d1` + `2bea92225b451ed9246dc4fe8ff8dfaac3d5594b`)

---

## GAP-01 — `rippflow dev` / `rippflow edge run` Do Not Yet Enforce Declarative `controls:` Budgets at Runtime

- **Owning repository:** `bookcicle/rippflow-cli` (`src/engine.rs`, `src/edge.rs`) & `bookcicle/rippflow-core` (`src/controls.rs`, `src/edge/executor.rs`)
- **Classification:** Missing product capability (runtime/CLI integration)
- **Severity:** High
- **Blocks reference applications?** No (mitigated transparently with explicit application-level host broker `shared/budget-accounting` alongside validated `controls:` specs; explicitly labeled `"enforcementScope": "application_level_host_broker"`).
- **Reproduction:**
  1. Author a workflow with a `controls.budgets` USD limit (e.g. `ai/model-evaluation/workflow.yaml`).
  2. Run `rippflow controls validate workflow.yaml --json` -> succeeds and validates the schema.
  3. Run `rippflow dev workflow.yaml --handlers handlers.json` -> `LocalEngine` executes phases without consulting `WorkflowControlState::reserve_*` / `reconcile_*`.
- **Expected behavior:** Native local and edge executors instantiate and persist `WorkflowControlState`, enforcing hard budget reservations, concurrency leases, and approval gates natively.
- **Actual behavior:** `WorkflowControlState` is implemented in `rippflow-core/src/controls.rs` and surfaced via `rippflow controls validate|evaluate`, but is not yet wired into `LocalEngine` or `EdgeExecutor`.

---

## GAP-02 — WASM `async-continuation` Returned by Guest Is Dropped by CLI & Edge Invokers

- **Owning repository:** `bookcicle/rippflow-cli` (`src/handler.rs:1694`, `edge-support/src/invoker.rs:219`)
- **Classification:** Runtime/CLI integration defect
- **Severity:** High
- **Blocks reference applications?** Partial workaround via supported `type: async_tool` phases (with authenticated HMAC callbacks) alongside WASM phases.
- **Reproduction:**
  1. Grant `allowAsyncContinuation: true` in `handlers.json` and return `HandlerOutcome { async_continuation: Some(...), .. }` from a `rippflow:handler@1.0.0` WASM component.
  2. Invoke via `rippflow dev` or `rippflow edge run`.
- **Expected behavior:** `LocalEngine` and `EdgeExecutor` suspend the phase into a durable callback wait using the returned `AsyncContinuationRequest` (`operation_name`, `callback_timeout_secs`, `correlation_token`, `payload_json`).
- **Actual behavior:** `WasmExecutionResult.async_continuation` is dropped when constructing `PhaseOutcome` / `EdgeHandlerOutcome`; only `type: async_tool` phases with external launcher adapters suspend for authenticated callbacks in `rippflow dev`.

---

## GAP-03 — `rippflow edge run` Hardcodes `max_invocations: 1000` Without CLI Override & Rejects `rerun_phase` Rework Loops

- **Owning repository:** `bookcicle/rippflow-cli` (`src/edge.rs:990`) & `bookcicle/rippflow-core` (`src/edge/executor.rs:272`)
- **Classification:** CLI defect (`max_invocations` hardcode) + Runtime design boundary (`EdgeExecutor` DAG-only, no rework loops)
- **Severity:** Medium
- **Blocks reference applications?** Affects >1,000-invocation single-run `edge run` workloads (e.g. Standard/Large Million-File profiles if executed with >998 shards) and iterative rework apps (`ai/software-engineering-agent`) in `edge run` mode.
- **Reproduction:**
  1. Run `rippflow edge run --workflow-def ... --shards <1001 comma-separated shards>` -> fails at invocation 1000 with no `--max-invocations` CLI flag.
  2. Run `rippflow edge validate --workflow-def ai/software-engineering-agent/workflow.yaml` -> fails closed with `uses rerun_phase rework loops, which are not supported in the deterministic DAG edge runtime`.
- **Resolution status:** **CLI/Core `max_invocations` RESOLVED** in companion branches `feat/rf-examples-01-core-wasm` (`7b55028e` + `989aa0f9`) and `feat/rf-examples-01-cli-wasm` (`eefb0a97` + `471d2053`): added `--max-invocations <1..=1000000>` and `--tenant <id>` on `edge run`/`recover`/`daemon`, persisted `max_invocations` in SQLite `rippflow_tasks`, and atomically bound persisted/override cap resolution with `ownership_epoch` claim inside a single `BEGIN IMMEDIATE` SQLite transaction (`claim_recovery_ownership_atomic`) across sequential and concurrent `edge recover` (verified by bidirectional + 12-iteration concurrent barrier race Core tests and CLI integration tests). `workflow.edge.json` DAG variants remain used for SQLite crash-recovery certification where `workflow.yaml` uses `rerun_phase`.

---

## GAP-04 — `edge-support` Does Not Wire `WasmDurableHttpReceiptStore` onto `SqliteCheckpointStore`

- **Owning repository:** `bookcicle/rippflow-cli` (`edge-support/src/invoker.rs`) & `bookcicle/rippflow-core` (`src/edge/sqlite_store.rs`)
- **Classification:** Missing product capability (Edge SQLite HTTP receipt integration)
- **Severity:** Medium
- **Blocks reference applications?** No (direct `WasmRuntimeEngine::with_replay_http_receipt_store` certification passes in `rippflow-core`; local/edge apps use idempotency keys on `rf-broker` to prevent duplicate external side effects during recovery).
- **Expected behavior:** `rippflow edge run --db state.db` automatically attaches a SQLite-backed `WasmDurableHttpReceiptStore` so `allowHttpOnReplayWithReceipt: true` reconstructs recorded HTTP responses on `edge recover --db` with zero outbound network calls.
- **Actual behavior:** `WasmRuntimeEngine::with_replay_http_receipt_store` exists in `rippflow-core`, but `edge-support/src/invoker.rs` constructs `WasmRuntimeEngine::new(env)` without attaching a SQLite receipt store.

---

## GAP-05 — `rippflow dev` Hardcodes `micro_local_dev()` Regardless of Handler `runtimeGroup`

- **Owning repository:** `bookcicle/rippflow-cli` (`src/handler.rs:1395`)
- **Classification:** CLI defect
- **Severity:** Low (all six reference apps are engineered to fit cleanly within strict `wasm-micro` 32 MiB / 50M fuel / 4 HTTP call limits!)
- **Expected behavior:** `LocalEngine` selects the matching `WasmLogicalGuestConfig` for `wasm-small` / `wasm-standard` / `wasm-large` / `wasm-xlarge` when configured in `handlers.json`.
- **Actual behavior:** `shared_wasm_engine` always instantiates `WasmRuntimeGroupResourceEnvelope::micro_local_dev()` in local dev mode.

---

## GAP-06 — Cloud WASM (`wasm-runtime-v1`) & Replayable Execution Mode Integration Pending

- **Owning repository:** `bookcicle/rippflow-core`, `bookcicle/rippflow-controller`, `bookcicle/rippflow-runner`
- **Classification:** Staged release milestone (explicitly out of scope for local RF-EXAMPLES-01 per addendum)
- **Severity:** Informational / Tracked
- **Status:** `publicCloudWasmEnabled == false` on `release/wasm`; `release/1.11.0-replayable` is not yet consolidated with `release/wasm`. Local durable SQLite execution (`EdgeExecutor`) and Core deterministic WASM replay (`is_replay: true` + `WasmReplayEligibilityReport`) are certified locally today.

---

## GAP-07 — `wasm-micro` 64 KiB `maxExternalHttpRequestBytes` Requires Batched or Pass-By-Reference Staging for Large Payloads

- **Owning repository:** `bookcicle/rippflow-core` (`src/wasm_contract.rs:922`) & Documentation (`bookcicle/rippflow-docs`)
- **Classification:** Documented architectural boundary (not a defect — intentional DoS containment!)
- **Severity:** Informational
- **Impact:** Large file batches or bulk ETL destination loads must either keep per-call HTTP payloads <= 64 KiB (e.g. batch size 10 for Million-File, compact commit payloads for Smoke ETL) or stage partition artifacts by reference and pass artifact pointers to an external commit worker. Never weaken `wasm-micro` limits to bypass this boundary.

---

## GAP-08 — `LocalEngine` 8-Worker Fan-Out vs `WasmRuntimeGovernor` 4-Slot Per-Tenant HTTP Concurrency Cap (`ResourceExceeded` Non-Retryable)

- **Owning repository:** `bookcicle/rippflow-core` (`src/wasm_runtime/governor.rs:1100`) & `bookcicle/rippflow-cli` (`src/engine.rs:1949`)
- **Classification:** Runtime / CLI concurrency coordination defect
- **Severity:** High (surfaced independently by Million-File 100-shard Small profile, AI Model Evaluation 21-cell fan-out, and Insurance Claims 10-claim fan-out!)
- **Blocks reference applications?** Mitigated in WASM guests by mapping `WASM_GOVERNOR_HTTP_CONCURRENCY_EXCEEDED` to `ErrorKind::Retryable` with bounded phase retries (without weakening any host governor limit).
- **Reproduction:**
  1. Run `rippflow dev` with >= 8 shards where each WASM shard issues an outbound `host::http_invoke` call (e.g. `deterministic/million-file-processing` Small profile, 100 shards).
  2. `LocalEngine` dispatches 8 concurrent workers under tenant `"local"`, while `WasmRuntimeGovernor` caps concurrent active outbound HTTP calls per tenant at 4 and fails the 5th immediately with `WASM_GOVERNOR_HTTP_CONCURRENCY_EXCEEDED` (`WasmExecutionErrorKind::ResourceExceeded`), which `LocalEngine` treats as non-retryable.
- **Expected behavior:** Transient per-tenant outbound HTTP concurrency contention should either queue up to `admission_wait_timeout_ms` or classify as `ConcurrencyDeferred` / retryable backpressure rather than terminal `ResourceExceeded`.
- **Actual behavior:** Immediate non-retryable `ResourceExceeded` rejection when >4 same-tenant shards perform HTTP I/O concurrently.

---

## GAP-09 — `rippflow edge run` vs `rippflow edge recover` Default Tenant Mismatch (`edge-local` vs `edge-daemon`) & Edge `controls:` Rejection

- **Owning repository:** `bookcicle/rippflow-cli` (`src/edge.rs:1066, 1110`) & `bookcicle/rippflow-core` (`src/edge/executor.rs`)
- **Classification:** CLI ergonomic defect (`execute_recover` default tenant) + Edge runtime scope (`controls:` rejected in `edge validate`)
- **Severity:** Medium (surfaced by Enterprise ETL, Million-File, SWE Agent, Insurance Claims, Equipment Diagnostics, and Model Evaluation!)
- **Reproduction:**
  1. Run an interrupted `rippflow edge run --workflow-def workflow.json --handlers handlers.json --db state.db` (records task under tenant `"edge-local"`).
  2. Run `rippflow edge recover --workflow-def workflow.json --handlers handlers.json --db state.db` without `--tenant edge-local` -> defaults to `"edge-daemon"` and reports 0 tasks recovered unless `--tenant edge-local` is explicitly passed.
  3. Run `rippflow edge validate --workflow-def ai/model-evaluation/workflow.yaml` -> rejects `controls:` block (requiring separate `workflow.edge.json` / `workflow.json` without `controls:` for SQLite Edge execution).
- **Resolution:** Fixed default `--max-invocations <N>` CLI support and documented `--tenant edge-local` in our isolated `feat/rf-examples-01-cli-wasm` branch (or kept clean in companion CLI PR).

---

## GAP-10 — `rippflow doctor --handlers` Rejects `--json` Outside `--project rippflow.yaml` Mode

- **Owning repository:** `bookcicle/rippflow-cli` (`src/doctor.rs`)
- **Classification:** Minor CLI ergonomic defect
- **Severity:** Low
- **Reproduction:** Run `rippflow doctor --handlers handlers.json --json` in a standalone workflow directory without `rippflow.yaml`.
- **Expected behavior:** Structured JSON output for `--handlers` validation.
- **Actual behavior:** Succeeds in human mode (`rippflow doctor --handlers handlers.json`) but rejects `--json` unless `--project` is supplied.

---

## GAP-11 — Embedded Edge Runtime Rejects `type: async_tool` (`tool: llm_inference`)

- **Owning repository:** `bookcicle/rippflow-core` (`src/edge/executor.rs:260`) & `bookcicle/rippflow-cli` (`src/edge.rs`)
- **Classification:** Target capability boundary (embedded Edge is deterministic DAG-only without authenticated async callback ingress)
- **Severity:** High for connected-device external-worker LLM workflows
- **Reproduction:** Run `rippflow edge validate --workflow-def ai/model-evaluation/workflow.yaml --handlers ai/model-evaluation/handlers.json --json`.
- **Expected behavior:** Connected edge devices that support authenticated callback delivery and durable resume can execute `type: async_tool` (`tool: llm_inference`) workflows against a device-local or remote worker.
- **Actual behavior:** Fails closed with `"phase '...' uses cloud tool/agent execution constructs (type: Some(\"async_tool\")), which are not supported in the embedded edge runtime"`.
- **Mitigation:** `scripts/rf-examples run <app> --target edge` fails closed with `EDGE_ASYNC_TOOL_UNSUPPORTED` on canonical `workflow.yaml` workflows, while air-gapped `equipment-diagnostics --target edge --control-offline --mode mock` remains verified end-to-end on `workflow.offline.json` (zero network, zero LLM) and `workflow.edge.json` / `workflow.json` preserve local SQLite crash-recovery certification.

---

## GAP-12 — Local `local_async` Callback Listener Is Ephemeral (`restartDurable: false`)

- **Owning repository:** `bookcicle/rippflow-cli` (`src/local_async.rs`, `src/engine.rs`)
- **Classification:** Local-dev capability boundary (`restartDurable: false`, `retry.maxAttempts <= 1` on `type: async_tool`)
- **Severity:** Medium
- **Observed behavior:** `rippflow run` / `rippflow dev` releases active handler capacity (`workerCapacityReleased: true`) while awaiting `scoped_token_hmac` callbacks and rejects forged (`403`), duplicate (`200 duplicate:true`), mutated (`409`), and late callbacks cleanly, but its in-process callback HTTP listener does not persist across a CLI process restart (`restartDurable: false`).
- **Mitigation:** `rf-llm-worker` persists completed jobs in a durable SQLite WAL `worker_jobs` ledger (never storing `callbackToken` or credentials). When a workflow restarts and re-submits the same stable `jobKey`, `rf-llm-worker` replays the persisted `llmResult` via the new authenticated callback without resubmitting the provider request (`providerSubmissions == 1`, `deduplicatedFromDurableStore: true`). Full native durable callback resume across engine restarts awaits Rippflow Cloud (`wasm-runtime-v1`).

---

## GAP-13 — Host-Mediated AWS STS Capability Proxy Requires Full Caller-to-Role Authorization Contract

- **Owning repositories:** `bookcicle/rippflow-core` (`src/http_auth/`, `src/wasm_runtime/host.rs`, `src/wasm_runtime/edge_invoker.rs`), `bookcicle/rippflow-cli` (`src/crypto_cli.rs`, `src/handler.rs`, `src/wasm_cli.rs`), and `bookcicle/rippflow-examples` (`examples/wasm-guests/aws_capability_proxy.py`)
- **Classification:** Incomplete end-to-end host caller-to-role authorization contract for local/example AWS STS proxies
- **Severity:** High for host-mediated AWS STS capability proxies
- **Observed behavior & `RF-HTTP-AUTH-01` reassessment:**
  - `RF-HTTP-AUTH-01` (`rippflow-http-signature/v1`, ML-DSA-65 operational default / ML-DSA-87 foundational trust) provides cryptographic request authentication binding `installation_id`, `tenant_id`, `workflow_id`, `workflow_version`, `execution_id`, `phase_id`, `logical_operation_id`, `attempt`, `request_id`, `audience`, and `Content-Digest`.
  - **Authentication alone is NOT sufficient to enable real AWS `sts:AssumeRole` execution.** Before enabling `--backend aws` in any capability proxy, all of the following authorization and runtime invariants must be satisfied end-to-end:
    1. **Authoritative Caller-to-Role Policy Registry:** Cryptographically bound mapping `(installation_id, tenant_id, workflow_id, workflow_version, phase_id[, artifact_sha256]) -> (allowed_role_arn, external_id, allowed_actions, resource_arn_scope)` — never trusting URL path role aliases (`/v1/roles/<alias>/...`) to select an IAM role.
    2. **Proxy-Side Verification & Isolation:** Explicit `expected_audience`, `expected_installation_id`, durable anti-rollback trust floor, durable distributed replay protection across restarts/replicas, and strict cross-role rejection (`403`) before any STS call.
    3. **Local CLI / Edge Signing Configuration:** Local CLI currently constructs `SharedHttpRequestSigner` with `HttpOutboundAuthPolicy::default()` (deny-unlisted + HTTPS-only), `edge_invoker.rs` leaves `auth_signer: None`, and `SharedHttpRequestSigner::sign_outbound_request_headers` does not yet bind `artifact_sha256` from host metadata.
    4. **Hardened STS Session Policy:** Per-role `ExternalId` (confused-deputy prevention), account- and region-pinned resource ARNs (no `arn:aws:dynamodb:*:*:...` wildcards), verified STS session tags, and zero AWS credentials ever returned to WASM guest memory.
- **Impact & Mitigation:** Accordingly, `examples/wasm-guests/aws_capability_proxy.py` restricts execution strictly to `--backend local` simulation (`simulationOnly: true`, `awsStsEnabled: false`) and fails closed before binding any socket on `--backend aws` with `AWS_BACKEND_DEFERRED_CALLER_AUTH_REQUIRED` (zero `boto3` imports or STS calls) until the full caller-to-role authorization contract and managed Cloud `wasm-runtime-v1` IAM connections are qualified.



