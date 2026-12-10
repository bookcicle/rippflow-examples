# Failure & Retry Semantics (WASM)

Demonstrates both bounded rework recovery and fail-closed WASM worker crash behavior (`../wasm-guests/dist/classic_rust.wasm`, `default_group: wasm-micro`) with `rippflow dev`:

Build first from repository root: `scripts/rf-examples build --app examples-wasm --verify-certified-digests`.

1. **`recoverable-item.bin`** returns `rework` on `audit-item` at `loopCount: 0` (`override_inputs: { "strict": false, "fallback_mode": true }`), re-runs `process-item`, passes `audit-item` on `loopCount: 1`, and completes:

```sh
(cd examples/failure && rippflow dev failure.workflow.json \
  --handlers failure.handlers.json \
  --shards ok-item.bin,recoverable-item.bin \
  --report failure-recovery-report.json)
```

2. **`fatal-crash.bin`** intentionally returns `SIMULATED_FATAL_CRASH` in `process-item`, exhausts `sla.max_attempts: 2`, and fails closed (exit code `1`):

```sh
(cd examples/failure && rippflow dev failure.workflow.json \
  --handlers failure.handlers.json \
  --shards ok-item.bin,fatal-crash.bin)
```
