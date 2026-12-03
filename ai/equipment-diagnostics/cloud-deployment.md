# Cloud & Hybrid Edge Deployment Architecture — Industrial Equipment Diagnostics

> **Execution Readiness Status (Honest Scope Boundary):**
> - **Local WASM (`rippflow dev`) & Standalone Embedded Edge/Device (`rippflow edge run --db` / `edge recover --db`):** **Certified & Verified** in this repository using Wasmtime `49.0.7` and frozen `rippflow:handler@1.0.0`.
> - **Durable / Shared Cloud WASM Execution:** **Deferred** pending Controller advertisement of capability `wasm-runtime-v1` via `/v1/installation`. Do not claim automated live cloud deployment or automatic edge-to-cloud state migration where the runtime does not implement it.

---

## 1. Honest Edge vs. Cloud Boundary

Industrial scientific instruments (e.g., Meridian Scientific cryostats, mass spectrometers, interferometers) operate in cleanrooms and shielded laboratories where WAN connectivity is frequently absent or intermittent. This reference application enforces a **strict, verifiable architectural split**:

| Capability | Runs 100% Air-Gapped on Device/Edge? | Requires Connectivity? | Runtime Enforcement |
|---|---|---|---|
| Local threshold triage (`local-threshold-triage`) | **Yes** (`dist/offline_diag.wasm`) | **No** (0 network calls) | `httpOutbound.enabled: false` in `handlers.json`; verified by Wasmtime `WASM_CAPABILITY_DENIED` probe |
| Offline deterministic service catalog (`E-THERM-401`, `E-CAL-109`, `E-FLOW-308`) | **Yes** (compiled into WASM) | **No** (0 LLM calls, $0 spend) | Pure Rust inside `wasm-micro` |
| Safe offline interim containment checklists (`E-VAC-204`, `E-RF-512`, `E-OPT-615`) | **Yes** | **No** | Generated during `local-threshold-triage` before any network call |
| Durable device restart checkpointing (`SQLite WAL`) | **Yes** (`rippflow edge run --db`, `edge recover --db`) | **No** | Local SQLite WAL checkpoints (`rippflow_tasks`, `rippflow_barriers`) |
| Cloud-assisted LLM root-cause analysis (`cloud-assisted-analysis`) | **No** (degrades safely with `deferredSyncQueued: true` when offline) | **Yes** (when `requiresCloudLlm: true`) | `httpOutbound.enabled: true` on `diag.cloud` only; budget-gated via broker |
| Post-service verification, service history sync, and artifact publishing | Local telemetry validation is deterministic inside WASM; publishing to central fleet service history requires broker/cloud connectivity | **Yes** for fleet publishing | Strictly <= 4 outbound HTTP calls per invocation (`wasm-micro` cap) |
| **Automatic Edge-to-Cloud State Migration** | **NOT IMPLEMENTED by the runtime today** | N/A | **Honest boundary:** Edge SQLite checkpoints are **not** automatically replicated or migrated to Rippflow Cloud. Offline runs emit an auditable `deferredSyncQueued: true` payload/record that an operator or future host sync daemon must explicitly replay or submit once connectivity returns. |

---

## 2. Zero-Credential Cloud Storage & IAM Connection Model

When deploying the cloud-assisted and service-history publishing stages into a future Rippflow Cloud installation advertising `wasm-runtime-v1`:

1. **Zero Credentials Inside WASM Guests:**
   - Neither `dist/offline_diag.wasm` nor `dist/cloud_diag.wasm` EVER receives AWS access keys, session tokens, IAM credentials, or provider API keys.
   - Guests have **0 filesystem preopens** and **0 environment variables**.
   - `StorageConnectionRef::validate_no_embedded_credentials` rejects any configuration containing `AKIA`, `ASIA`, `aws_secret_access_key`, or `aws_session_token`.
2. **Customer-Owned IAM Role Connection (`AwsIamRoleConnection`):**
   - Service-record artifact storage (`diagnostics-service-record.json`) maps from local `rf-broker` (`LocalFs`) to an opaque Rippflow host-managed IAM role connection:
     ```json
     {
       "kind": "aws_iam_role_connection",
       "connection_id": "conn-meridian-field-service-prod",
       "bucket": "meridian-diagnostics-records",
       "prefix": "service-records/",
       "region": "us-east-1"
     }
     ```
   - The trusted host broker assumes the customer-owned IAM role out-of-band and exposes only narrow, allowlisted HTTPS endpoints to `diag.cloud`.
3. **Host-Signed Outbound Requests (`X-Rippflow-Auth`):**
   - `rippflow:handler@1.0.0` `http-request.sign-rippflow-auth` allows future cloud hosts to attach cryptographic `X-Rippflow-Auth` envelopes without exposing signing key material to guest memory.
4. **Strict Capability Least-Privilege in Cloud:**
   - `diag.offline` retains `httpOutbound.enabled: false` in **every** environment (local, device, edge, cloud).
   - `diag.cloud` restricts `httpOutbound.allowedHosts` to the exact trusted broker/gateway hostname with `requireHttps: true` and `allowLoopbackForLocalDev: false` in staging/production.

---

## 3. Production Edge/Device Deployment Packaging

For field-deployed Meridian instruments running Rippflow Edge natively:

1. **Air-Gapped Instrument Profile (`workflow.offline.json` + `handlers.offline.json`):**
   - Package with Ed25519 signed deployment manifest (`rippflow edge sign-manifest`) and customer site license (`rippflow edge issue-license`).
   - Run with `--env prod --db /var/lib/meridian/diag.db --workflow-def workflow.offline.json --handlers handlers.offline.json`.
   - Zero network stack or outbound firewall rules required.
2. **Connected / Intermittent Lab Gateway Profile (`workflow.json` + `handlers.json`):**
   - Runs `local-threshold-triage` air-gapped first, committing a durable SQLite WAL checkpoint.
   - Attempts `cloud-assisted-analysis` only for `requiresCloudLlm: true` faults when online; degrades gracefully (`deferredSyncQueued: true`) during WAN outages without blocking local technician containment guidance.
   - On sudden power loss or instrument reboot, `rippflow edge recover --db /var/lib/meridian/diag.db` resumes from the last committed SQLite checkpoint without re-running completed phases.
3. **Budget & Controls Governance:**
   - `workflow.yaml` and `workflow.async.yaml` declare Rippflow `controls:` policy (`policyVersion: 1`, hard `model_cost` USD budget `equipment-cloud-llm`, retry/iteration/duration bounds) validated via `rippflow controls validate`.
   - Local development and certification enforce atomic budget reservations through the application-level `rf-broker` ledger (`enforcementScope: "application_level_host_broker"`), explicitly distinguished from a future native Rippflow Cloud control-plane budget engine.
