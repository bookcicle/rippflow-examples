# Hello Workflow (`examples/hello`)

Minimal two-phase WASI 0.2 WASM starter (`default_group: wasm-micro`, `../wasm-guests/dist/classic_rust.wasm`, `httpOutbound: false`).

## Build & Run Locally

```sh
scripts/rf-examples build --app examples-wasm --verify-certified-digests
(cd examples/hello && rippflow validate workflow.yaml --handlers handlers.json)
(cd examples/hello && rippflow dev workflow.json --handlers handlers.json --report ../../hello-report.json)
```
