# Résumé Analysis DAG (WASM)

Exercises a multi-branch diamond DAG inside strict air-gapped **`wasm-micro`** (`../wasm-guests/dist/classic_rust.wasm`) where `resume-scope-runner` fans out into parallel branches that converge at `finalize-resume-analysis`.

## Build & Run Locally

```sh
scripts/rf-examples build --app examples-wasm --verify-certified-digests
(cd examples/resume && rippflow dev resume.workflow.json \
  --handlers resume.handlers.json \
  --report resume-report.json)
```

Expected: all eight phases complete and converge cleanly at `finalize-resume-analysis` (exit code `0`).
