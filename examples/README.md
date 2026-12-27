# Find an automation

[Run Hello](hello/README.md) · [Browse by capability](../README.md#explore-by-capability) · [Studio plugins](../plugins/README.md)

## Choose a learning path

Pick a goal and follow the links from left to right.

**Edit recordings** — Try simulated clips before processing an OBS recording.

[Process video segments](../examples/media/README.md) → [Edit an OBS recording](../examples/video-editor/README.md)

**Build an AI review process** — Wait for workers, compare their results and require approval.

[Wait for external work](../examples/local-async-tools/README.md) → [Compare model reviews](../examples/multi-model-review/README.md) → [Research with a budget](../examples/async-research-agent/README.md)

**Maintain a codebase** — Schedule maintenance, review changes and coordinate releases.

[Schedule repository upkeep](../examples/nightwatch/README.md) → [Prove and repair a functional bug](../examples/software-quality/README.md) → [Review pull requests](../examples/pr-pipeline/README.md) → [Coordinate releases](../examples/release-train/README.md)

**Process data safely** — Retry a single statement before connecting a storage service.

[Reconcile statements](../examples/fintech-reconciliation/README.md) → [Scope AWS permissions](../examples/scoped-iam/README.md) → [Transform an S3 object](../examples/s3-pipeline/README.md)

**Run your own code** — Compare native language handlers with portable WASM.

[Connect four languages](../examples/polyglot/README.md) → [Process sensor readings](../examples/edge-native/README.md) → [Check a desktop release](../examples/studio-certification/README.md)

## Business workflows

Use local fixtures without cloud credentials. Each guide includes a prompt you can adapt and commands to try.

| Task | What to look for |
| --- | --- |
| [Process invoices](../examples/local-parity-reference/01-invoice-processing/README.md) | Catch duplicates and require approval for large payments. |
| [Assess insurance claims](../examples/local-parity-reference/02-insurance-claims/README.md) | Combine damage and fraud checks before deciding a claim. |
| [Review contracts](../examples/local-parity-reference/03-legal-document-review/README.md) | Redact sensitive data and route clauses to a reviewer. |
| [Enrich data with AI](../examples/local-parity-reference/04-ai-enrichment-pipeline/README.md) | Respect rate limits and switch providers after throttling. |
| [Onboard customers](../examples/local-parity-reference/05-customer-onboarding/README.md) | Undo workspace setup if identity verification fails. |
| [Schedule reports](../examples/local-parity-reference/06-recurring-operational-reporting/README.md) | Collect regional results and recover a missed schedule. |
| [Simulate a million submissions](../examples/local-parity-reference/07-production-scale-simulation/README.md) | Compare quotas and worker capacity with simulated traffic. |

## All guides

Times are setup estimates. Start with local validation before connecting live services.

### Starter

| Guide | Flow | Setup |
| --- | --- | --- |
| [Hello world](../examples/hello/README.md) | Start → finish | Python 3 · 5 min |
| [Analyze a résumé](../examples/resume/README.md) | Start → parallel analysis → finalize | Python 3 · 5 min |
| [Recover from a worker failure](../examples/failure/README.md) | Dispatch → retry or stop | Python 3 · 5 min |
| [Verify a callback](../examples/async-callback/README.md) | Build request → sign → verify | Python 3 · 5 min |

### Intermediate

| Guide | Flow | Setup |
| --- | --- | --- |
| [Research with a budget](../examples/async-research-agent/README.md) | Plan → research → publish | CLI · simulated research · 10–20 min |
| [Process sensor readings](../examples/edge-native/README.md) | Build → validate → run | Rust · Cargo · 10–20 min |
| [Reconcile statements](../examples/fintech-reconciliation/README.md) | Read → reconcile → retry one statement | Python 3 · simulated statements · 10–20 min |
| [Exchange artifacts with Flash Drive](../examples/flash-drive/README.md) | Publish artifact → share compact flash:// URI → verify SHA-256 on retrieve | Python 3, optional Rippflow CLI · 10 min |
| [Control tool access](../examples/governed-tools/README.md) | Read → approve writes → limit research | Dev or test CLI · preview tools · 10–20 min |
| [Wait for external work](../examples/local-async-tools/README.md) | Build → two reviews → finish | Python 3 · 10–20 min |
| [Process video segments](../examples/media/README.md) | Split → check loudness → assemble | Python 3 · simulated media · 10–20 min |
| [Compare model reviews](../examples/multi-model-review/README.md) | Launch → compare reviews → approval | Python 3 · local fixtures · 10–20 min |
| [Extend Studio](../plugins/README.md) | Choose plugin → install → open | Python 3 · runtime varies by plugin · 10–20 min |
| [Connect four languages](../examples/polyglot/README.md) | Rust → Python → Node.js → Java | Cargo · Python 3 · Node.js · JDK 21+ · 10–20 min |
| [Transform an S3 object](../examples/s3-pipeline/README.md) | Pull → transform → push | Python · AWS for live calls · 10–20 min |
| [Scope AWS permissions](../examples/scoped-iam/README.md) | Assume role → read orders | CLI · AWS for live calls · 10–20 min |

### Advanced

| Guide | Flow | Setup |
| --- | --- | --- |
| [Test seven portable workflows](../examples/local-parity-reference/README.md) | Load fixture → execute → verify | WASI 0.2 runtime · 30+ min |
| [Schedule repository upkeep](../examples/nightwatch/README.md) | Schedule → audit → check changes | Python · Git · live integrations need accounts · 30+ min |
| [Unified deployment providers & MCP](../examples/portable-deployment-providers/README.md) | Author once → run cross-engine parity → export Step Functions or Temporal | Python 3, optional Node 20+ & Temporal CLI · 10 min |
| [Portable and native Step Functions](../examples/portable-step-functions/README.md) | Author or import ASL → validate → export CloudFormation | Python 3 · 10 min |
| [Review pull requests](../examples/pr-pipeline/README.md) | Isolate → implement → test → review | Python · GitHub identities · AI provider · 30+ min |
| [Coordinate releases](../examples/release-train/README.md) | Plan → update repositories → release | Python · GitHub · optional cloud services · 30+ min |
| [Replay an order score](../examples/replayable-order-scoring/README.md) | Score branches → deterministic join | 1.11.0+ · replayable-execution-v1 · 30+ min |
| [Prove and repair a functional bug](../examples/software-quality/README.md) | Assess → reproduce → patch → verify → draft → review | Python 3.11+ · Git · Docker · Rippflow CLI · 15–30 min |
| [Check a desktop release](../examples/studio-certification/README.md) | Collect evidence → check → decide | WASI 0.2 runtime · 30+ min |
| [Edit an OBS recording](../examples/video-editor/README.md) | Record → transcribe → review → export | Linux · Python 3.13 · FFmpeg · local model · 30+ min |
