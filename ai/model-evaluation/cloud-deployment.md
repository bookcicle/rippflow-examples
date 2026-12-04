# Cloud Deployment Guide — AI Model Evaluation and Benchmarking (`ai/model-evaluation`)

This guide documents how Reference Application 06 transitions from local/edge WASM execution (`rippflow dev`, `rippflow edge run --db`) to a customer-owned Rippflow Cloud deployment without exposing storage credentials, LLM API keys, or ambient network access to WASM guests.

## 1. Zero-Credential Guest Security Invariant

Both portable WASI 0.2 components (`dist/evaluator_rust.wasm` and `dist/scorer_ts.wasm`) execute under the strict `wasm-micro` isolation envelope:

- **0 filesystem preopens** — guests never touch host disks directly.
- **0 environment variables** — guests never see AWS keys, IAM tokens, or commercial LLM API keys.
- **Explicit outbound HTTP allowlist** — guests only call the trusted host capability broker via `rippflow:handler/host@1.0.0::http-invoke`.
- **Disabled WASI HTTP imports** — `dist/scorer_ts.wasm` is built with `disableFeatures: ['http', 'fetch-event']` so SpiderMonkey cannot bypass Rippflow's host HTTP broker.

## 2. Customer-Owned Storage Connection (AWS IAM Role Model)

In local/CI execution, `rf-broker` uses `StorageConnectionRef::LocalFs`. In Cloud deployment, dataset reads (`eval/dataset-v1.json`) and report writes (`eval-matrix/`, `eval-cells/`, `model-evaluation-report.json`) are brokered by a trusted host service referencing an authorized customer-owned IAM role connection:

```json
{
  "storageConnection": {
    "kind": "aws_iam_role_connection",
    "connectionId": "conn_meridian_eval_s3_prod",
    "bucket": "meridian-scientific-eval-artifacts",
    "prefix": "model-eval/",
    "region": "us-east-1"
  }
}
```

Raw AWS credentials (`AKIA...`, `ASIA...`, `awsSecretAccessKey`, `awsSessionToken`) are strictly forbidden in workflow inputs, options, and handler manifests.

## 3. Declarative Cloud `controls:` vs Local Host-Broker Budget Enforcement

This application explicitly distinguishes two enforcement surfaces:

| Surface | Manifest | Mechanism | Scope Label |
|---|---|---|---|
| **Cloud Control Plane** | `workflow.yaml` (`controls:` block) | Rippflow declarative limits & budgets validated via `rippflow controls validate workflow.yaml --json` | Cloud Control Plane (`policyVersion: 1`) |
| **Local / Edge Host Broker** | `workflow.json` + `rf-broker` (`AtomicBudgetLedger`) | Mutex-serialized pre-execution reservation, post-call reconciliation, release on 429/503, and conservative retention (`UnknownOutcomeRetained`) on post-submission 504 timeouts | `application_level_host_broker` |

> **Important:** Embedded `rippflow edge run --db` intentionally rejects cloud-only `controls:` blocks fail-closed because edge deployments do not connect to a Cloud Control Plane. Use `workflow.yaml` with `rippflow controls validate` and `rippflow dev`, and use `workflow.json` with `rippflow edge run --db` and `rippflow edge recover --db`.

## 4. Production Capability Grant & `X-Rippflow-Auth`

For Cloud deployments (when the target Controller advertises capability `wasm-runtime-v1` via `/v1/installation`), tighten `handlers.json` to require HTTPS, forbid loopback, restrict `allowedHosts` to the internal signed model/artifact gateway, and enable trusted host-side `X-Rippflow-Auth` signing:

```json
"wasmCapabilities": {
  "httpOutbound": {
    "enabled": true,
    "allowedHosts": ["eval-broker.internal.meridian.example"],
    "allowedPorts": [443],
    "requireHttps": true,
    "allowLoopbackForLocalDev": false,
    "allowRippflowAuthSigning": true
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
```

## 5. Live LLM Provider Guardrails (Fail-Closed Default)

Commercial live providers (OpenAI-compatible, Anthropic, Bedrock, etc.) are **disabled by default**:

1. `guest-rust` rejects non-`mock-*` providers or non-`deterministic_mock` modes fail-closed (`LIVE_LLM_DISABLED`, `LIVE_LLM_BUDGET_REQUIRED`, `LIVE_LLM_HOST_CAPABILITY_DENIED`).
2. `shared/llm-providers` enforces `RIPPFLOW_EXAMPLES_ALLOW_LIVE_LLM=1` **and** `RIPPFLOW_EXAMPLES_MAX_SPEND_USD > 0` on the host broker before issuing any billable external call.
3. All evaluation reports stamp `providerExecutionMode: "deterministic_mock"` and `liveProviderResultsIncluded: false` whenever mock providers execute, ensuring simulated metrics can never be confused with measured live commercial model benchmarks.

## 6. Staged Readiness Status

- **Local Development (`rippflow dev`)**: Certified on `wasm-micro` (Rust + TypeScript polyglot WASM).
- **Standalone Edge / SQLite Recovery (`rippflow edge run --db`, `edge recover --db`)**: Certified on `wasm-micro` with durable shard checkpoints and LLM idempotency cache recovery.
- **Managed Cloud WASM Execution**: Deferred pending Controller `wasm-runtime-v1` enablement; manifests and pinned SHA-256 digests are Cloud-ready.
