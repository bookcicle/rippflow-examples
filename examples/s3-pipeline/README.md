# Rippflow S3 Pull -> Air-Gapped Mutate -> S3 Push WASM Pipeline (`examples/s3-pipeline`)

Demonstrates a 3-phase WASI 0.2 WASM pipeline (`../wasm-guests/dist/cloud_connectors.wasm`, `default_group: wasm-micro`) with strict per-phase network & credential separation — **zero embedded AWS credentials or `boto3` inside the WASM guest**:

1. `pull_from_s3` (`s3.pull`, `capabilityRoleAlias: s3-reader`): reads `s3://app-orders/raw/<shard>.json` via the host-mediated `s3-reader` capability proxy endpoint (`/v1/roles/s3-reader/s3/get`) and forwards the pipeline binding to downstream phases.
2. `mutate_records` (`orders.mutate`, **`httpOutbound.enabled: false`**): executes **100% air-gapped** inside `wasm-micro` (zero network, zero credentials), normalizes line items, computes basis-point tax (`taxRateBps: 825`), and emits a canonical SHA-256 content digest.
3. `push_to_s3` (`s3.push`, `capabilityRoleAlias: s3-writer`): writes `s3://app-orders/processed/<shard>.json` via the host-mediated `s3-writer` capability proxy endpoint (`/v1/roles/s3-writer/s3/put`) and verifies the write receipt (`written: true`, `proxyVerified: true`).

## 1. Mock Quick Start (Credential-Free, No Proxy Required)

```sh
scripts/rf-examples build --app examples-wasm --verify-certified-digests
(cd examples/s3-pipeline && rippflow validate workflow.yaml --handlers handlers.json)
(cd examples/s3-pipeline && rippflow dev workflow.json --handlers handlers.json --shards a,b --json)
```

Expected: `pull_from_s3` (`localMock: true`, `embeddedAwsCredentials: false`) -> `mutate_records` (`airGapped: true`, `taxCents: 2475`, `totalCents: 32475`) -> `push_to_s3` (`localMock: true`, `written: true`).

> **Fail-Closed Connected Guard:** Passing `{"connectorMode": "connected"}` without `proxyUrl` fails closed with `MISSING_PROXY_BINDING` — a mock write receipt can **never** stand in for a connected S3 write.

## 2. Runnable Proxy-Backed S3 Read -> Mutate -> Write Walkthrough (Local Store)

Start the host-side scoped AWS capability proxy in Terminal 1 (`--seed-demo` writes `app-orders/raw/a.json` [4×11000 = 44000c] and `raw/b.json` [1×20000 = 20000c]):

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

# Verify the actual processed objects written by `s3-writer` through the proxy:
cat /tmp/rf-s3-demo/s3/app-orders/processed/a.json   # subtotal 44000, tax 3630, total 47630
cat /tmp/rf-s3-demo/s3/app-orders/processed/b.json   # subtotal 20000, tax 1650, total 21650

# Verify proxy audit log shows s3-reader read raw/* and s3-writer wrote processed/*:
curl -s http://127.0.0.1:4570/v1/audit | python3 -m json.tool
```

Verify role enforcement (binding `pushProxyUrl` to read-only `s3-reader` MUST fail closed with `HOST_PROXY_HTTP_403` and write nothing):

```sh
python3 -c 'import json; open("/tmp/s3-bad-role.json","w").write(json.dumps({"connectorMode":"connected","proxyUrl":"http://127.0.0.1:4570/v1/roles/s3-reader","pushProxyUrl":"http://127.0.0.1:4570/v1/roles/s3-reader","bucket":"app-orders","rawPrefix":"raw","processedPrefix":"processed"}))'
(cd examples/s3-pipeline && rippflow dev workflow.json --handlers handlers.json --input /tmp/s3-bad-role.json --shards a --json)
```

## 3. LocalStack / AWS S3 + STS Walkthrough (`--backend aws`)

To exercise real AWS S3 and `sts:AssumeRole` against a LocalStack Docker container (or real AWS account) while keeping WASM guests strictly credential-free:

```sh
# 1. Start LocalStack (S3 + STS) on 127.0.0.1:4566
docker run --rm -d --name rf-localstack -p 127.0.0.1:4566:4566 \
  -e SERVICES=s3,sts localstack/localstack:3

# 2. Create bucket and seed raw inputs
export AWS_ENDPOINT_URL=http://127.0.0.1:4566 AWS_REGION=us-east-1 \
       AWS_ACCESS_KEY_ID=test AWS_SECRET_ACCESS_KEY=test
aws --endpoint-url "$AWS_ENDPOINT_URL" s3 mb s3://app-orders
printf '{"orderId":"a","items":[{"sku":"MS-A","qty":4,"unitPriceCents":11000}]}\n' \
  | aws --endpoint-url "$AWS_ENDPOINT_URL" s3 cp - s3://app-orders/raw/a.json
printf '{"orderId":"b","items":[{"sku":"MS-B","qty":1,"unitPriceCents":20000}]}\n' \
  | aws --endpoint-url "$AWS_ENDPOINT_URL" s3 cp - s3://app-orders/raw/b.json

# 3. Start the host capability proxy with `--backend aws` (assumes s3-reader & s3-writer via STS on the host)
python3 examples/wasm-guests/aws_capability_proxy.py \
  --bind 127.0.0.1:4570 \
  --backend aws \
  --aws-endpoint-url http://127.0.0.1:4566 \
  --s3-reader-role-arn arn:aws:iam::111122223333:role/s3-reader \
  --s3-writer-role-arn arn:aws:iam::111122223333:role/s3-writer

# 4. Run the identical WASM workflow against the AWS-backed proxy & inspect persisted S3 outputs
(cd examples/s3-pipeline && rippflow dev workflow.json \
  --handlers handlers.json \
  --input input.connected.example.json \
  --shards a,b)
aws --endpoint-url "$AWS_ENDPOINT_URL" s3 cp s3://app-orders/processed/a.json -
aws --endpoint-url "$AWS_ENDPOINT_URL" s3 cp s3://app-orders/processed/b.json -

# 5. Stop LocalStack when finished
docker stop rf-localstack
```

`mutate_records` retains `httpOutbound.enabled: false` in `handlers.json` and executes with zero network access and zero AWS credentials in all modes. Native managed Cloud WASM capability bindings await Controller capability `wasm-runtime-v1`; see [`docs/CLOUD-IAM-COMPATIBILITY.md`](../../docs/CLOUD-IAM-COMPATIBILITY.md).
