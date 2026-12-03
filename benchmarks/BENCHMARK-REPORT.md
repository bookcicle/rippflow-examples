# RF-EXAMPLES-01 — Reproducible Local Performance & Cost Benchmark Report

> **Scope & Methodology Notice:** All measurements below are local Linux `x86_64` execution measurements against the pinned `release/wasm` embedded Wasmtime `49.0.7` runtime. Local timings are **not** extrapolated into guaranteed AWS Cloud production costs. All AI benchmarks use the deterministic mock provider (`deterministic_mock`), strictly separated from live paid provider performance.

## Environment & Runtime Provenance

- **Host OS / Arch:** `Linux 7.3.6-300.fc45.x86_64 (x86_64)`
- **CPU / RAM:** `Intel(R) Core(TM) i9-14900K` (32 logical cores, 128463 MiB RAM)
- **`rippflow-core` SHA:** `68b14ded6fd8ef4537602872c151bea138b10f6a`
- **`rippflow-cli` SHA:** `ace646e4b7cf89a2319e11c5f7ddebd678145b97`
- **`rippflow-examples` SHA:** `3615ae320157cbcfc1cebe15513e60afd4e66070`
- **Wasmtime Engine:** `49.0.7` (`wasm-micro` strict envelope: 32 MiB linear memory, 50M fuel, 5s timeout)
- **Dataset generation excluded:** Yes (Meridian Scientific datasets generated prior to workflow timing).

## WASM Artifact Cold Compile & Footprint Summary

| Application | Languages | Artifact | Size (KiB) | Cold Compile (ms) | SHA-256 (prefix) |
|---|---|---|---:|---:|---|
| `million-file-processing` | rust | `handler.wasm` | 228.4 | 39.09 | `6dc1ace223636dbd` |
| `enterprise-etl` | rust | `handler.wasm` | 274.3 | 47.09 | `aa440c3cd3ba733e` |
| `model-evaluation` | rust, ts | `evaluator_rust.wasm` | 194.5 | 27.61 | `634713c3b5d312dc` |
| `model-evaluation` | rust, ts | `scorer_ts.wasm` | 11223.5 | 834.28 | `d9a639c1bee8876b` |
| `software-engineering-agent` | rust | `handler.wasm` | 178.2 | 31.31 | `5c94359e57f4a612` |
| `insurance-claims` | rust, ts | `claims_rust.wasm` | 244.8 | 32.91 | `7df562ecc8780b21` |
| `insurance-claims` | rust, ts | `policy_ts.wasm` | 11212.4 | 869.07 | `77962a74ebeed78b` |
| `equipment-diagnostics` | rust | `offline_diag.wasm` | 148.8 | 28.25 | `2cb77e54f3c5c024` |
| `equipment-diagnostics` | rust | `cloud_diag.wasm` | 187.1 | 20.36 | `5682e509f875b2a2` |

## End-to-End Multi-Scenario & Orchestration Latency

| Application | Kind | Iterations | P50 (ms) | P95 (ms) | P99 (ms) | Mean (ms) |
|---|---|---:|---:|---:|---:|---:|
| `million-file-processing` | deterministic | 2 | 7573.12 | 7608.661 | 7611.82 | 7573.12 |
| `enterprise-etl` | deterministic | 2 | 3744.8 | 3831.92 | 3839.664 | 3744.8 |
| `model-evaluation` | ai | 2 | 22163.03 | 22950.818 | 23020.844 | 22163.03 |
| `software-engineering-agent` | ai | 2 | 9052.84 | 9454.627 | 9490.341 | 9052.84 |
| `insurance-claims` | ai | 2 | 19979.265 | 20498.128 | 20544.25 | 19979.26 |
| `equipment-diagnostics` | ai-edge | 2 | 9086.2 | 9340.072 | 9362.638 | 9086.2 |

## Future Cross-Orchestrator Harness Design

`benchmarks/run_benchmarks.py` defines an abstract `BenchmarkTarget` interface (`RippflowLocalWasmTarget` implemented today) designed to plug in equivalent `AwsStepFunctionsStandardTarget`, `AwsStepFunctionsExpressTarget`, and `TemporalTarget` runners in a subsequent comparative phase without altering the Meridian Scientific datasets or independent ground-truth verifiers.
