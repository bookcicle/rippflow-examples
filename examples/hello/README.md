# Hello Workflow (`examples/hello`)

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Starter** · 5 min · Local walkthrough

**Goal** — Complete two handler calls.

**Flow** — Start → finish

**Requirements** — Python 3

**Run locally** from the repository root

```sh
(cd examples/hello && rippflow dev workflow.json --handlers handlers.json)
```

**Try changing it** — Change the payload in handler.py.

**Next** — [Analyze a résumé](../../examples/resume/README.md)
<!-- catalog:end -->

## What happened?

The [workflow](workflow.json) runs two phases. Both use the same [Python handler](handler.py) through the [handler manifest](handlers.json). The second phase waits for the first to complete.

```mermaid
flowchart LR
    A[Start] --> B[Finish]
```

Look for `Completed hello-docs` and two handler invocations. The run ID changes each time.

To check the equivalent YAML definition without starting a run, use this command from the repository root.

```sh
rippflow validate examples/hello/workflow.yaml --handlers examples/hello/handlers.json
```
