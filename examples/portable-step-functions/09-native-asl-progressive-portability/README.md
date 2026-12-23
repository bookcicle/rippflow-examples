# Native ASL Source Artifact & Progressive Portability (`*.asl.json`)

Demonstrates validating, analyzing progressive portability, and exporting a complete customer-owned AWS CloudFormation + GitHub Actions OIDC project directly from an existing **Amazon States Language** file ([`customer-order-flow.asl.json`](./customer-order-flow.asl.json)) **without converting to `workflow.yaml`**.

- **100% Native Construct Preservation:** Direct `arn:aws:states:::dynamodb:putItem`, `arn:aws:states:::sqs:sendMessage.waitForTaskToken`, and `States.Format` intrinsics are preserved unchanged in [`deployment/workflow.asl.json`](./deployment/workflow.asl.json) and [`deployment/template.yaml`](./deployment/template.yaml).
- **Separate Readiness Verdicts ([`progressive-portability.json`](./progressive-portability.json)):**
  - `nativeDeployment`: `READY`
  - `localExecution`: `UNSUPPORTED_LOCALLY_LIVE_PROVIDER_REQUIRED`
  - `crossProviderPortability`: `PROVIDER_SPECIFIC`
