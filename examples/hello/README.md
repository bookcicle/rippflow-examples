# Hello Workflow (`examples/hello`)

<!-- catalog:start -->
[All examples](../../README.md) · **Starter** · About 5 min · Local walkthrough

**Goal** — Complete two handler calls.

**Flow** — Start → finish

**Requirements** — Python 3

First command from the repository root with prerequisites installed

```sh
(cd examples/hello && rippflow dev workflow.json --handlers handlers.json)
```

**Try changing it** — Change the payload in handler.py.

**Next** — [Analyze a résumé](../../examples/resume/README.md)
<!-- catalog:end -->

Minimal two-phase Python workflow matching the UI quickstart example.

## Run Locally from Repository Root

```sh
rippflow validate examples/hello/workflow.yaml --handlers examples/hello/handlers.json
(cd examples/hello && rippflow dev workflow.json --handlers handlers.json)
```
