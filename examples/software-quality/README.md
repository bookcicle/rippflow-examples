# Software quality — one verified fix per run

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Advanced** · 15–30 min · Offline fixture after setup · live models may incur charges

**Goal** — Leave one independently reviewed fix for a human to merge.

**Flow** — Assess → reproduce → patch → verify → draft → review

**Requirements** — Python 3.11+ · Git · Docker · Rippflow CLI

**Run the tests** from the repository root

```sh
(cd examples/software-quality && python3 -m unittest -v)
```

**Try changing it** — Change the scripted reviewer to reject every patch and inspect escalation.

**Next** — [Review pull requests](../../examples/pr-pipeline/README.md)
<!-- catalog:end -->

Start with one approved GitHub repository. Give the worker a functional issue or let the author model choose a small area to inspect. A second model reviews the patch. A human decides whether to merge it.

## Try the refund bug

Use Linux or macOS with Git, Python 3.11+, Docker and the Rippflow CLI on PATH. From this directory run

```sh
python3 -m venv .venv
. .venv/bin/activate
python -m pip install -r requirements.txt
docker pull python:3.13-slim
rippflow validate workflow.yaml --handlers handlers.json
python -m unittest -v
# Cloud integration also requires Node 24
(cd cloud && npm ci && npm run build)
MODE=cloud python -m unittest -v
```

The tests create a disposable Git remote and an isolated worktree. A shop adds the refund instead of subtracting it. A zero-value refund passes the original suite. The new test expects the balance after a full refund to be zero. Git, Docker and Rippflow run for real. A scripted HTTP server stands in for both models, and a fake gh client records requests. No provider account, real notification or remote write is needed.

```mermaid
flowchart TD
  A[Fetch default branch and run baseline] --> B[Add one test]
  B --> C{Same assertion fails three times?}
  C -->|No| D[Stop without a PR]
  C -->|Yes| K1[Discovery files the issue or reuses an open report]
  K1 -->|Repair requested for a new finding or supplied issue| E[Apply bounded patch]
  E --> F[Verify green, reverse, restore, run suite]
  F -->|Pass| G[Open or update draft]
  G --> H{Independent review}
  H -->|Approved| I[Mark ready and mention owners]
  F -->|Failure| J{Rework left?}
  H -->|Rejected| J
  J -->|Yes| E
  J -->|No| K[Escalate and stop]
```

## Run one repository locally

1. Copy [job.example.json](job.example.json) to `job.local.json`. Set the issue, production files and a **new** test path. Omit `sources` to let the model choose up to three paths from a small repository. Omit `issue` to ask for a functional defect. An optional `--audit-summary report.txt` or profile field `auditSummary` can contain an existing, sanitized report for context. No vulnerability scans are run.
2. Choose a trusted image with the repository's dependencies preinstalled. Set `suite` and `focused` to argument arrays. The latter must include the exact new test path. Both run in /src without network, Git metadata or host tokens, as an unprivileged user with a read-only checkout. Only /tmp is writable. Use a disposable worker for untrusted projects. Each test command has 40 seconds. Tests that need writable build caches must redirect them to /tmp.
3. Set `author` and `reviewer` to distinct model IDs. Configure `AUTHOR_URL` and `REVIEW_URL` as full HTTPS Chat Completions endpoints supporting JSON responses, or local HTTP endpoints on 127.0.0.1. Supply `AUTHOR_KEY` and `REVIEW_KEY` through your environment when needed. Use approved providers. File paths, selected source, test output excerpts, audit summary and patch data can leave the machine. Model findings and review summaries can appear publicly.
4. Configure Git credentials and commit identity. For publication, authenticate gh with push, pull request and comment access to the target. Set `QUALITY_REPOS` to a comma-separated allowlist of owner/repository names. Use only repositories authorized for these models and this worker.

```sh
export QUALITY_REPOS=your-org/shop
python run.py job.local.json --url https://github.com/your-org/shop --output candidate.patch
# After validating this setup, a new run may publish
python run.py job.local.json --url https://github.com/your-org/shop --publish
```

The first command writes an approved patch only if the destination does not exist. The second runs again from the latest default branch. Each invocation accepts one HTTPS github.com URL. Repeat with another URL and its matching test profile for the next run. Do not commit generated patches, credentials or private reports.

## Choose a trigger

Give gh issue read access for intake and issue write access for publication. Create the label `rippflow:repair` in the target repository before using the queue. Put a GitHub login without the @ sign in `humanReviewer` in the job JSON or supply `--reviewer LOGIN`. Use a reviewer other than the publishing account.

