# Read an Order with a Host-Mediated Approved IAM Role (`examples/scoped-iam`)

Demonstrates Rippflow's **WASM-only credential-isolation boundary**: the workflow phase `read_order` runs inside strict **`wasm-micro`** (`../wasm-guests/dist/cloud_connectors.wasm`, zero AWS credentials, zero environment variables, zero `boto3` or AWS SDKs in guest memory). Instead of assuming an IAM role inside the handler, the WASM guest calls an allowlisted **host-mediated capability proxy** (`host::http_invoke`), while the **host** holds and enforces least-privilege STS credentials for the approved `orders-reader` role.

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

## 2. Runnable Scoped-Role Proxy Walkthrough (Local Allow + Out-of-Scope Deny)

Start the bundled host-side capability proxy (`examples/wasm-guests/aws_capability_proxy.py`) in Terminal 1:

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

# 2e. Inspect host proxy audit trail showing allowed role & denied out-of-scope requests
curl -s http://127.0.0.1:4570/v1/audit | python3 -m json.tool
```

## 3. AWS & LocalStack Setup (`--backend aws` + `role-template.json`)

The included [`role-template.json`](role-template.json) CloudFormation template provisions the `app-orders` DynamoDB table and the read-only `orders-reader` IAM role (`dynamodb:GetItem` only) for the **trusted host proxy / runner**, never mounted inside the WASM guest:

```sh
aws cloudformation deploy \
  --stack-name example-orders-reader \
  --template-file examples/scoped-iam/role-template.json \
  --capabilities CAPABILITY_IAM \
  --parameter-overrides \
    RunnerRoleArn="$EXAMPLE_RUNNER_ROLE_ARN" \
    InstallationId="$EXAMPLE_INSTALLATION_ID"

EXAMPLE_READER_ROLE_ARN="$(aws cloudformation describe-stacks \
  --stack-name example-orders-reader \
  --query 'Stacks[0].Outputs[?OutputKey==`RoleArn`].OutputValue | [0]' \
  --output text)"

python3 - "$EXAMPLE_READER_ROLE_ARN" <<'PY'
import json, sys
policy = {"Version": "2012-10-17", "Statement": [{"Effect": "Allow", "Action": ["sts:AssumeRole", "sts:TagSession"], "Resource": sys.argv[1]}]}
with open('/tmp/assume-orders-reader.json', 'w') as stream:
    json.dump(policy, stream)
PY
aws iam put-role-policy \
  --role-name "$EXAMPLE_RUNNER_ROLE_NAME" \
  --policy-name AssumeExampleOrdersReader \
  --policy-document file:///tmp/assume-orders-reader.json

aws dynamodb put-item --table-name app-orders \
  --item '{"orderId":{"S":"order-123"},"status":{"S":"ready"}}'
```

Start the host capability proxy with `--backend aws` (requires host-side `boto3`; works against real AWS or LocalStack with `AWS_ENDPOINT_URL=http://127.0.0.1:4566`). The host proxy calls `sts:AssumeRole` with Rippflow's inline session guardrail policy and `rippflow:installation` session tag, then serves the WASM guest over loopback:

```sh
python3 examples/wasm-guests/aws_capability_proxy.py \
  --bind 127.0.0.1:4570 \
  --backend aws \
  --orders-reader-role-arn "$EXAMPLE_READER_ROLE_ARN" \
  --installation-id "$EXAMPLE_INSTALLATION_ID"

# Run the exact same WASM workflow against the AWS-backed host proxy:
(cd examples/scoped-iam && rippflow dev workflow.json \
  --handlers handlers.json \
  --input input.connected.example.json \
  --json)
```

Expected connected result:

```json
{"table":"app-orders","orderId":"order-123","status":"ready","roleAlias":"orders-reader","backend":"aws","localMock":false,"proxyVerified":true,"embeddedAwsCredentials":false}
```

### Permission Boundary & Staged Cloud Readiness

- The approved `orders-reader` role permits only `dynamodb:GetItem` on `app-orders`. Writes and other tables remain unauthorized (`403 ACCESS_DENIED`).
- Both the host proxy's STS inline session policy and Rippflow's installation guardrails explicitly deny `iam:*`, `sts:AssumeRole`, `sts:GetFederationToken`, and reserved Rippflow infrastructure patterns.
- In trusted installation release tooling for managed Cloud deployments, approved roles are registered against installation connection aliases (e.g. `registry.register_approved_role_with_dedicated_lambda(role_arn, Some("orders-reader"), None)?`). Native managed Cloud WASM capability bindings await Controller capability `wasm-runtime-v1`; see [`docs/CLOUD-IAM-COMPATIBILITY.md`](../../docs/CLOUD-IAM-COMPATIBILITY.md).
- **Cleanup:** Remove the `AssumeExampleOrdersReader` inline policy from `$EXAMPLE_RUNNER_ROLE_NAME` and delete the `example-orders-reader` CloudFormation stack when done.
