# FinTech Statement Reconciliation (WASM)

Demonstrates sharded statement parsing, math reconciliation, single-shard `rework` on `stmt-feb.pdf` (`loopCount: 0` -> re-runs `parse-statement` with `dpi: 600`), and fan-in underwriting summary inside strict air-gapped **`wasm-micro`** (`../wasm-guests/dist/classic_rust.wasm`).

## Build & Run Locally

```sh
scripts/rf-examples build --app examples-wasm --verify-certified-digests
(cd examples/fintech-reconciliation && rippflow validate workflow.yaml --handlers handlers.json)
(cd examples/fintech-reconciliation && rippflow dev workflow.json \
  --handlers handlers.json \
  --shards stmt-jan.pdf,stmt-feb.pdf \
  --report fintech-report.json)
```

You can also scaffold a minimal reconciliation project in a new directory with `rippflow init my-app`.
