# Polyglot WASM Pipeline (Rust WASM + TypeScript WASM)

Runs a four-phase WASI 0.2 Component Model workflow (`wasm-micro`, `rippflow:handler@1.0.0`) mixing **Rust** and **TypeScript** WASM components in the same DAG:

1. `ingest-packet` (`simulated.splitter`) -> **Rust WASM** (`../wasm-guests/dist/classic_rust.wasm`)
2. `parse-statement` (`simulated.ocr_extract`) -> **TypeScript WASM** (`../wasm-guests/dist/classic_ts.wasm`)
3. `verify-balance` (`simulated.balance_auditor`) -> **TypeScript WASM** (`../wasm-guests/dist/classic_ts.wasm`), requesting `rework` once on `stmt-feb.pdf`
4. `emit-underwriting-summary` (`simulated.underwriter_summary`) -> **Rust WASM** (`../wasm-guests/dist/classic_rust.wasm`)

## Prerequisites

- `rippflow` CLI (`0.1.4`, Wasmtime `48.0.11` LTS)
- Built WASM components from repository root:
  ```sh
  scripts/rf-examples build --app examples-wasm --clean-npm --verify-certified-digests
  scripts/rf-examples build --app examples-wasm --sync-wizer-pins
  ```

## Run Locally

```sh
cd examples/polyglot
rippflow dev polyglot.workflow.json \
  --handlers polyglot.handlers.json \
  --shards stmt-jan.pdf,stmt-feb.pdf \
  --report polyglot-report.json
```

Expected: `stmt-feb.pdf` triggers one `rework` loop (`loopCount: 0` -> re-runs `parse-statement` with `dpi: 600`), mixes `runtime: "wasm-rust"` and `runtime: "wasm-typescript"` events under strict `wasm-micro` (`httpOutbound: false`), and completes (`status: completed`, exit code `0`).
