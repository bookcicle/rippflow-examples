# Wormhole Flash Drive Examples (`RF-WH-DRIVE-01`)

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Intermediate** · 10 min · Local offline & CloudFront preview

**Goal** — Verify six Flash Drive handoff, workflow, and safe directory packaging scenarios.

**Flow** — Publish artifact → share compact flash:// URI → verify SHA-256 on retrieve

**Requirements** — Python 3, optional Rippflow CLI

**Run the tests** from the repository root

```sh
python3 -m unittest discover -s examples/flash-drive -p 'test_*.py' -v
```

**Try changing it** — Switch --mode simulated and --mode cli or add custom --exclude patterns.

**Next** — [Unified deployment providers & MCP](../../examples/portable-deployment-providers/README.md)
<!-- catalog:end -->

> **Preview & Plan Availability:** Local Flash Drive works offline for all Stdio Free and Pro users with zero cloud sign-in or cloud storage consumption. Cloud Flash Drive (`https://storage.rippflow.com`, CloudFront-only data plane, 12-day temporary retention, Free 500 MiB / Pro 10 GiB IEC binary allowances) is currently gated in DEV preview.

This example suite demonstrates all six Wormhole Flash Drive scenarios using compact, credential-free `flash://v1/...` artifact references across CLI (`rippflow drive ...` / `rippflow wormhole drive ...`), native MCP tools (`rippflow_flash_drive_*`), and Rippflow workflows.

## Scenarios Included

| # | Scenario | Provider | Highlights |
| --- | --- | --- | --- |
| 01 | [Same-machine trusted agent handoff](01-same-machine-local-handoff/README.md) | `LOCAL` | Offline agent-to-agent handoff (`neon` → `astra`), zero cloud usage, profile isolation, compact MCP URI metadata |
| 02 | [Cross-machine Wormhole handoff](02-cross-machine-wormhole-handoff/README.md) | `CLOUD` | Cross-machine `wh_*` scope via CloudFront `storage.rippflow.com`, HTTP `Range` resume, direct S3 rejection |
| 03 | [Async handoff with originating device offline](03-async-offline-origin-handoff/README.md) | `CLOUD` | Originating workstation publishes and disconnects; remote peer retrieves asynchronously within 12-day TTL |
| 04 | [Multi-agent development and review pipeline](04-multi-agent-dev-review-pipeline/README.md) | `LOCAL` / `CLOUD` | 3-agent build → review → release workflow passing only `flash://v1/...` URIs across phases |
| 05 | [Local-to-cloud workflow artifact exchange](05-local-to-cloud-workflow-exchange/README.md) | `LOCAL` → `CLOUD` | Explicit `--confirm-cloud-publish` promotion, zero orchestration hot-path dependency, BYOC compatibility, `FLASH_DRIVE_ARTIFACT_EXPIRED` recovery |
| 06 | [Directory packaging and safe extraction](06-directory-packaging-and-safe-extraction/README.md) | `LOCAL` | Automatic `.env`/SSH key/cache exclusions, per-file SHA-256 manifest verification, zip-slip/symlink rejection |

## Quick Verification

Run the complete self-contained verification suite (Python 3 standard library, zero cloud credentials required):

```sh
python3 -m unittest discover -s examples/flash-drive -p 'test_*.py' -v
```

Run any individual scenario script directly:

```sh
python3 examples/flash-drive/01-same-machine-local-handoff/run.py
python3 examples/flash-drive/02-cross-machine-wormhole-handoff/run.py
python3 examples/flash-drive/03-async-offline-origin-handoff/run.py
python3 examples/flash-drive/04-multi-agent-dev-review-pipeline/run.py
python3 examples/flash-drive/05-local-to-cloud-workflow-exchange/run.py
python3 examples/flash-drive/06-directory-packaging-and-safe-extraction/run.py
```

## Local Simulation vs Deployed Installation

- Each scenario runs end-to-end locally with a deterministic local store and loopback CloudFront contract server so you can verify every contract offline without AWS credentials or a live account.
- Scenarios `04` and `05` include local `handlers.json` command manifests (`python3`) for local workflow simulation. Deployed Rippflow Cloud and customer BYOC installations keep orchestration hot paths independent of Flash Drive: workflows store only compact `flash://v1/...` URI strings in JSON state, while external workers or agents resolve bytes out-of-band via `rippflow drive get` or `rippflow_flash_drive_download`.
- When you have a `rippflow` CLI binary installed with Flash Drive enabled, scenarios `01` and `06` also accept `--mode cli` to run directly against `rippflow drive`.

## Core CLI & MCP Surface

```sh
# Local offline handoff (Free & Pro, zero cloud usage)
rippflow drive put ./build-output --local --package --profile dev-local --json
rippflow drive get flash://v1/local/dev-local/fd_... --out ./received --extract --json

# Cross-machine Wormhole handoff via CloudFront (DEV preview)
rippflow drive put ./repro-bundle --cloud --wormhole wh_macbook_linux --package --json
rippflow drive get flash://v1/cloud/wh_macbook_linux/fd_... --out ./repro --extract --resume --json

# Explicit local-to-cloud promotion (never silent)
rippflow drive promote flash://v1/local/dev-local/fd_... --scope personal --confirm-cloud-publish --json

# Inspect storage quota and cleanup expired local artifacts
rippflow drive usage --json
rippflow drive gc --json
```

Native MCP tools exposed by `rippflow mcp serve`:

- `rippflow_flash_drive_list`
- `rippflow_flash_drive_upload`
- `rippflow_flash_drive_download`
- `rippflow_flash_drive_stat`
- `rippflow_flash_drive_delete`
- `rippflow_flash_drive_share`
- `rippflow_flash_drive_usage`
