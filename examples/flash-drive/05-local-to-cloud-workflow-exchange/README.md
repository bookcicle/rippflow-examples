# Scenario 05 — Local-to-Cloud Workflow Artifact Exchange

Demonstrates how Rippflow workflows exchange lightweight `flash://v1/...` URI references between local development and cloud/BYOC execution while preserving four core architectural invariants:

1. **Zero orchestration hot-path dependency & BYOC compatibility**: ordinary workflows without `flash://` URIs execute with **zero Flash Drive I/O** and never require Flash Drive availability on Rippflow Cloud or customer-owned BYOC cells.
2. **Explicit local-to-cloud promotion (never silent)**: promoting a local artifact (`flash://v1/local/...`) to Cloud Flash Drive (`flash://v1/cloud/...`) requires explicit `--confirm-cloud-publish` confirmation (`FLASH_DRIVE_CLOUD_PROMOTION_CONFIRMATION_REQUIRED` otherwise).
3. **Compact workflow state**: phases exchange only `flash://v1/...` URI strings and SHA-256 digests in workflow JSON state — never binary blobs or signed CloudFront URLs.
4. **Explicit recoverable expiration**: if a referenced temporary artifact has passed its 12-day (`1,036,800s`) TTL, preflight fails closed with structured recoverable error `FLASH_DRIVE_ARTIFACT_EXPIRED` so the caller can republish and retry cleanly.

> **Local Simulation vs Deployed BYOC/Cloud:** `handlers.json` binds a local Python command handler (`python3 handlers/exchange_handler.py`) for local simulation. On deployed Rippflow Cloud or BYOC installations, the workflow engine routes only the JSON state containing `flash://v1/...` strings; external workers resolve the artifact bytes out-of-band via `rippflow drive get` or the Flash Drive SDK.

## Run Locally

```sh
python3 examples/flash-drive/05-local-to-cloud-workflow-exchange/run.py
```

## Equivalent CLI Commands

```sh
# 1. Stage artifact locally first (offline)
rippflow drive put ./dataset.json --local --profile dev-local --json

# 2. Explicitly promote to Cloud Flash Drive (never silent)
rippflow drive promote flash://v1/local/dev-local/fd_<id> \
  --scope personal --confirm-cloud-publish --json

# 3. Validate workflow manifest
rippflow validate --local examples/flash-drive/05-local-to-cloud-workflow-exchange/workflow.yaml \
  --handlers examples/flash-drive/05-local-to-cloud-workflow-exchange/handlers.json --json
```
