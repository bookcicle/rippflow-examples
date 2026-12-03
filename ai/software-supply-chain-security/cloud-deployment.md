# Cloud Deployment Plan — Autonomous Software Supply Chain Security (`ai/software-supply-chain-security`)

> **Deployment Status & Safety Posture:** All automated cloud scheduling (`realNightlyEnabled`), real email/SNS delivery (`realEmailDeliveryEnabled`), live external advisory polling (`liveAdvisoryFeedsEnabled`), live LLM calls (`liveLlmEnabled`), and repository mutations (`realRepoMutationsEnabled`) are **DISABLED BY DEFAULT** in `schedule.json` and require explicit operator authorization before Cloud activation.
>
> **Staged Readiness:** Local WASM (`rippflow dev`) and Native Device/Edge SQLite (`rippflow edge run` / `edge recover`) execution are certified in `RF-EXAMPLES-01`. Durable AWS Cloud WASM execution follows the staged Cloud WASM integration gate recorded in `docs/runtime-dependency-manifest.json`.

---

## 1. Target Cloud Architecture (AWS)

```text
  Amazon EventBridge Scheduler (cron(0 2 * * ? *) — 02:00 UTC, DISABLED by default)
            │
            ▼ (passes immutable scheduleSlotId = YYYY-MM-DDT02:00Z)
  Rippflow Controller (AWS Lambda / SQS / DynamoDB)
            │
            ├── Phase 1: collect-and-normalize   [sc.rust (wasm-micro, <= 4 HTTP calls)]
            ├── Phase 2: investigate-finding     [sc.rust per_shard fan-out (wasm-micro, <= 4 HTTP calls)]
            ├── Phase 3: aggregate-and-notify    [sc.reporter_ts fan_in_all (wasm-micro, <= 4 HTTP calls)]
            ├── Phase 4: publish-reports         [sc.reporter_ts (wasm-micro, <= 4 HTTP calls)]
            └── Phase 5: close-schedule          [sc.rust terminal (wasm-micro, <= 3 HTTP calls)]
            │
            ▼ (ALL external I/O strictly mediated by trusted Host Capability Broker)
  Trusted Host Capability Broker (execution-only `wasm-runtime-aot-only`, ZERO Cranelift)
            ├── Customer-Owned IAM Role Connection -> S3 Artifact Store (snapshots & reports)
            ├── DynamoDB Durable Registry (sc_findings, sc_scan_runs, sc_notifications, sc_remediation_auth)
            ├── Read-Only Git / Lockfile Connector (strictly read-only token, zero write scopes)
            ├── Atomic Budget Ledger + Multi-Model LLM Broker (primary analyst + independent reviewer + fallback)
            └── Amazon SES / SNS Notification Connector (event-driven only, deduplicated, disabled by default)
```

---

## 2. Nightly Scheduling & Non-Overlapping Lease Control

- **Schedule:** Amazon EventBridge Scheduler configured for `cron(0 2 * * ? *)` (02:00 UTC daily), targeting the Rippflow workflow start endpoint with deterministic `scheduleSlotId = <YYYY-MM-DD>T02:00Z`.
- **Non-Overlapping Lock:** The trusted broker enforces a conditional DynamoDB/SQLite lease on `sc_scan_runs`:
  - If any other slot is `RUNNING`, admission returns `admitted: false (OVERLAPPING_SCAN_IN_PROGRESS)`.
  - If the same `scheduleSlotId` is already `COMPLETED` or `NO_NOTIFICATION_REQUIRED`, duplicate EventBridge deliveries short-circuit immediately as `DUPLICATE_SCHEDULE_SKIPPED` with **0 LLM calls** and **0 notifications**.
- **Missed-Run Detection:** When EventBridge misses a nightly window, `missedPreviousSlots > 0` is recorded on the scan run so operators see coverage continuity honestly without triggering unbounded backfill storms (`maxBackfillSlotsPerRun: 1`).

---

## 3. Customer-Owned IAM Role Connections & KMS-Free Guest Isolation

- **Zero Secrets in WASM Guest Memory:** Neither `sc.rust` (`dist/supply_chain_rust.wasm`) nor `sc.reporter_ts` (`dist/reporter_ts.wasm`) ever receives AWS IAM credentials, KMS keys, SES/SMTP credentials, GitHub tokens, or LLM API keys.
  - Guests run under strict `wasm-micro` limits (32 MiB linear memory, 50M fuel, 5,000 ms timeout, 0 filesystem preopens, 0 environment variables, <= 4 external HTTP calls/invocation).
  - Outbound HTTP is allowlisted strictly to the trusted host broker endpoint using `rippflow:handler/host@1.0.0::http-invoke`.
