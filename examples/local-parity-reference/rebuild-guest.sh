#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# Prevent panic locations from embedding workstation paths in the guest.
export CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$PWD=/example"$'\x1f'"--remap-path-prefix=$HOME=/builder"
cargo build --manifest-path wasm-handlers/Cargo.toml --target-dir wasm-handlers/target --target wasm32-wasip2 --release --locked
python3 - <<'PY'
from pathlib import Path
from hashlib import sha256
import re
guest = Path('dist/local_parity_handlers.wasm')
new = Path('wasm-handlers/target/wasm32-wasip2/release/rippflow_local_parity_reference_wasm.wasm').read_bytes()
if re.search(rb'/(?:Users|home|private)/|[A-Za-z]:[\\/]+Users[\\/]', new):
    raise SystemExit('Build contains a workstation path')
before, after = sha256(guest.read_bytes()).hexdigest(), sha256(new).hexdigest()
files = [*Path('.').glob('0*/handlers.json'), Path('07-production-scale-simulation/workflow.yaml')]
if len(files) != 8 or any(before not in path.read_text() for path in files):
    raise SystemExit('Fixture digest drift')
for path in files:
    path.write_text(path.read_text().replace(before, after))
guest.write_bytes(new)
print(after)
PY
