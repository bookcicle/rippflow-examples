# Rippflow Native Handler Reference Suite

Rippflow's primary example catalog (`ai/`, `deterministic/`, `examples/*`) is **WASM-first** (`wasm-micro`, `rippflow:handler@1.0.0`), but **Native Workflow Handlers remain a first-class, supported execution model and are not deprecated**.

This directory provides a minimal, self-contained reference suite for the qualified **Rust**, **TypeScript (Node.js 24)**, and **Python** native handler runtimes speaking Rippflow's stdin/stdout JSON contract (`RunnerContext` -> `PhaseOutcome`), alongside managed `java-standard`/`java-heavy` support in Rippflow Cloud.

## Distinguishing Rippflow Execution & Integration Models

| Model | Contract | When to Use |
| --- | --- | --- |
| **WASM Workflow Handlers** (`ai/`, `deterministic/`, `examples/*`) | WASI 0.2 Component Model (`rippflow:handler@1.0.0`, `wasm-micro`) | Default portable, deny-by-default sandboxed compute & orchestration |
| **Native Workflow Handlers** (`examples/native/`) | Subprocess stdin JSON (`RunnerContext`) -> stdout JSON (`PhaseOutcome`) | Native libraries, binaries, or language ecosystems outside WASI 0.2 (`rust-light`, `node-standard`, `python-light`, `java-standard`) |
| **External Workers** (`type: async_tool`, Cloud `sqs_queue`) | Asynchronous dispatch + authenticated callback (`scoped_token_hmac` / scoped STS) | Long-running LLM calls, git/shell automation, human approvals, or external worker fleets |
| **HTTP-Authenticated Receiving Services** (`RF-HTTP-AUTH-01` SDKs) | `rippflow-http-signature/v1` (ML-DSA-65 default, ML-DSA-87 trust authority) | Customer HTTP endpoints verifying inbound Rippflow requests |
| **Host Capability Proxies** (`examples/wasm-guests/aws_capability_proxy.py`) | Local loopback capability broker (`--backend local` simulation only; `--backend aws` fails closed pending full caller-to-role authorization contract in `GAP-13`) | Local development and least-privilege capability modeling |

## Reference Handlers

- [`rust/`](rust/src/main.rs) — Minimal Rust native handler (`rust-light`, zero external crates beyond `std`)
- [`typescript/`](typescript/handler.ts) — Minimal TypeScript native handler runnable directly on Node.js 24 (`node-standard`, zero npm dependencies)
- [`python/`](python/handler.py) — Minimal Python 3 native handler (`python-light`, stdlib only)

## Verification

```sh
python3 -m unittest discover -s examples/native -p 'test_*.py' -v
```
