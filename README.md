# Rippflow automation examples

[Start here](#start-here) · [Choose a learning path](#choose-a-learning-path) · [Business workflows](#business-workflows) · [Browse by capability](#explore-by-capability) · [All guides by difficulty](examples/README.md#all-guides)

Run your first workflow locally with the [Rippflow CLI](https://rippflow.bookcicle.com) and Python 3. No account is needed for Hello.

```sh
git clone https://github.com/bookcicle/rippflow-examples.git
cd rippflow-examples
(cd examples/hello && rippflow dev workflow.json --handlers handlers.json)
```

Look for `Completed hello-docs` and two handler invocations.

## Start here

1. [Hello world](examples/hello/README.md) — Complete two handler calls.
2. [Analyze a résumé](examples/resume/README.md) — Combine parallel résumé checks into one result.
3. [Recover from a worker failure](examples/failure/README.md) — Recover one item and observe a fatal crash separately.
4. [Verify a callback](examples/async-callback/README.md) — Run the callback tests locally.

## Featured automations

| Project | What you can do | Setup |
| --- | --- | --- |
| [Edit an OBS recording](examples/video-editor/README.md) | Produce a private MP4 and draft description | Linux · Python 3.13 · FFmpeg · local model |
| [Research with a budget](examples/async-research-agent/README.md) | Validate research budget and duration controls | CLI · simulated research |
| [Compare model reviews](examples/multi-model-review/README.md) | Collect independent reviews before a human gate | Python 3 · local fixtures |
| [Schedule repository upkeep](examples/nightwatch/README.md) | Check repository health overnight | Python · Git · live integrations need accounts |
| [Prove and repair a functional bug](examples/software-quality/README.md) | Leave one independently reviewed fix for a human to merge | Python 3.11+ · Git · Docker · Rippflow CLI |
| [Review pull requests](examples/pr-pipeline/README.md) | Route unresolved work to a reviewer | Python · GitHub identities · AI provider |
| [Coordinate releases](examples/release-train/README.md) | Coordinate version changes across repositories | Python · GitHub · optional cloud services |
| [Reconcile statements](examples/fintech-reconciliation/README.md) | Repeat extraction only for stmt-feb.pdf | Python 3 · simulated statements |

## Choose a learning path

Pick a goal and follow the links from left to right.

**Edit recordings** — Try simulated clips before processing an OBS recording.

[Process video segments](examples/media/README.md) → [Edit an OBS recording](examples/video-editor/README.md)

**Build an AI review process** — Wait for workers, compare their results and require approval.

[Wait for external work](examples/local-async-tools/README.md) → [Compare model reviews](examples/multi-model-review/README.md) → [Research with a budget](examples/async-research-agent/README.md)

**Maintain a codebase** — Schedule maintenance, review changes and coordinate releases.

[Schedule repository upkeep](examples/nightwatch/README.md) → [Prove and repair a functional bug](examples/software-quality/README.md) → [Review pull requests](examples/pr-pipeline/README.md) → [Coordinate releases](examples/release-train/README.md)

**Process data safely** — Retry a single statement before connecting a storage service.

[Reconcile statements](examples/fintech-reconciliation/README.md) → [Scope AWS permissions](examples/scoped-iam/README.md) → [Transform an S3 object](examples/s3-pipeline/README.md)

**Run your own code** — Compare native language handlers with portable WASM.

[Connect four languages](examples/polyglot/README.md) → [Process sensor readings](examples/edge-native/README.md) → [Check a desktop release](examples/studio-certification/README.md)

## Business workflows

Use local fixtures without cloud credentials. Each guide includes a prompt you can adapt and commands to try.

| Task | What to look for |
| --- | --- |
| [Process invoices](examples/local-parity-reference/01-invoice-processing/README.md) | Catch duplicates and require approval for large payments. |
| [Assess insurance claims](examples/local-parity-reference/02-insurance-claims/README.md) | Combine damage and fraud checks before deciding a claim. |
| [Review contracts](examples/local-parity-reference/03-legal-document-review/README.md) | Redact sensitive data and route clauses to a reviewer. |
| [Enrich data with AI](examples/local-parity-reference/04-ai-enrichment-pipeline/README.md) | Respect rate limits and switch providers after throttling. |
| [Onboard customers](examples/local-parity-reference/05-customer-onboarding/README.md) | Undo workspace setup if identity verification fails. |
| [Schedule reports](examples/local-parity-reference/06-recurring-operational-reporting/README.md) | Collect regional results and recover a missed schedule. |
| [Simulate a million submissions](examples/local-parity-reference/07-production-scale-simulation/README.md) | Compare quotas and worker capacity with simulated traffic. |

## Explore by capability

| Learn | Examples |
| --- | --- |
| AI | [Research with a budget](examples/async-research-agent/README.md) · [Exchange artifacts with Flash Drive](examples/flash-drive/README.md) · [Control tool access](examples/governed-tools/README.md) · [Compare model reviews](examples/multi-model-review/README.md) · [Unified deployment providers & MCP](examples/portable-deployment-providers/README.md) · [Review pull requests](examples/pr-pipeline/README.md) · [Prove and repair a functional bug](examples/software-quality/README.md) · [Edit an OBS recording](examples/video-editor/README.md) |
| Async work | [Verify a callback](examples/async-callback/README.md) · [Research with a budget](examples/async-research-agent/README.md) · [Exchange artifacts with Flash Drive](examples/flash-drive/README.md) · [Wait for external work](examples/local-async-tools/README.md) · [Compare model reviews](examples/multi-model-review/README.md) · [Review pull requests](examples/pr-pipeline/README.md) |
| Basics | [Verify a callback](examples/async-callback/README.md) · [Recover from a worker failure](examples/failure/README.md) · [Hello world](examples/hello/README.md) · [Analyze a résumé](examples/resume/README.md) |
| Cloud | [Exchange artifacts with Flash Drive](examples/flash-drive/README.md) · [Test seven portable workflows](examples/local-parity-reference/README.md) · [Unified deployment providers & MCP](examples/portable-deployment-providers/README.md) · [Portable and native Step Functions](examples/portable-step-functions/README.md) · [Coordinate releases](examples/release-train/README.md) · [Transform an S3 object](examples/s3-pipeline/README.md) · [Scope AWS permissions](examples/scoped-iam/README.md) · [Prove and repair a functional bug](examples/software-quality/README.md) |
| Desktop | [Process sensor readings](examples/edge-native/README.md) · [Exchange artifacts with Flash Drive](examples/flash-drive/README.md) · [Process video segments](examples/media/README.md) · [Schedule repository upkeep](examples/nightwatch/README.md) · [Check a desktop release](examples/studio-certification/README.md) · [Edit an OBS recording](examples/video-editor/README.md) · [Extend Studio](plugins/README.md) |
| Governance | [Verify a callback](examples/async-callback/README.md) · [Research with a budget](examples/async-research-agent/README.md) · [Exchange artifacts with Flash Drive](examples/flash-drive/README.md) · [Control tool access](examples/governed-tools/README.md) · [Unified deployment providers & MCP](examples/portable-deployment-providers/README.md) · [Portable and native Step Functions](examples/portable-step-functions/README.md) · [Transform an S3 object](examples/s3-pipeline/README.md) · [Scope AWS permissions](examples/scoped-iam/README.md) · [Check a desktop release](examples/studio-certification/README.md) |
| Human review | [Control tool access](examples/governed-tools/README.md) · [Test seven portable workflows](examples/local-parity-reference/README.md) · [Compare model reviews](examples/multi-model-review/README.md) · [Review pull requests](examples/pr-pipeline/README.md) · [Coordinate releases](examples/release-train/README.md) · [Prove and repair a functional bug](examples/software-quality/README.md) · [Edit an OBS recording](examples/video-editor/README.md) |
| Languages | [Process sensor readings](examples/edge-native/README.md) · [Connect four languages](examples/polyglot/README.md) · [Extend Studio](plugins/README.md) |
| Parallel work | [Reconcile statements](examples/fintech-reconciliation/README.md) · [Wait for external work](examples/local-async-tools/README.md) · [Process video segments](examples/media/README.md) · [Compare model reviews](examples/multi-model-review/README.md) · [Coordinate releases](examples/release-train/README.md) · [Replay an order score](examples/replayable-order-scoring/README.md) · [Analyze a résumé](examples/resume/README.md) |
| Recovery | [Process sensor readings](examples/edge-native/README.md) · [Recover from a worker failure](examples/failure/README.md) · [Reconcile statements](examples/fintech-reconciliation/README.md) · [Test seven portable workflows](examples/local-parity-reference/README.md) · [Process video segments](examples/media/README.md) · [Schedule repository upkeep](examples/nightwatch/README.md) · [Connect four languages](examples/polyglot/README.md) · [Replay an order score](examples/replayable-order-scoring/README.md) · [Prove and repair a functional bug](examples/software-quality/README.md) |
| Scheduling | [Test seven portable workflows](examples/local-parity-reference/README.md) · [Schedule repository upkeep](examples/nightwatch/README.md) |
| WASM | [Test seven portable workflows](examples/local-parity-reference/README.md) · [Check a desktop release](examples/studio-certification/README.md) |

## Find an example

Run `python3 scripts/catalog.py --search recovery` to print matching guides and first commands. Replace `recovery` with a topic, language or tool.

In Studio, open this checkout and ask your local MCP agent to call `rippflow_mount_view` with `id` set to `examples`, `title` set to `Automation examples` and `spec` set to `studio.json`.

Setup times are estimates. Check each guide before using live services or enabling scheduled jobs.

## Add an example

Create a directory under `examples/` with a README and an [example.json](examples/hello/example.json). Run `python3 scripts/catalog.py` to rebuild this index, the guide introductions, [catalog.json](catalog.json) and the Studio view. Keep custom instructions outside the generated blocks.

Shared code includes the [native Rust handlers](examples/native-handlers/Cargo.toml) and the [polyglot handlers](examples/polyglot/README.md).
