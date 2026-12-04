# RF-EXAMPLES-01 — Reproducible Local Performance & Cost Benchmark Report

> **Scope & Methodology Notice:** All measurements below are local Linux `x86_64` execution measurements against the pinned `release/wasm` embedded Wasmtime `49.0.7` runtime. Local timings are **not** extrapolated into guaranteed AWS Cloud production costs. All AI benchmarks use the deterministic mock provider (`deterministic_mock`), strictly separated from live paid provider performance.

## Environment & Runtime Provenance

- **Host OS / Arch:** `Linux 7.3.6-300.fc45.x86_64 (x86_64)`
- **CPU / RAM:** `Intel(R) Core(TM) i9-14900K` (32 logical cores, 128463 MiB RAM)
- **`rippflow-core` SHA:** `68b14ded6fd8ef4537602872c151bea138b10f6a`
- **`rippflow-cli` SHA:** `eefb0a97394a4e1e06a8445118f47baca86b27db`
- **`rippflow-examples` SHA:** `0f7026b3791ebd4e4469633bee4f2e06b487f87f`
- **Wasmtime Engine:** `49.0.7` (`wasm-micro` strict envelope: 32 MiB linear memory, 50M fuel, 5s timeout)
- **Dataset generation excluded:** Yes (Meridian Scientific datasets generated prior to workflow timing).

## WASM Artifact Cold Compile & Footprint Summary

| Application | Languages | Artifact | Size (KiB) | Cold Compile (ms) | SHA-256 (prefix) |
|---|---|---|---:|---:|---|
| `million-file-processing` | rust | `handler.wasm` | 228.4 | 36.94 | `6dc1ace223636dbd` |
| `enterprise-etl` | rust | `handler.wasm` | 274.3 | 44.66 | `aa440c3cd3ba733e` |
| `model-evaluation` | rust, ts | `evaluator_rust.wasm` | 194.5 | 29.86 | `634713c3b5d312dc` |
| `model-evaluation` | rust, ts | `scorer_ts.wasm` | 11223.5 | 793.4 | `9ac15c46af5b03c5` |
| `software-engineering-agent` | rust | `handler.wasm` | 178.2 | 27.55 | `5c94359e57f4a612` |
| `insurance-claims` | rust, ts | `claims_rust.wasm` | 244.8 | 34.57 | `7df562ecc8780b21` |
| `insurance-claims` | rust, ts | `policy_ts.wasm` | 11212.4 | 752.58 | `656562e710134159` |
| `equipment-diagnostics` | rust | `offline_diag.wasm` | 148.8 | 27.03 | `2cb77e54f3c5c024` |
| `equipment-diagnostics` | rust | `cloud_diag.wasm` | 187.1 | 26.53 | `5682e509f875b2a2` |
| `software-supply-chain-security` | rust, ts | `supply_chain_rust.wasm` | 310.3 | 45.59 | `abd83ab6aebd5cff` |
| `software-supply-chain-security` | rust, ts | `reporter_ts.wasm` | 11258.4 | 779.03 | `c46c280c707b2420` |

## End-to-End Multi-Scenario & Orchestration Latency

| Application | Kind | Iterations | P50 (ms) | P95 (ms) | P99 (ms) | Mean (ms) |
|---|---|---:|---:|---:|---:|---:|
| `million-file-processing` | deterministic | 2 | 7462.795 | 7506.369 | 7510.242 | 7462.8 |
| `enterprise-etl` | deterministic | 2 | 3730.215 | 3795.155 | 3800.927 | 3730.22 |
| `model-evaluation` | ai | 2 | 23594.905 | 24469.683 | 24547.441 | 23594.9 |
| `software-engineering-agent` | ai | 2 | 7874.07 | 7963.053 | 7970.963 | 7874.07 |
| `insurance-claims` | ai | 2 | 19610.75 | 20281.259 | 20340.86 | 19610.75 |
| `equipment-diagnostics` | ai-edge | 2 | 6235.155 | 6341.72 | 6351.192 | 6235.16 |
| `software-supply-chain-security` | ai-security | 2 | 30500.375 | 34997.833 | 35397.607 | 30500.38 |

## Future Cross-Orchestrator Harness Design

`benchmarks/run_benchmarks.py` defines an abstract `BenchmarkTarget` interface (`RippflowLocalWasmTarget` implemented today) designed to plug in equivalent `AwsStepFunctionsStandardTarget`, `AwsStepFunctionsExpressTarget`, and `TemporalTarget` runners in a subsequent comparative phase without altering the Meridian Scientific datasets or independent ground-truth verifiers.
