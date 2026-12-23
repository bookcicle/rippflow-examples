# Résumé Analysis DAG

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Starter** · 5 min · Local walkthrough

**Goal** — Combine parallel résumé checks into one result.

**Flow** — Start → parallel analysis → finalize

**Requirements** — Python 3

**Run locally** from the repository root

```sh
rippflow dev examples/resume/resume.workflow.json --handlers examples/resume/resume.handlers.json
```

**Try changing it** — Add a branch before the join.

**Next** — [Recover from a worker failure](../../examples/failure/README.md)
<!-- catalog:end -->

Exercises a multi-branch diamond DAG where `resume-scope-runner` fans out into parallel branches that converge at `finalize-resume-analysis`.

## Run Locally from Repository Root

```sh
rippflow dev examples/resume/resume.workflow.json \
  --handlers examples/resume/resume.handlers.json \
  --report resume-report.json
```

Expected: all eight phases complete and converge cleanly at `finalize-resume-analysis` (exit code `0`).