- **Customer-Owned IAM Role Connection (`StorageConnectionRef::AwsIamRoleConnection`):**
  - Artifact reads/writes reference an opaque `connectionId` resolved exclusively by the trusted host via STS `AssumeRole` with least-privilege prefix scoping (`s3:GetObject` on input snapshots, `s3:PutObject` on `supply-chain-reports/`).
  - Raw `AKIA*` / `ASIA*` / `aws_secret_access_key` tokens are rejected fail-closed by `StorageConnectionRef::validate_no_embedded_credentials`.
- **Execution-Only Host Runner:** Production Lambda/ECS workers run Rippflow compiled with `wasm-runtime-aot-only` (zero Cranelift compiler crates), executing only HMAC-SHA256 signed `.cwasm` AOT cache entries verified against `(portable_sha256, cwasm_sha256, engine_fingerprint, abi_version, key_epoch)`.

---

## 4. Durable State Store (DynamoDB / SQLite Parity)

| Table | Primary Key | Purpose |
|---|---|---|
| `sc_findings` | `finding_id` (`FND-{sha256(cve\|pkg)[:12]}`) | Durable lifecycle (`NEW` -> `INVESTIGATING` -> `CONFIRMED` / `MITIGATION_AVAILABLE` / `PATCH_AVAILABLE` / `RESOLVED` / `REOPENED` / human-only `ACCEPTED_RISK`), `advisory_fingerprint`, `investigated_version`, full evidence + append-only `history_json` |
| `sc_scan_runs` | `schedule_slot_id` | Non-overlapping nightly lease lock, duplicate schedule prevention, missed-slot tracking, run budget summary |
| `sc_notifications` | `dedup_key` (`findingId\|affectedRelease\|severity\|remediationState`) | Exactly-once event-driven notification deduplication across retries and unchanged re-scans |
| `sc_remediation_auth` | `finding_id` | Explicit human remediation authorization records (`authorized_by`, `allow_pr_creation`, scoped token) |

---

## 5. Event-Driven Notifications (SES / SNS — Disabled Until Authorized)

- **Clean Scan Silence:** When `monitoringCoverage.complete == true` and zero actionable production changes exist, the workflow finishes with `NO_NOTIFICATION_REQUIRED` and issues **0 SES/SNS API calls**.
- **Critical Immediate Escalation:** Critical `PRODUCTION_HOST_IMPACT` (sandbox escape, cross-tenant exposure, credential broker compromise, CISA KEV) or critical `PRODUCTION_SUPPLY_CHAIN_IMPACT` emits `CRITICAL_ESCALATION` to the security on-call SNS topic + SES alert channel AND writes `critical-alert.json`.
- **Honest Coverage Failures:** Any collector failure (`monitoringCoverage.complete == false`) is **NEVER** marked clean; it immediately emits `MONITORING_FAILURE_ALERT`.
- **Delivery Retries:** Transient SES/SNS 503 errors map to `ErrorKind::Retryable` in `aggregate-and-notify`, while `sc_notifications` deduplication guarantees retries never double-send.

---

## 6. Independent Human-Authorized Remediation Lane (`workflow.remediation.yaml`)

- The nightly security monitoring workflow (`workflow.yaml`) operates strictly **read-only** against source repositories. Mutating requests fail closed (`HTTP 403 READ_ONLY_REPO_VIOLATION`), and prompt-injection attempts inside untrusted advisory text are deterministically detected and sanitized before reaching any LLM.
- Optional patch preparation runs exclusively in the separate `workflow.remediation.yaml` workflow gated by:
  1. Declarative Rippflow `controls.gates` (`human-remediation-authorization`, `onTimeout: quarantine`), and
  2. Broker verification (`POST /v1/supply-chain/remediation/check`) requiring explicit prior human authorization in `sc_remediation_auth`.
- `auto_merge`, `merge_main`, `production_deploy`, `release_promotion`, and `infra_modify` are unconditionally denied (`HTTP 403 UNAUTHORIZED_REMEDIATION`) even when a valid human patch-preparation token is present.
