# Portable & Native AWS Step Functions Standard Examples

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Advanced** · 10 min · Local preview and customer AWS

**Goal** — Verify 9 portable and native Step Functions Standard projects offline.

**Flow** — Author or import ASL → validate → export CloudFormation

**Requirements** — Python 3

**Run the tests** from the repository root

```sh
python3 -m unittest discover -s examples/portable-step-functions -p 'test_*.py' -v
```

**Try changing it** — Inspect 09-native-asl-progressive-portability or edit bindings/step-functions.yaml.

**Next** — [Scope AWS permissions](../../examples/scoped-iam/README.md)
<!-- catalog:end -->

Representative Rippflow workflows demonstrating both **portable `workflow.yaml` authoring** and **first-class native Amazon States Language (`*.asl.json`) source artifacts**, offline target-aware testing, progressive portability analysis, customer-owned CloudFormation + OIDC CI/CD generation, and fail-closed incompatibility diagnostics.

| Example | Source Mode & Capabilities Demonstrated | Step Functions Target Verdict |
| --- | --- | --- |
| [`01-customer-onboarding`](./01-customer-onboarding/) | Portable `workflow.yaml` — Sequential Lambda Tasks, Retry policies, timeouts | `COMPATIBLE` |
| [`02-document-processing`](./02-document-processing/) | Portable `workflow.yaml` — Multi-stage OCR & entity indexing pipeline | `COMPATIBLE` |
| [`03-image-classification-routing`](./03-image-classification-routing/) | Portable `workflow.yaml` — Conditional `Choice` outcome branching | `COMPATIBLE` |
| [`04-parallel-data-processing`](./04-parallel-data-processing/) | Portable `workflow.yaml` — Deterministic `Parallel` branch fan-out and join | `COMPATIBLE` |
| [`05-retry-failure-compensation`](./05-retry-failure-compensation/) | Portable `workflow.yaml` — Exponential backoff `Retry` and `Catch` compensation | `COMPATIBLE` |
| [`06-conditional-approval-routing`](./06-conditional-approval-routing/) | Portable `workflow.yaml` — Multi-tier `Choice`, timer `Wait`, and `Fail` termination | `COMPATIBLE` |
| [`07-lambda-ai-processing`](./07-lambda-ai-processing/) | Portable `workflow.yaml` — Lambda AI pipeline + [`LAUNCH-DEMO.md`](./07-lambda-ai-processing/LAUNCH-DEMO.md) walkthrough | `COMPATIBLE` |
| [`08-incompatible-global-pacing`](./08-incompatible-global-pacing/) | Portable `workflow.yaml` — Native global pacing + token budget (fail-closed `exit 22`) | `UNSUPPORTED` (blocks deployment) |
| [`09-native-asl-progressive-portability`](./09-native-asl-progressive-portability/) | Native `*.asl.json` — Preserves `dynamodb:putItem` & `.waitForTaskToken` unchanged without `workflow.yaml` | `NATIVE_READY` (`PROVIDER_SPECIFIC` portability) |
