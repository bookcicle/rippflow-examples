# Media Segment Transcoder (WASM)

Simulates parallel video segment transcoding, loudness QA rework on `scene-02.mp4`, and HLS master playlist fan-in stitching inside strict air-gapped **`wasm-micro`** (`../wasm-guests/dist/classic_rust.wasm`).

## Build & Run Locally

```sh
scripts/rf-examples build --app examples-wasm --verify-certified-digests
(cd examples/media && rippflow dev media.workflow.json \
  --handlers media.handlers.json \
  --shards scene-01.mp4,scene-02.mp4 \
  --report media-report.json)
```

Expected: `loudness-qa` returns `rework` once for `scene-02.mp4` (`override_inputs: { "normalize_audio": true }`), re-runs `transcode-segment` for that shard, and converges with exit code `0`.
