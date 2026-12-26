# Scenario 02 — Cross-Machine Wormhole Handoff (`CLOUD` via CloudFront `storage.rippflow.com`)

Demonstrates handing off a build and reproduction bundle between two paired workstations (`macbook-pro` → `linux-gpu-box`) over a Wormhole scope (`wh_*`) backed exclusively by **CloudFront `https://storage.rippflow.com`** (gated DEV preview):

- **Auto-selection chooses `CLOUD`** whenever `--wormhole <peer>` or remote machine transfer is requested.
- **CloudFront-only transfer plane**: upload (`/ul/...`) and download (`/dl/...`) occur strictly through authorized CloudFront signed endpoints; direct Amazon S3 URLs (`*.s3.amazonaws.com` / `s3://...`) fail closed with `FLASH_DRIVE_DIRECT_S3_FORBIDDEN`.
- **Resumable HTTP `Range` downloads** (`206 Partial Content`) with full end-to-end SHA-256 verification.
- **Commercial Phase 1 binary allowances**: 500 MiB on Free, 10 GiB on Pro (`IEC_BINARY_BYTES`), 12-day (`1,036,800s`) temporary retention.

## Run Locally

The script boots a local loopback CloudFront contract server (zero external network or AWS credentials required) and exercises the full initiate → signed upload → complete → Wormhole handoff → resumable `Range` download → SHA-256 verification flow:

```sh
python3 examples/flash-drive/02-cross-machine-wormhole-handoff/run.py
```

## Equivalent CLI Commands

```sh
# 1. Machine A (macbook-pro) publishes into the Wormhole scope via CloudFront
rippflow drive put ./repro-bundle \
  --cloud --wormhole wh_macbook_linux --package --json

# 2. Machine B (linux-gpu-box) fetches and resumes interrupted transfers cleanly
rippflow drive get flash://v1/cloud/wh_macbook_linux/fd_<id> \
  --out ./repro-bundle --extract --resume --json

# 3. Inspect Cloud Flash Drive usage & 12-day retention allowance
rippflow drive usage --cloud --json
```
