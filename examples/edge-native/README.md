# Air-Gapped Edge WASM Examples (`examples/edge-native/`)

Four air-gapped edge workflows powered by a single portable WASI 0.2 Component Model guest (`../wasm-guests/dist/edge_wasm.wasm`, `wasm-micro`, `httpOutbound: false`, 0 filesystem preopens, 0 env vars) — running identically on local `rippflow dev` and durable SQLite WAL `rippflow edge run`:

1. Build and validate the WASM guest from repository root:

```sh
scripts/rf-examples build --app examples-wasm --verify-certified-digests
```

2. Validate and run locally (`rippflow dev`) or on durable SQLite Edge (`rippflow edge run --db`):

```sh
# Sensor threshold triage
(cd examples/edge-native/sensor && rippflow edge run --workflow workflow.json --handlers handlers.json --input input.json --db /tmp/edge-sensor.db --json)

# Vision multi-branch inspection join
(cd examples/edge-native/vision && rippflow edge run --workflow workflow.json --handlers handlers.json --input input.json --db /tmp/edge-vision.db --json)

# Document deterministic transform + SHA-256 checksum
(cd examples/edge-native/document && rippflow edge run --workflow workflow.json --handlers handlers.json --input input.json --db /tmp/edge-doc.db --json)

# Checkpoint & retryable fault recovery
(cd examples/edge-native/recovery && rippflow edge run --workflow workflow.json --handlers handlers.json --shards shard-001 --db /tmp/edge-recovery.db --json)
```

- **Sensor (`sensor/`):** Evaluates temperature threshold deterministically and emits `alert: true` when above threshold (`airGapped: true`).
- **Vision (`vision/`):** Evaluates brightness and object branches and joins them into an inspection decision.
- **Document (`document/`):** Ingest -> validate -> transform -> artifact with deterministic SHA-256 checksum and byte count.
- **Recovery (`recovery/`):** Deterministic fault-injection fixture inside `edge_wasm.wasm` (`fault` service) for verifying checkpoint and recovery paths without native subprocess binaries.
