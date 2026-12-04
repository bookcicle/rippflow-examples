# Shared WASI 0.2 WASM Guests (`examples/wasm-guests/`)

Portable WASI 0.2 Component Model handlers (`rippflow:handler@1.0.0`, `wasm-micro`) powering every converted classic, edge, cloud-connector, async, and dev-automation example under `examples/`:

| Component | Source | Language | Sandbox Capabilities | Examples Served |
|---|---|---|---|---|
| `dist/classic_rust.wasm` | [`classic-rust/`](classic-rust/) | Rust (`wasm32-wasip2`) | `httpOutbound: false`, 0 FS, 0 env | `hello`, `media`, `resume`, `failure`, `fintech-reconciliation`, `polyglot` (Rust stages), `local-async-tools` (`finish`), `multi-model-review` (`publish_pr`, `decision`, `human_gate`), `async-research-agent` (`ingest-corpus`, `publish-brief`) |
| `dist/classic_ts.wasm` | [`classic-ts/`](classic-ts/) | TypeScript (`@bytecodealliance/componentize-js`, `disableFeatures: ['http', 'fetch-event']`) | `httpOutbound: false`, 0 FS, 0 env | `polyglot` (`parse-statement`, `verify-balance`) |
| `dist/edge_wasm.wasm` | [`edge-wasm/`](edge-wasm/) | Rust (`wasm32-wasip2`) | `httpOutbound: false`, 0 FS, 0 env | `edge-native/{sensor,vision,document,recovery}` (certified on `rippflow dev` + SQLite `rippflow edge run`) |
| `dist/cloud_connectors.wasm` | [`cloud-connectors/`](cloud-connectors/) | Rust (`wasm32-wasip2`) | Host-mediated loopback HTTP proxy (`orders.read`, `s3.pull`, `s3.push`, fail-closed `MISSING_PROXY_BINDING` in `connectorMode: "connected"`); `httpOutbound: false` on `orders.mutate` | `scoped-iam`, `s3-pipeline` (zero AWS credentials inside WASM; paired with [`aws_capability_proxy.py`](aws_capability_proxy.py) `--backend local` simulation; `--backend aws` STS deferred fail-closed pending host `X-Rippflow-Auth` caller-to-role signing) |
| `dist/dev_automation.wasm` | [`dev-automation/`](dev-automation/) | Rust (`wasm32-wasip2`) | `httpOutbound: false`, 0 FS, 0 env | `pr-pipeline` (`bind_shard`, `route_test_outcome`, `route_review_outcome`), `release-train` (`bind_shard`), `nightwatch` (`bind_shard`) |

## Build & Verify

```sh
# Build all 5 guests and verify certified digests fail-closed
scripts/rf-examples build --app examples-wasm --clean-npm --verify-certified-digests

# Sync only the non-deterministic TypeScript Wizer pin on a fresh checkout
scripts/rf-examples build --app examples-wasm --sync-wizer-pins

# Run Rust + TypeScript unit tests
cargo test --locked -p classic-examples-rust-wasm -p edge-examples-wasm -p cloud-connectors-wasm -p dev-automation-wasm
(cd examples/wasm-guests/classic-ts && npm test)

# Run full end-to-end verification across all converted examples
python3 scripts/test_classic_wasm_examples.py
```
