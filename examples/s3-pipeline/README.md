# Rippflow S3 Pull -> Air-Gapped Mutate -> S3 Push WASM Pipeline (`examples/s3-pipeline`)

Demonstrates a 3-phase WASI 0.2 WASM pipeline (`../wasm-guests/dist/cloud_connectors.wasm`, `default_group: wasm-micro`) with strict per-phase network & credential separation — **zero embedded AWS credentials or SDKs inside the WASM guest**:

1. `pull_from_s3` (`s3.pull`, `capabilityRoleAlias: s3-reader`): fetches `s3://app-orders/raw/<shard>.json` via an allowlisted host capability proxy (`host::http_invoke`) or deterministic local mock fixture when no proxy URL is bound.
2. `mutate_records` (`orders.mutate`, **`httpOutbound.enabled: false`**): executes **100% air-gapped** inside `wasm-micro`, normalizes line items, computes integer tax/totals (`taxRateBps: 825`), and produces a canonical SHA-256 content digest.
3. `push_to_s3` (`s3.push`, `capabilityRoleAlias: s3-writer`): writes `s3://app-orders/processed/<shard>.json` through the host capability proxy (or deterministic local mock receipt).

## Build, Validate & Run Locally

```sh
scripts/rf-examples build --app examples-wasm --verify-certified-digests
(cd examples/s3-pipeline && rippflow validate workflow.yaml --handlers handlers.json)
(cd examples/s3-pipeline && rippflow dev workflow.json --handlers handlers.json --shards a,b --json)
```

Expected: `pull_from_s3` (`embeddedAwsCredentials: false`) -> `mutate_records` (`airGapped: true`, `taxCents: 2475`, `totalCents: 32475`) -> `push_to_s3` (`written: true`, `embeddedAwsCredentials: false`).
