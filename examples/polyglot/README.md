# Polyglot Pipeline (Rust + Python + Node.js + Java)

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Intermediate** · 10–20 min · Local walkthrough

**Goal** — Pass one request through four runtimes.

**Flow** — Rust → Python → Node.js → Java

**Requirements** — Cargo · Python 3 · Node.js · JDK 21+

**Run locally** from the repository root

```sh
cargo build --locked --target-dir target --bin rust-example-handler && javac examples/java/RippflowHandler.java && rippflow dev examples/polyglot/polyglot.workflow.json --handlers examples/polyglot/polyglot.handlers.json --shards stmt-jan.pdf,stmt-feb.pdf
```

**Try changing it** — Change a handler while keeping its JSON contract.

**Next** — [Process sensor readings](../../examples/edge-native/README.md)
<!-- catalog:end -->

Runs a four-phase workflow where each phase dispatches a different language runtime over Rippflow's stdin/stdout JSON contract:

1. `ingest-packet` (`simulated.splitter`) -> Rust (`./target/debug/rust-example-handler`)
2. `parse-statement` (`simulated.ocr_extract`) -> Python (`python3 examples/python/handler.py`)
3. `verify-balance` (`simulated.balance_auditor`) -> Node.js (`node examples/node/handler.mjs`), requesting rework once on `stmt-feb.pdf`
4. `emit-underwriting-summary` (`simulated.underwriter_summary`) -> Java (`java -cp examples/java RippflowHandler`)

## Prerequisites

- `rippflow` CLI (`rippflow dev`)
- Rust (`cargo`), Python 3, Node.js, and JDK 21+

## Run Locally from Repository Root

```sh
cargo build --locked --target-dir target --bin rust-example-handler
javac examples/java/RippflowHandler.java
rippflow dev examples/polyglot/polyglot.workflow.json \
  --handlers examples/polyglot/polyglot.handlers.json \
  --shards stmt-jan.pdf,stmt-feb.pdf \
  --report polyglot-report.json
```

Expected: `stmt-feb.pdf` triggers one `rework` loop (`loopCount: 0` -> re-runs `parse-statement` with `dpi: 600`), then converges and completes (`status: completed`, exit code `0`).
