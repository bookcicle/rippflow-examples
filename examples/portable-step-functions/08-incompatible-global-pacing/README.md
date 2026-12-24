# Deliberately Incompatible Example: Global GCRA & Token-Aware Pacing

This example demonstrates fail-closed target compatibility classification (`UNSUPPORTED`, exit code `22`).

`workflow.yaml` declares native Rippflow `controls.pacing` (`120` requests/min GCRA burst `20`) and a `250,000` token budget. AWS Step Functions Standard has no native distributed GCRA rate limiter or token-aware admission queue, so Rippflow **refuses to silently degrade or discard pacing**:

1. **Native Rippflow validation & local execution succeed:**
   ```bash
   rippflow validate workflow.yaml
   rippflow run workflow.yaml --handlers handlers.json --input input.json
   ```
2. **Step Functions target validation blocks compilation & deployment with source-level diagnostics (`exit 22`):**
   ```bash
   RIPPFLOW_ENABLE_DEPLOYMENT_PROVIDERS=1 rippflow validate workflow.yaml --target step-functions --json
   ```
   See [`expected-incompatibility.json`](./expected-incompatibility.json) for the exact source diagnostic and remediation (`--target rippflow-cloud`).
