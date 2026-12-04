#!/usr/bin/env bash
set -euo pipefail

APP_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RIPPFLOW_BIN="${RIPPFLOW:-/mnt/barraford/projects/rust-lambda/.worktrees/rf-examples-01/rippflow-cli/target/release/rippflow}"

mkdir -p "$APP_DIR/dist"

echo "==> Running Rust unit tests for guest-offline"
cargo test --manifest-path "$APP_DIR/guest-offline/Cargo.toml"

echo "==> Running Rust unit tests for guest-cloud"
cargo test --manifest-path "$APP_DIR/guest-cloud/Cargo.toml"

echo "==> Building guest-offline (wasm32-wasip2 release)"
"$RIPPFLOW_BIN" wasm build "$APP_DIR/guest-offline" --release --out "$APP_DIR/dist/offline_diag.wasm" --json

echo "==> Building guest-cloud (wasm32-wasip2 release)"
"$RIPPFLOW_BIN" wasm build "$APP_DIR/guest-cloud" --release --out "$APP_DIR/dist/cloud_diag.wasm" --json

echo "==> Validating dist/offline_diag.wasm against strict wasm-micro"
"$RIPPFLOW_BIN" wasm validate "$APP_DIR/dist/offline_diag.wasm" --guest-profile wasm-micro --json

echo "==> Validating dist/cloud_diag.wasm against strict wasm-micro"
"$RIPPFLOW_BIN" wasm validate "$APP_DIR/dist/cloud_diag.wasm" --guest-profile wasm-micro --json

echo "==> Artifact sizes and SHA-256 digests:"
ls -lh "$APP_DIR/dist/offline_diag.wasm" "$APP_DIR/dist/cloud_diag.wasm"
sha256sum "$APP_DIR/dist/offline_diag.wasm" "$APP_DIR/dist/cloud_diag.wasm"
