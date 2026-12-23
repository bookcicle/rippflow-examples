# Rippflow automation examples

Run your first workflow locally with the [Rippflow CLI](https://rippflow.bookcicle.com) and Python 3. No account is needed for Hello.

```sh
git clone https://github.com/bookcicle/rippflow-examples.git
cd rippflow-examples
(cd examples/hello && rippflow dev workflow.json --handlers handlers.json)
```

Look for `Completed hello-docs` and two handler invocations.

## Start here

1. [Hello world](examples/hello/README.md) — Complete two handler calls.
2. [Analyze a résumé](examples/resume/README.md) — Join eight phases at finalize-resume-analysis.
3. [Recover from a worker failure](examples/failure/README.md) — Recover one item and observe a fatal crash separately.
4. [Verify a callback](examples/async-callback/README.md) — Run the callback tests locally.

## Featured automations

| Project | What you can do | Setup |
| --- | --- | --- |
| [Edit an OBS recording](examples/video-editor/README.md) | Produce a private MP4 and draft description | Linux · Python 3.13 · FFmpeg · local model |
| [Research with a budget](examples/async-research-agent/README.md) | Validate research budget and duration controls | CLI · simulated research |
| [Compare model reviews](examples/multi-model-review/README.md) | Collect independent reviews before a human gate | Python 3 · local fixtures |
| [Schedule repository upkeep](examples/nightwatch/README.md) | Check repository health overnight | Python · Git · live integrations need accounts |
| [Review pull requests](examples/pr-pipeline/README.md) | Route unresolved work to a reviewer | Python · GitHub identities · AI provider |
| [Coordinate releases](examples/release-train/README.md) | Coordinate version changes across repositories | Python · GitHub · optional cloud services |
| [Reconcile statements](examples/fintech-reconciliation/README.md) | Repeat extraction only for stmt-feb.pdf | Python 3 · simulated statements |

## Explore by capability

| Learn | Examples |
| --- | --- |
| AI | [Research with a budget](examples/async-research-agent/README.md) · [Control tool access](examples/governed-tools/README.md) · [Compare model reviews](examples/multi-model-review/README.md) · [Review pull requests](examples/pr-pipeline/README.md) · [Edit an OBS recording](examples/video-editor/README.md) |
| Async work | [Verify a callback](examples/async-callback/README.md) · [Research with a budget](examples/async-research-agent/README.md) · [Wait for external work](examples/local-async-tools/README.md) · [Compare model reviews](examples/multi-model-review/README.md) · [Review pull requests](examples/pr-pipeline/README.md) |
| Basics | [Verify a callback](examples/async-callback/README.md) · [Recover from a worker failure](examples/failure/README.md) · [Hello world](examples/hello/README.md) · [Analyze a résumé](examples/resume/README.md) |
| Cloud | [Test seven portable workflows](examples/local-parity-reference/README.md) · [Coordinate releases](examples/release-train/README.md) · [Transform an S3 object](examples/s3-pipeline/README.md) · [Scope AWS permissions](examples/scoped-iam/README.md) |
| Desktop | [Process sensor readings](examples/edge-native/README.md) · [Process video segments](examples/media/README.md) · [Schedule repository upkeep](examples/nightwatch/README.md) · [Check a desktop release](examples/studio-certification/README.md) · [Edit an OBS recording](examples/video-editor/README.md) · [Extend Studio](plugins/README.md) |
| Governance | [Verify a callback](examples/async-callback/README.md) · [Research with a budget](examples/async-research-agent/README.md) · [Control tool access](examples/governed-tools/README.md) · [Transform an S3 object](examples/s3-pipeline/README.md) · [Scope AWS permissions](examples/scoped-iam/README.md) · [Check a desktop release](examples/studio-certification/README.md) |
| Human review | [Control tool access](examples/governed-tools/README.md) · [Test seven portable workflows](examples/local-parity-reference/README.md) · [Compare model reviews](examples/multi-model-review/README.md) · [Review pull requests](examples/pr-pipeline/README.md) · [Coordinate releases](examples/release-train/README.md) · [Edit an OBS recording](examples/video-editor/README.md) |
| Languages | [Process sensor readings](examples/edge-native/README.md) · [Connect four languages](examples/polyglot/README.md) · [Extend Studio](plugins/README.md) |
| Parallel work | [Reconcile statements](examples/fintech-reconciliation/README.md) · [Wait for external work](examples/local-async-tools/README.md) · [Process video segments](examples/media/README.md) · [Compare model reviews](examples/multi-model-review/README.md) · [Coordinate releases](examples/release-train/README.md) · [Replay an order score](examples/replayable-order-scoring/README.md) · [Analyze a résumé](examples/resume/README.md) |
| Recovery | [Process sensor readings](examples/edge-native/README.md) · [Recover from a worker failure](examples/failure/README.md) · [Reconcile statements](examples/fintech-reconciliation/README.md) · [Test seven portable workflows](examples/local-parity-reference/README.md) · [Process video segments](examples/media/README.md) · [Schedule repository upkeep](examples/nightwatch/README.md) · [Connect four languages](examples/polyglot/README.md) · [Replay an order score](examples/replayable-order-scoring/README.md) |
| Scheduling | [Test seven portable workflows](examples/local-parity-reference/README.md) · [Schedule repository upkeep](examples/nightwatch/README.md) |
| WASM | [Test seven portable workflows](examples/local-parity-reference/README.md) · [Check a desktop release](examples/studio-certification/README.md) |

## Find an example

Run `python3 scripts/catalog.py --search recovery` to print matching guides and first commands. Replace `recovery` with a topic, language or tool.

In Studio, open this checkout and ask your local MCP agent to call `rippflow_mount_view` with `id` set to `examples`, `title` set to `Automation examples` and `spec` set to `studio.json`.

Setup times are estimates. Check each guide before using live services or enabling scheduled jobs.

## Add an example

Create a directory under `examples/` with a README and an [example.json](examples/hello/example.json). Run `python3 scripts/catalog.py` to rebuild this index, the guide introductions, [catalog.json](catalog.json) and the Studio view. Keep custom instructions outside the generated blocks.

Shared code includes the [native Rust handlers](examples/native-handlers/Cargo.toml) and the [polyglot handlers](examples/polyglot/README.md).
