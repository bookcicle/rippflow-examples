# Read an Order with a Host-Mediated Scoped Capability Proxy (`examples/scoped-iam`)

Demonstrates Rippflow's **WASM-only credential-isolation boundary** in **local simulation**: the workflow phase `read_order` runs inside strict **`wasm-micro`** (`../wasm-guests/dist/cloud_connectors.wasm`, zero AWS credentials, zero environment variables, zero `boto3` or AWS SDKs in guest memory). Instead of assuming an IAM role inside the handler, the WASM guest calls an allowlisted **host-mediated local capability proxy** (`host::http_invoke`), while policy enforcement stays outside the WASM sandbox on the host.

> **Scope — Local Simulation Only (AWS-Backed STS Execution Explicitly Deferred):**
> This example currently verifies the credential-free WASM mock quick start and the local loopback capability-proxy simulation (`--backend local`, allowing `dynamodb:GetItem` on `app-orders` and denying out-of-scope tables/writes with `403 ACCESS_DENIED`). Real AWS / LocalStack `sts:AssumeRole` execution (`--backend aws`) is **explicitly deferred and fails closed (`AWS_BACKEND_DEFERRED_CALLER_AUTH_REQUIRED`)** until the host runtime wires verified caller-to-role signing (`RippflowHttpAuthSigner` / `X-Rippflow-Auth`). See Section 3 below.

```yaml
name: read-order-with-approved-role
version: 2.0.0
default_group: wasm-micro
phases:
  read_order:
    service: orders.read
    inputs:
      table: app-orders
      orderId: order-123
      capabilityRoleAlias: orders-reader
    terminal: true
```

Rippflow's engine explicitly rejects attaching a direct `role:` to a WASM phase at execution time so WASM guests never receive AWS IAM credentials directly.

## 1. Mock Quick Start (Credential-Free, No Proxy Required)

```sh
scripts/rf-examples build --app examples-wasm --verify-certified-digests
(cd examples/scoped-iam && rippflow validate workflow.yaml --handlers handlers.json)
(cd examples/scoped-iam && rippflow dev workflow.json --handlers handlers.json --json)
```

Expected: `status: completed` with `"localMock": true`, `"embeddedAwsCredentials": false`, `"sandbox": "wasm-micro"`.

> **Fail-Closed Connected Guard:** Passing `{"connectorMode": "connected"}` **without** a `proxyUrl` binding fails closed with `MISSING_PROXY_BINDING` and never falls back silently to mock data.

## 2. Runnable Local Simulation Proxy Walkthrough (Allow + Out-of-Scope Deny)

Start the bundled host-side **local simulation** capability proxy (`examples/wasm-guests/aws_capability_proxy.py`, `--backend local`) in Terminal 1:

```sh
python3 examples/wasm-guests/aws_capability_proxy.py \
  --bind 127.0.0.1:4570 \
  --backend local \
  --data-dir /tmp/rf-scoped-iam-demo \
  --seed-demo
```

In Terminal 2, run the **same WASM workflow** in explicit connected mode (`input.connected.example.json` binds `proxyUrl` to `/v1/roles/orders-reader`):

