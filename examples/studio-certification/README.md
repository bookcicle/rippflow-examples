# Bookcicle Studio App Release Certification (WASI 0.2 / `wasm-micro`)

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Advanced** · 30+ min · Local walkthrough

**Goal** — Produce a release verdict across eight phases.

**Flow** — Collect evidence → check → decide

**Requirements** — WASI 0.2 runtime

**Run locally** from the repository root

```sh
rippflow dev examples/studio-certification/workflow.json --handlers examples/studio-certification/handlers.json --input examples/studio-certification/input.json
```

**Try changing it** — Change one evidence input and compare verdicts.

**Next** — [Test seven portable workflows](../../examples/local-parity-reference/README.md)
<!-- catalog:end -->

Adapted from Bookcicle's real-world desktop app release certification workflow as a **portable WASI 0.2 WebAssembly component (`rippflow:handler@1.0.0`, `wasm-micro`)**. Runs an **8-phase parallel fan-out and fan-in Rippflow DAG** inside embedded Wasmtime with zero containers, zero native subprocesses, and zero cloud credentials inside handlers, computing an independent release verdict (`PASS` / `FAIL` / `BLOCKED`) strictly separated from workflow engine completion.

## Architecture

```mermaid
flowchart LR
    prepare --> lifecycle
    prepare --> dev
    prepare --> attribution
    prepare --> verify
    prepare --> propagate
    propagate --> capsules
    lifecycle --> report
    dev --> report
    attribution --> report
    verify --> report
    capsules --> report
```

### Key Patterns Demonstrated

1. **100% Portable WASI 0.2 Component (`wasm-micro`)** — Every phase executes inside an isolated fresh Wasmtime Store with SHA-256 artifact pinning (`wasmSha256`), strict memory/CPU fuel limits, zero host filesystem access, and zero native subprocesses.
2. **Independent Verdict Engine (`engine completion != release pass`)** — `report` independently validates all six certification tracks (`lifecycle`, `dev`, `attribution`, `verify`, `propagate`, `capsules`). Missing, duplicate, or malformed track reports fail closed as `BLOCKED`.
3. **Zero Cloud Credentials Inside Handlers** — In `full` and `endurance` modes, hosted dev smoke checks (`propagate`, `capsules`) accept run-scoped external `hostedEvidence` JSON passed via input and reject foreign-run artifacts fail-closed.
4. **Deterministic Per-Character Attribution Replay** — Replays 3 (`quick`), 100 (`full`), or 1,000 (`endurance`) seeded edit scenarios using splitmix64 + SHA-256 digests so verification is bit-identical across macOS, Linux, Windows, and WASM.
5. **Honest Evidence Boundaries & Redacted Advisory Payload** — `full` and `endurance` modes always retain explicit outstanding manual/physical verification rows (`ui.parity`, `fresh.receipt_pair`, `physical.macos_packaged`, `physical.windows_packaged`), and `report` emits a zero-path `redactedAdvisory` summary suitable for read-only AI review.

## Quickstart

Validate the prebuilt WASI 0.2 component and workflow contract:

```sh
cd examples/studio-certification
rippflow wasm validate dist/handler.wasm
rippflow validate workflow.json --handlers handlers.json
```

Run the 8-phase certification workflow locally in embedded Wasmtime (zero containers or Python/Node dependencies):

```sh
cd examples/studio-certification
rippflow dev workflow.json --handlers handlers.json --input input.json --profile
```

Run the Rust certification unit test suite:

```sh
cargo test --locked --manifest-path examples/studio-certification/Cargo.toml
```

Rebuild `dist/handler.wasm` from source (requires `rustup target add wasm32-wasip2`):

```sh
cd examples/studio-certification
rippflow wasm build
```

Package as a standalone offline Linux device/edge binary with embedded Wasmtime + SQLite WAL:

```sh
cd examples/studio-certification
rippflow edge build --target x86_64-unknown-linux-musl --device \
  --workflow-def workflow.json --handlers handlers.json \
  --features sqlite,license,wasm --out ./studio-cert-device
```
