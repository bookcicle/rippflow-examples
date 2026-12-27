# Scenario 06 — Directory Packaging and Safe Extraction

Demonstrates Flash Drive's built-in directory packaging and hardened extraction protections:

- **Automatic sensitive-material exclusions**: `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa*`, `id_ed25519*`, `.ssh/`, `.aws/`, `.gnupg/`, `secrets.json`, `credentials*`, `.npmrc`, `.netrc`.
- **Automatic build & dependency cache exclusions**: `node_modules/`, `target/`, `.venv/`, `__pycache__/`, `.git/`, `.DS_Store`, plus user-supplied `--exclude` globs.
- **Per-file SHA-256 manifest verification** (`_rippflow_manifest.json`) during extraction.
- **Hardened safe extraction**:
  - Rejects path traversal (`../escape.txt`)
  - Rejects absolute paths (`/etc/passwd`)
  - Rejects symlinks and hardlinks inside archives
  - Blocks unintended file overwrites by default (`--overwrite` required to replace existing files)
  - Strips setuid/setgid/sticky bits and treats extracted artifacts strictly as untrusted data

All synthetic sensitive fixtures (`.env`, dummy SSH key, caches) are generated dynamically inside an ephemeral temporary directory at runtime so no sensitive filenames are ever committed to the repository.

## Run Locally

```sh
python3 examples/flash-drive/06-directory-packaging-and-safe-extraction/run.py
```

Or run against a compiled `rippflow` CLI binary:

```sh
python3 examples/flash-drive/06-directory-packaging-and-safe-extraction/run.py --mode cli
```

## Equivalent CLI Commands

```sh
# Package a project directory with automatic sensitive/cache exclusions + custom --exclude
rippflow drive put ./my-project \
  --local --package --exclude "*.log" --profile dev-local --json

# Retrieve and safely extract (rejects traversal/symlinks/overwrites)
rippflow drive get flash://v1/local/dev-local/fd_<id> \
  --profile dev-local --out ./extracted-project --extract --json
```
