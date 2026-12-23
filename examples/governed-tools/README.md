# Governed tools

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Intermediate** · 10–20 min · Local walkthrough

**Goal** — Validate an MCP read and inspect approval rules.

**Flow** — Read → approve writes → limit research

**Requirements** — Dev or test CLI · preview tools

**Validate the configuration** from the repository root

```sh
RIPPFLOW_ENABLE_PREVIEW_TOOLS=1 rippflow tools validate examples/governed-tools/example-1-mcp-read/tool.yaml
```

**Try changing it** — Compare the read policy with the CRM write policy.

**Next** — [Research with a budget](../../examples/async-research-agent/README.md)
<!-- catalog:end -->

- [example-1-mcp-read](example-1-mcp-read/README.md)
- [example-2-approval-crm-action](example-2-approval-crm-action/README.md)
- [example-3-long-running-research](example-3-long-running-research/README.md)