```sh
# 2a. Allowed read on approved table `app-orders` (succeeds, localMock: false, status: "ready")
(cd examples/scoped-iam && rippflow dev workflow.json \
  --handlers handlers.json \
  --input input.connected.example.json \
  --json)

# 2b. Out-of-scope table read MUST fail closed with HOST_PROXY_HTTP_403 (ACCESS_DENIED)
python3 -c 'import json; open("/tmp/iam-deny-table.json","w").write(json.dumps({"connectorMode":"connected","proxyUrl":"http://127.0.0.1:4570/v1/roles/orders-reader","table":"secret-orders","orderId":"order-999"}))'
(cd examples/scoped-iam && rippflow dev workflow.json --handlers handlers.json --input /tmp/iam-deny-table.json --json)

# 2c. Out-of-scope write (`put_item`) via read-only role MUST fail closed with HOST_PROXY_HTTP_403
python3 -c 'import json; open("/tmp/iam-deny-write.json","w").write(json.dumps({"connectorMode":"connected","proxyUrl":"http://127.0.0.1:4570/v1/roles/orders-reader","table":"app-orders","orderId":"order-123","operation":"put_item"}))'
(cd examples/scoped-iam && rippflow dev workflow.json --handlers handlers.json --input /tmp/iam-deny-write.json --json)

# 2d. Missing proxy binding MUST fail closed with MISSING_PROXY_BINDING
python3 -c 'import json; open("/tmp/iam-missing-proxy.json","w").write(json.dumps({"connectorMode":"connected"}))'
(cd examples/scoped-iam && rippflow dev workflow.json --handlers handlers.json --input /tmp/iam-missing-proxy.json --json)

# 2e. Inspect local simulation proxy audit trail showing allowed role & denied out-of-scope requests
curl -s http://127.0.0.1:4570/v1/audit | python3 -m json.tool
```

> **Local Simulation Boundary:** `--backend local` selects simulated role policies from the `/v1/roles/<role-alias>/...` request path for offline local development and CI teaching only (`"simulationOnly": true`, `"awsStsEnabled": false`). It does **not** authenticate callers across host processes and never invokes AWS STS or accesses real AWS resources.

## 3. Why AWS-Backed STS Mode Is Deferred & Reference `role-template.json`

Attempting to start the proxy with `--backend aws` fails closed immediately with `AWS_BACKEND_DEFERRED_CALLER_AUTH_REQUIRED` (zero `boto3` imports, zero `sts:AssumeRole` calls):

- **Current local CLI limitation (`GAP-13`):** In the pinned `rippflow` CLI (`471d2053`, `rippflow-cli/src/handler.rs:1585` and `src/wasm_cli.rs:1573`), `WasmInvocationRequest.auth_signer` is hardcoded to `None`. `rippflow-core/src/wasm_runtime/host.rs:1638-1643` enforces fail-closed semantics if a WASM guest sets `sign_rippflow_auth: true` without a configured host signer (`"X-Rippflow-Auth requested, but no trusted host signer is configured (no interim unsigned fallback permitted)"`).
- **Why path-selected roles cannot back real AWS STS:** A loopback listener limits network reach, not same-host callers. Without host-attested cryptographic caller identity (`X-Rippflow-Auth` / `RippflowHttpAuthSigner`) binding each workflow phase to its single permitted role on the host, a proxy selecting roles from the request path cannot prevent another local process or lower-privilege caller from selecting a higher-privilege AWS role before `sts:AssumeRole`.
- **Release gate for AWS-backed WASM execution:** Real AWS/LocalStack `sts:AssumeRole` execution remains deferred until host caller-auth signing (`RippflowHttpAuthSigner`) and managed Cloud `wasm-runtime-v1` capability bindings derive the permitted role strictly from verified caller identity and reject unauthorized caller-to-role access with `403` before any STS call. See [`docs/DEFECT-AND-CAPABILITY-GAP-REGISTER.md`](../../docs/DEFECT-AND-CAPABILITY-GAP-REGISTER.md) (`GAP-13`) and [`docs/CLOUD-IAM-COMPATIBILITY.md`](../../docs/CLOUD-IAM-COMPATIBILITY.md).

### Reference CloudFormation IAM Role Template (`role-template.json`)

The included [`role-template.json`](role-template.json) CloudFormation template is preserved as a **reference IAM least-privilege role template** (not executed by the local simulation proxy) showing the target DynamoDB `app-orders` table and read-only `orders-reader` IAM role (`dynamodb:GetItem` only, with `iam:*`, `sts:AssumeRole`, and `sts:GetFederationToken` denied) for future authenticated host/Cloud installations.
