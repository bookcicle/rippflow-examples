# Scenario 01 — Same-Machine Trusted Agent Handoff (`LOCAL`, Offline)

Demonstrates two local agents (`neon` and `astra`) on the same workstation exchanging build artifacts through **LOCAL Flash Drive** with:

- **Zero cloud sign-in** and **zero cloud storage usage** (100% offline).
- **Compact `flash://v1/local/{profileId}/{artifactId}` URI references** instead of inlining large payloads or base64 blobs into MCP messages.
- **Strict profile namespace isolation** (`isolated-profile` is denied until explicitly granted access via `rippflow drive share`).
- **SHA-256 verification** on retrieval.

## Run Locally

```sh
python3 examples/flash-drive/01-same-machine-local-handoff/run.py
```

If you have the `rippflow` CLI with Flash Drive installed on `PATH`, you can also execute directly against the compiled binary:

```sh
python3 examples/flash-drive/01-same-machine-local-handoff/run.py --mode cli
```

## Equivalent CLI & MCP Commands

```sh
# 1. Agent A (neon) publishes a directory package locally (offline, Free & Pro)
RIPPFLOW_AGENT_ID=neon rippflow drive put ./build-output \
  --local --package --profile dev-local --json

# 2. Agent B (astra) retrieves and verifies SHA-256 on the same machine
RIPPFLOW_AGENT_ID=astra rippflow drive get flash://v1/local/dev-local/fd_<id> \
  --profile dev-local --out ./astra-checkout --extract --json

# 3. Share explicitly with another profile or agent when needed
rippflow drive share flash://v1/local/dev-local/fd_<id> \
  --profile qa-review --actions read,stat --json

# 4. Inspect local usage (cloud usage remains 0 bytes)
rippflow drive usage --local --profile dev-local --json
```

See [mcp-handoff.json](mcp-handoff.json) for the corresponding compact `rippflow_flash_drive_upload` and `rippflow_flash_drive_download` MCP tool payloads.
