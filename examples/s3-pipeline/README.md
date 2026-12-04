# Rippflow S3 Pull -> Air-Gapped Mutate -> S3 Push WASM Pipeline (`examples/s3-pipeline`)

Demonstrates a 3-phase WASI 0.2 WASM pipeline (`../wasm-guests/dist/cloud_connectors.wasm`, `default_group: wasm-micro`) with strict per-phase network & credential separation — **zero embedded AWS credentials or `boto3` inside the WASM guest**:

1. `pull_from_s3` (`s3.pull`, `capabilityRoleAlias: s3-reader`): reads `s3://app-orders/raw/<shard>.json` via the host-mediated local simulation `s3-reader` capability proxy endpoint (`/v1/roles/s3-reader/s3/get`) and forwards the pipeline binding to downstream phases.
2. `mutate_records` (`orders.mutate`, **`httpOutbound.enabled: false`**): executes **100% air-gapped** inside `wasm-micro` (zero network, zero credentials), normalizes line items, computes basis-point tax (`taxRateBps: 825`), and emits a canonical SHA-256 content digest.
3. `push_to_s3` (`s3.push`, `capabilityRoleAlias: s3-writer`): writes `s3://app-orders/processed/<shard>.json` via the host-mediated local simulation `s3-writer` capability proxy endpoint (`/v1/roles/s3-writer/s3/put`) and verifies the write receipt (`written: true`, `proxyVerified: true`).

> **Scope — Local Simulation Only (AWS/LocalStack STS Execution Explicitly Deferred):**
> This example currently verifies the credential-free WASM mock quick start and the runnable **local simulation** capability proxy (`--backend local`, real filesystem object read -> air-gapped mutate -> filesystem write + `s3-reader` write `403` denial + fail-closed `MISSING_PROXY_BINDING`). Real AWS / LocalStack `sts:AssumeRole` execution (`--backend aws`) is **explicitly deferred and fails closed (`AWS_BACKEND_DEFERRED_CALLER_AUTH_REQUIRED`)** until the host runtime wires verified per-phase caller-to-role signing (`RippflowHttpAuthSigner` / `X-Rippflow-Auth`). See Section 3 below.

## 1. Mock Quick Start (Credential-Free, No Proxy Required)

```sh
scripts/rf-examples build --app examples-wasm --verify-certified-digests
(cd examples/s3-pipeline && rippflow validate workflow.yaml --handlers handlers.json)
(cd examples/s3-pipeline && rippflow dev workflow.json --handlers handlers.json --shards a,b --json)
```

Expected: `pull_from_s3` (`localMock: true`, `embeddedAwsCredentials: false`) -> `mutate_records` (`airGapped: true`, `taxCents: 2475`, `totalCents: 32475`) -> `push_to_s3` (`localMock: true`, `written: true`).

> **Fail-Closed Connected Guard:** Passing `{"connectorMode": "connected"}` without `proxyUrl` fails closed with `MISSING_PROXY_BINDING` — a mock write receipt can **never** stand in for a connected S3 write.

## 2. Runnable Local Simulation Proxy Walkthrough (Read -> Air-Gapped Mutate -> Write)

Start the host-side **local simulation** capability proxy in Terminal 1 (`--seed-demo` writes `app-orders/raw/a.json` [4×11000 = 44000c] and `raw/b.json` [1×20000 = 20000c]):

```sh
python3 examples/wasm-guests/aws_capability_proxy.py \
  --bind 127.0.0.1:4570 \
  --backend local \
  --data-dir /tmp/rf-s3-demo \
  --seed-demo
```

Run the pipeline in Terminal 2 using `input.connected.example.json` (which binds `s3.pull` to `/v1/roles/s3-reader` and `s3.push` to `/v1/roles/s3-writer`):

```sh
(cd examples/s3-pipeline && rippflow dev workflow.json \
  --handlers handlers.json \
  --input input.connected.example.json \
  --shards a,b \
  --report ../../s3-connected-report.json)

# Verify the actual processed objects written by `s3-writer` through the local simulation proxy:
cat /tmp/rf-s3-demo/s3/app-orders/processed/a.json   # subtotal 44000, tax 3630, total 47630
cat /tmp/rf-s3-demo/s3/app-orders/processed/b.json   # subtotal 20000, tax 1650, total 21650

# Verify proxy audit log shows s3-reader read raw/* and s3-writer wrote processed/*:
curl -s http://127.0.0.1:4570/v1/audit | python3 -m json.tool
```

Verify simulated role policy enforcement (binding `pushProxyUrl` to read-only `s3-reader` MUST fail closed with `HOST_PROXY_HTTP_403` and write nothing):

```sh
python3 -c 'import json; open("/tmp/s3-bad-role.json","w").write(json.dumps({"connectorMode":"connected","proxyUrl":"http://127.0.0.1:4570/v1/roles/s3-reader","pushProxyUrl":"http://127.0.0.1:4570/v1/roles/s3-reader","bucket":"app-orders","rawPrefix":"raw","processedPrefix":"processed"}))'
(cd examples/s3-pipeline && rippflow dev workflow.json --handlers handlers.json --input /tmp/s3-bad-role.json --shards a --json)
```

> **Local Simulation Boundary:** `--backend local` selects simulated role policies from `/v1/roles/<role-alias>/...` for offline local teaching and CI verification only (`"simulationOnly": true`, `"awsStsEnabled": false`). It does **not** authenticate callers across host processes or prevent `pull_from_s3` from calling another loopback path, and never invokes AWS STS or real S3.

## 3. Why AWS / LocalStack STS Mode Is Deferred Pending Host Caller-to-Role Binding

Attempting to start `examples/wasm-guests/aws_capability_proxy.py --backend aws` fails closed immediately with `AWS_BACKEND_DEFERRED_CALLER_AUTH_REQUIRED` (zero `boto3` imports, zero `sts:AssumeRole` calls):

- **Current local CLI limitation (`GAP-13`):** In the pinned `rippflow` CLI (`471d2053`, `rippflow-cli/src/handler.rs:1585` and `src/wasm_cli.rs:1573`), `WasmInvocationRequest.auth_signer` is hardcoded to `None`, and `rippflow-core/src/wasm_runtime/host.rs:1638-1643` fails closed if a WASM guest enables `sign_rippflow_auth: true` without a trusted host signer.
- **Why per-phase caller-to-role isolation requires host signing:** In `s3-pipeline`, `pull_from_s3` (`s3-reader`) and `push_to_s3` (`s3-writer`) share one workflow invocation input while `wasm-micro` supplies zero environment variables. Placing separate reader/writer bearer tokens in `--input` JSON would expose the writer credential to `pull_from_s3`, defeating caller-to-role isolation. True enforcement requires the trusted host runtime (`RippflowHttpAuthSigner` / `X-Rippflow-Auth` or Cloud `wasm-runtime-v1`) to cryptographically attest `(workflow, phase, service)` per outbound call so the proxy derives the single permitted AWS role from the verified caller identity and rejects cross-role access with `403` before any `sts:AssumeRole` call.
- `mutate_records` retains `httpOutbound.enabled: false` in `handlers.json` and executes with zero network access and zero AWS credentials in all modes. See [`docs/DEFECT-AND-CAPABILITY-GAP-REGISTER.md`](../../docs/DEFECT-AND-CAPABILITY-GAP-REGISTER.md) (`GAP-13`) and [`docs/CLOUD-IAM-COMPATIBILITY.md`](../../docs/CLOUD-IAM-COMPATIBILITY.md).
