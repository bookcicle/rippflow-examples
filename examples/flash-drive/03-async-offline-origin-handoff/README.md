# Scenario 03 — Asynchronous Handoff with the Originating Device Offline

Demonstrates asynchronous cross-machine artifact handoff when the originating workstation uploads to **CLOUD Flash Drive** and then disconnects / powers off before the receiving workstation wakes up:

- Originating device (`laptop-east`) publishes a packaged dataset or build bundle into `per_*` (personal) or `wh_*` (Wormhole) cloud scope and shares the compact `flash://v1/cloud/...` URI.
- Originating device goes **completely offline** (its local workspace and local Flash Drive state are torn down).
- Receiving device (`desktop-west`) connects later (within the 12-day / `1,036,800s` temporary retention window), inspects metadata (`stat`), retrieves bytes directly via CloudFront `storage.rippflow.com`, and verifies SHA-256 integrity.

## Run Locally

```sh
python3 examples/flash-drive/03-async-offline-origin-handoff/run.py
```

## Equivalent CLI Commands

```sh
# 1. Originating device uploads while online, then shuts down or closes its lid
rippflow drive put ./handoff-package \
  --cloud --scope personal --package --json

# 2. Receiving device retrieves hours/days later while originating device is offline
rippflow drive stat flash://v1/cloud/per_<account>/fd_<id> --json
rippflow drive get flash://v1/cloud/per_<account>/fd_<id> \
  --out ./retrieved-handoff --extract --json
```
