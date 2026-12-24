# Manual GitHub Actions

Base 4ebeb369f3a5881c826cc28f98702712745f6643. Only explicit workflow dispatch starts a run. Reusable calls remain part of the invoking workflow. PR events, pushes, merges and schedules do not start validation on this revision. Existing runs are independent. Older branches can still contain legacy triggers.

Select the trusted PR branch in Actions or invoke the following from the repository after setting PR to its number. Only maintainers authorized to dispatch workflows should run this.

    branch=$(gh pr view "$PR" --json headRefName --jq .headRefName)
    sha=$(gh pr view "$PR" --json headRefOid --jq .headRefOid)
    gh workflow run examples-validation.yml --ref "$branch"
    gh run list --workflow examples-validation.yml --commit "$sha" --event workflow_dispatch

Check the completed run and all required checks against the current revision before squash. Stop on mismatch or a missing run. Review inputs before running release or live operations. Never dispatch those for ordinary CI. The selected validation is the migration check, not a substitute for feature-specific checks.

Local evidence from this branch
- Parsed 4 workflows with PyYAML BaseLoader. All event maps contain only workflow_dispatch or workflow_call. Job identifiers, runner labels, permissions and reusable contracts match the base.
- actionlint 1.7.12 passed on 4 changed workflow files with shellcheck and pyflakes disabled and custom runner label diagnostics excluded. git diff --check passed.
- CLI audit reviewed bookcicle/rippflow-cli .github/workflows and pre-merge-ci.yml. The companion rf-manual-ci-24 branch updates invocation. No CLI command or installation contract changes.
- Documentation audit reviewed bookcicle/rippflow-docs docs/manual-ci.md and benchmarks/manual-ci.json on rf-manual-ci-24. The fleet inventory and operator procedure cover this repository.
- Docs UI audit reviewed bookcicle/ui src/rippflow/index.html. No public impact. These maintainer-only Actions controls do not change product features, pricing or customer instructions.

Software quality no longer reacts to issue labels, repository events or cron. Select the intended operation explicitly in software-quality.yml.