| Command from this directory | Behavior |
| --- | --- |
| `python run.py job.local.json --issue 42` | Read open issue 42, reproduce and verify locally without publishing |
| `python run.py job.local.json --issue 42 --publish` | Repair that issue directly, even without the label |
| `python run.py job.local.json --poll --publish` | Take the oldest open labeled issue, skipping PRs, or return idle |
| `python run.py job.local.json --poll --publish --watch` | Poll locally every five minutes until interrupted |
| `python run.py job.local.json --discover --publish` | Ignore the profile's issue text, prove one functional defect, file an issue and attempt repair |
| `python run.py job.local.json --discover --publish --issue-only` | File the proven issue with the queue label and stop before patching |

Opening an issue alone does not start a local run. Keep the watcher running and apply the label when ready. Each intake fetches the latest default branch and proves the defect again. Only the title and body supply issue context. Commands, paths and models come from the trusted profile. Issue text can reach both providers. Discovery publishes the proposed test and assertion text, so use only material suitable for the target repository.

Discovery skips an open report with the same source paths and assertion fingerprint. A different assertion can produce a separate report. An unconfirmed discovery creates nothing. In publish mode, a supplied issue gets a result comment and loses the queue label on completion, including when unconfirmed. Errors can leave the label in place. Inspect failures before retrying. Update the profile's new test path and focused command after a patch lands.

## Cloud WASM workflow

Local runs use the native command handlers in this directory. Cloud runs require the [WASI component](cloud/README.md). Build it with Node 24 using the commands above, then append `--mode cloud` to any trigger command. The worker validates the built artifact and runs every decision under Wasmtime. Missing or rejected components stop the run.

The controller chooses the next action from test results, change counts and review status. An external worker performs Git, Docker, model and GitHub operations in one disposable workspace. The [Actions workflow](../../.github/workflows/software-quality.yml) runs both integration suites on hosted Ubuntu. The cloud job builds and executes the component there. Running the CLI on a laptop exercises the same component locally without deploying to a managed Rippflow installation.

For a live manual dispatch, configure the **software-quality** GitHub environment with required reviewers, trusted branch restrictions and these settings.

| Settings | Values |
| --- | --- |
| Variables | QUALITY_PROFILE (job JSON), QUALITY_REPOS, AUTHOR_URL, REVIEW_URL |
| Secrets | QUALITY_GITHUB_TOKEN for the target, AUTHOR_KEY, REVIEW_KEY |

Hosted Ubuntu installs the pinned CLI. To use your own worker, set `QUALITY_RUNNER` to an isolated, ephemeral Linux runner label with Rippflow, gh, jq, Git and Docker installed. Both configurations require WASM.

From the examples repository run

```sh
gh workflow run software-quality.yml --ref main -f repository_url=https://github.com/your-org/shop -f publish=false
```

Add `-f operation=issue -f issue_number=42` to repair a specific issue. Other operations are `profile` (default), `poll`, `discover` and `file` (requires publication). Manual runs default to dry runs.

Automatic runs on main **publish changes** and use the URL in `QUALITY_PROFILE`. They are disabled unless you opt in with repository variables.

- Set `QUALITY_POLL_ENABLED=true` to poll every five minutes and accept label events in the workflow repository. For an external target, polling needs no webhook. For immediate delivery, a trusted integration can send a `repository_dispatch` event of type `rippflow-repair` with `client_payload` such as `{"repository_url":"https://github.com/your-org/shop","issue_number":42}`. The worker matches the configured URL and rechecks the label.
- Set `QUALITY_DISCOVERY_ENABLED=true` to discover and repair one finding daily at 03:17 UTC. Scheduled runs consume runner time and may incur provider charges.

Check the job report, then use `publish=true` to allow a new run to push. Submit the next repository after completion. The hosted worker serializes repairs. Local runs use a per-user lock. Avoid running multiple independent installations against the same target.

## Acceptance and failure handling

- A clean baseline is mandatory. The new test must exit 1 with the expected assertion text three times. It stays frozen throughout.
- Each revision allows up to three production files and one new test file, 100 production lines and 200 total added plus deleted lines against the original baseline. Only approved source paths can change. Binary changes and scope expansion stop the run. The reviewer also checks for unrelated rewrites and test manipulation.
- Each candidate must pass the focused test three times, fail again with the original code, pass after restoration and pass the full suite. Only verified revisions reach the draft.
- One author attempt and at most three reworks share a single limit. No repair retries after a fourth rejection. Errors stop the run. A rejected draft stays open. Status, revision count and test exit codes are in the JSON report.
- The worker refuses a fourth open quality PR or an existing branch for the same test. It checks the base and proposed commit before marking ready. GitHub handles native owner review requests on readiness. A comment mentions matching usernames and teams from the base CODEOWNERS file. No automatic merge or issue closure.
- On interruption, inspect any draft and branch before retrying. No force pushes. Model costs depend on provider and context. Use provider budgets.
