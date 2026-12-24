# Public Launch Walkthrough: Author Locally -> Deploy to AWS Step Functions -> Portable to Rippflow Cloud

This walkthrough uses [`workflow.yaml`](./workflow.yaml) as the single canonical workflow definition across local development, AWS Step Functions Standard, and Rippflow Cloud.

## Step 1 — Author & Run Locally in Rippflow Stdio

```bash
rippflow validate workflow.yaml
rippflow run workflow.yaml --handlers handlers.json --input input.json --friendly
```

## Step 2 — Debug & Test Step Functions Semantics Locally (Offline)

```bash
export RIPPFLOW_ENABLE_DEPLOYMENT_PROVIDERS=1

rippflow validate workflow.yaml \
  --target step-functions \
  --bindings bindings/step-functions.yaml

rippflow run workflow.yaml \
  --target step-functions \
  --local \
  --bindings bindings/step-functions.yaml \
  --handlers handlers.json \
  --input input.json
```

## Step 3 — Generate Customer-Owned CloudFormation & Federated CI/CD

```bash
# Export with GitHub Actions OIDC pipeline
rippflow export workflow.yaml \
  --target step-functions \
  --bindings bindings/step-functions.yaml \
  --iac cloudformation \
  --ci github \
  --output ./deployment

# Verify zero artifact drift
rippflow export workflow.yaml \
  --target step-functions \
  --bindings bindings/step-functions.yaml \
  --iac cloudformation \
  --ci github \
  --output ./deployment \
  --check
```

## Step 4 — Preview AWS Deployment & Compare Workload Costs

```bash
rippflow deploy workflow.yaml \
  --target step-functions \
  --bindings bindings/step-functions.yaml \
  --profile customer-dev \
  --region us-east-1 \
  --dry-run

rippflow providers estimate-cost workflow.yaml \
  --target step-functions \
  --bindings bindings/step-functions.yaml \
  --monthly-starts 1000000 \
  --region us-east-1
```

## Step 5 — Select Rippflow Cloud as an Alternative Target (Zero Workflow Rewrite)

When your team needs global GCRA workflow pacing, token-aware LLM quotas, or multi-region recovery, target `rippflow-cloud` directly using the same `workflow.yaml`:

```bash
rippflow providers compare workflow.yaml \
  --target step-functions \
  --bindings bindings/step-functions.yaml

rippflow deploy workflow.yaml \
  --target rippflow-cloud \
  --dry-run
```
