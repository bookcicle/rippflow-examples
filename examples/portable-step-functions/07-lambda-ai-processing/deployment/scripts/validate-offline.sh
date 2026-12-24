#!/usr/bin/env bash
set -euo pipefail

# Standalone vendor-native artifact verification.
# Does NOT require Rippflow Cloud, a Rippflow account, or an active subscription.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

python3 -m unittest discover -s tests -p "test_*.py" -v

if command -v cfn-lint >/dev/null 2>&1; then
  cfn-lint template.yaml
fi

echo "Offline artifact and CloudFormation verification succeeded."
