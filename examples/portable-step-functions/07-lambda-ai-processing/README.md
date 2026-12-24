# Compatible Lambda-Based AI Processing (Public Launch Demo) — Portable AWS Step Functions Example

Portable prompt redaction, Lambda-hosted model inference, and safety post-check deployable identically to AWS Step Functions or Rippflow Cloud.

## 1. Run & Debug Locally (No AWS Account Required)

```bash
# Level 1: Native Rippflow local execution
rippflow run workflow.yaml --handlers handlers.json --input input.json

# Level 2: Target-aware AWS Step Functions Standard compatibility execution
RIPPFLOW_ENABLE_DEPLOYMENT_PROVIDERS=1 rippflow run workflow.yaml \
  --target step-functions \
  --local \
  --bindings bindings/step-functions.yaml \
  --handlers handlers.json \
  --input input.json
```

## 2. Validate Compatibility & Export Artifacts

```bash
RIPPFLOW_ENABLE_DEPLOYMENT_PROVIDERS=1 rippflow validate workflow.yaml \
  --target step-functions \
  --bindings bindings/step-functions.yaml

# Raw Amazon States Language export (Free)
RIPPFLOW_ENABLE_DEPLOYMENT_PROVIDERS=1 rippflow export workflow.yaml \
  --target step-functions \
  --format asl \
  --output ./expected

# Complete customer-owned CloudFormation + OIDC CI/CD project (Pro)
RIPPFLOW_ENABLE_DEPLOYMENT_PROVIDERS=1 rippflow export workflow.yaml \
  --target step-functions \
  --bindings bindings/step-functions.yaml \
  --iac cloudformation \
  --ci github \
  --output ./deployment
```

## 3. Deploy to AWS Step Functions (Direct or Vendor-Native CloudFormation)

Replace placeholder account `111122223333` in `bindings/step-functions.yaml` (or `deployment/parameters/dev.json`) with your customer Lambda function ARNs, then deploy:

```bash
# Option A: Provider-mediated preview & deploy
RIPPFLOW_ENABLE_DEPLOYMENT_PROVIDERS=1 rippflow deploy workflow.yaml \
  --target step-functions \
  --bindings bindings/step-functions.yaml \
  --profile customer-dev \
  --region us-east-1 \
  --dry-run

# Option B: Standalone vendor-native AWS CloudFormation (no Rippflow account or subscription required)
aws cloudformation deploy \
  --stack-name lambda-ai-processing-dev \
  --template-file ./deployment/template.yaml \
  --capabilities CAPABILITY_IAM CAPABILITY_NAMED_IAM \
  --parameter-overrides Environment=dev
```

## 4. Cleanup Instructions

```bash
aws cloudformation delete-stack --stack-name lambda-ai-processing-dev --region us-east-1
aws cloudformation wait stack-delete-complete --stack-name lambda-ai-processing-dev --region us-east-1
```
