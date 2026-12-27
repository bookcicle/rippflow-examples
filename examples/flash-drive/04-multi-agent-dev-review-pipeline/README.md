# Scenario 04 — Multi-Agent Development and Review Pipeline

Demonstrates a three-agent engineering pipeline (`builder-agent` → `reviewer-agent` → `release-agent`) coordinated by a Rippflow workflow where each phase passes **only compact `flash://v1/...` URIs** in workflow JSON state instead of embedding patches, logs, or archives into agent chat context:

1. **`build_patch` (`builder-agent`)** — packages the candidate patch and test output into Flash Drive (`flash://v1/local/dev-pipeline/fd_...`) and explicitly shares read access with `reviewer-agent`.
2. **`review_patch` (`reviewer-agent`)** — fetches and SHA-256 verifies the package, runs deterministic lint/security checks, publishes a review verdict artifact, and shares it with `release-agent`.
3. **`package_release_summary` (`release-agent`)** — verifies both upstream artifact URIs and produces the final audit summary with compact URI provenance.

> **Local Manifest Note:** `handlers.json` binds a local Python command handler (`python3 handlers/pipeline_handler.py`) for offline workflow simulation. In deployed Rippflow Cloud or BYOC environments, workflow state carries the exact same compact `flash://v1/...` URIs while authorized workers resolve bytes out-of-band.

## Run Locally

```sh
python3 examples/flash-drive/04-multi-agent-dev-review-pipeline/run.py
```

## Validate Workflow Manifest

```sh
rippflow validate --local examples/flash-drive/04-multi-agent-dev-review-pipeline/workflow.yaml \
  --handlers examples/flash-drive/04-multi-agent-dev-review-pipeline/handlers.json --json
```
