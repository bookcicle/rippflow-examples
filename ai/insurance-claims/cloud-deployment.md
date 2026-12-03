# Cloud Deployment & IAM Isolation Architecture — Insurance Claims Processing

> **Staged Cloud Readiness Notice:** Local WASM execution (`rippflow dev`) and embedded SQLite durable edge execution (`rippflow edge run --db` / `edge recover --db`) are certified locally against Wasmtime `49.0.7` (`rippflow:handler@1.0.0`). Managed Rippflow Cloud WASM execution requires a Controller advertising capability `wasm-runtime-v1` via `/v1/installation`. Do not embed static cloud credentials or deploy uncertified environments from local test runners.

## 1. Zero-Credential Guest Sandbox Model

Both `dist/claims_rust.wasm` and `dist/policy_ts.wasm` execute strictly inside `wasm-micro` sandboxes:

- **Zero filesystem preopens** and **zero environment variables** exposed to guest linear memory.
- **Zero raw TCP/DNS sockets**: `policy_ts.wasm` is compiled with `disableFeatures: ['http', 'fetch-event']` and `claims_rust.wasm` imports no WASI socket interfaces.
- **Zero embedded AWS keys**: AWS access keys, session tokens (`AKIA*`, `ASIA*`, `AWS_SECRET_ACCESS_KEY`), and LLM API keys never enter guest memory or workflow manifests.
- All external I/O passes through `rippflow:handler/host@1.0.0::http-invoke` under an explicit per-handler `WasmCapabilityGrant`.

## 2. Production `WasmCapabilityGrant` Hardening (Cloud vs. Local Dev)

In local development (`handlers.json`), `allowLoopbackForLocalDev: true` and `requireHttps: false` permit invoking the ephemeral local `rf-broker` on `127.0.0.1`. Rippflow Core unconditionally rejects `allowLoopbackForLocalDev: true` fail-closed in `RippflowRuntimeEnv::Cloud`.

For Rippflow Cloud deployment, configure `environments.cloud` overrides in `handlers.json`:

```json
{
  "wasmCapabilities": {
    "httpOutbound": {
      "enabled": true,
      "allowedHosts": [
        "claims-broker.internal.meridian.example"
      ],
      "allowedPorts": [443],
      "allowedMethods": ["GET", "POST"],
      "requireHttps": true,
      "allowLoopbackForLocalDev": false,
      "allowRippflowAuthSigning": true,
      "allowHttpOnReplayWithReceipt": true
    },
    "contextMutations": { "enabled": false },
    "allowAsyncContinuation": false,
    "determinism": {
      "deterministicClocksAndRng": true,
      "allowNondeterministicEntropy": false,
      "suppressDuplicateLogsOnReplay": true,
      "classifyMetadataReadsAsNondeterministic": false
    }
  }
}
```

Key cloud security upgrades:
1. **`requireHttps: true` + `allowLoopbackForLocalDev: false`** enforced by the host runtime.
2. **`allowRippflowAuthSigning: true`**: the trusted host attaches cryptographic `X-Rippflow-Auth` headers without exposing signing keys to WASM guest code.
3. **`wasmSha256` pinning**: both `claims_rust.wasm` and `policy_ts.wasm` remain content-addressed by exact 64-char SHA-256 digests verified prior to instantiation.

## 3. Customer-Owned AWS IAM Role Storage Connections

Synthetic claim documents (`claims/documents/*`) and audit packages (`claims-completion-summary.json`) map in cloud environments to a customer-owned S3 bucket accessed via an authorized Rippflow IAM role connection (`StorageConnectionRef::AwsIamRoleConnection`), never static IAM credentials:

```json
{
  "kind": "aws_iam_role_connection",
  "connectionId": "conn-meridian-claims-s3-prod",
  "bucket": "meridian-claims-vault-prod",
  "prefix": "claims/v1/",
  "region": "us-east-1"
}
```

- **Least-privilege separation:**
  - Document intake & extraction broker role: `s3:GetObject` scoped strictly to `claims/v1/incoming/*`, `s3:PutObject` scoped to `claims/v1/work/*`.
  - Audit assembly broker role: `s3:PutObject` scoped to `claims/v1/audit-packages/*` (with Object Lock / WORM retention recommended for legally binding insurance records).
- **Sensitive artifact isolation:** Raw claimant PII/policy metadata is redacted from structured logs (`POL-***-XXXX`), and claim document content stays off the control-plane event stream (referenced by path + SHA-256 digest).

## 4. Governance Controls & Authenticated Human Adjuster Callbacks

`workflow.yaml` declares Rippflow native `controls:` validated via `rippflow controls validate workflow.yaml --json`:

- **Hard LLM budget ceilings:** `claims-workflow-llm-budget` (`$0.50` USD per workflow run, `$0.05` max exposure per operation) and `claims-per-claim-token-budget` (`25,000` output tokens per phase).
- **Human adjuster approval gate (`human-adjuster-payout-gate`):**
  - Enforced before external payout/audit finalization (`before_external_side_effect`, `timeout: 24h`, `onTimeout: quarantine`).
  - Backed by `adjuster-approval-gate` (`type: async_tool`) using scoped HMAC / IAM-authenticated callback ingress (`callback.authenticated: true`).
  - Duplicate or forged callbacks are rejected fail-closed (`403 ASYNC_CALLBACK_UNAUTHORIZED` / `409 CALLBACK_REPLAY_CONFLICT`), and timeout expiration escalates (`escalated_timeout`) without ever issuing autonomous approval.
- **Immutable binding-decision separation:**
  - LLM extraction (`extract-documents`) is tagged `advisoryOnly: true`.
  - Deterministic TypeScript policy rules (`evaluate-policy-rules`) compute coverage caps, deductibles, and contradiction/missing-evidence flags with `llmMadeBindingDecision: false`.
  - Final audit package assembly (`assemble-audit-package`) fails closed (`ADJUSTER_APPROVAL_REQUIRED`) unless a verified human adjuster decision or explicit escalation/cancellation record exists.
