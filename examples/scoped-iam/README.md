# Read an Order with a Host-Mediated Approved IAM Capability (`examples/scoped-iam`)

Demonstrates Rippflow's **WASM-only credential-isolation boundary**: the workflow phase `read_order` runs inside strict **`wasm-micro`** (`../wasm-guests/dist/cloud_connectors.wasm`, zero AWS credentials, zero environment variables, zero raw AWS SDKs in the guest). Instead of assuming an IAM role inside the handler, the WASM guest declares `capabilityRoleAlias: orders-reader` and calls an allowlisted host capability proxy (`host::http_invoke`), while the **host** holds and signs requests with short-lived STS credentials for the approved `orders-reader` role.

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

Rippflow's engine explicitly enforces fail-closed isolation: attaching a direct `role:` to a WASM phase is rejected at execution time because WASM guests are never given AWS IAM credentials directly.

## Validate & Run Locally

```sh
scripts/rf-examples build --app examples-wasm --verify-certified-digests
(cd examples/scoped-iam && rippflow validate workflow.yaml --handlers handlers.json)
(cd examples/scoped-iam && rippflow dev workflow.json --handlers handlers.json --json)
```

Expected: `status: completed` with `"embeddedAwsCredentials": false`, `"sandbox": "wasm-micro"`, and `"credentialBoundary": "host_mediated_scoped_role_proxy"`.

## Operator Setup for AWS Capability Proxy (`role-template.json`)

The included [`role-template.json`](role-template.json) CloudFormation template provisions the read-only `orders-reader` IAM role (`dynamodb:GetItem` on `app-orders`) for the trusted **host capability proxy** in an operator's AWS installation — never mounted into the WASM guest:

```sh
aws cloudformation deploy \
  --stack-name example-orders-reader \
  --template-file examples/scoped-iam/role-template.json \
  --capabilities CAPABILITY_IAM \
  --parameter-overrides \
    RunnerRoleArn="$EXAMPLE_RUNNER_ROLE_ARN" \
    InstallationId="$EXAMPLE_INSTALLATION_ID"
```

See [`docs/CLOUD-IAM-COMPATIBILITY.md`](../../docs/CLOUD-IAM-COMPATIBILITY.md) for the host-mediated connection architecture and Cloud WASM staged readiness boundary (`wasm-runtime-v1`).
