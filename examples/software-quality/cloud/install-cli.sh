#!/usr/bin/env bash
# GitHub-hosted Ubuntu x64 only
set -euo pipefail
sudo apt-get update -qq
sudo apt-get install -y libxkbcommon-x11-0
cd "$RUNNER_TEMP"
curl -fsSL --retry 3 https://images.bookcicle.com/rippflow-cli/linux-x64/rippflow-v0.1.35-x86_64-linux-gnu.tar.gz -o rippflow.tar.gz
echo "c42d8be95caec268f2cbcf72a86fcb09c1fcd3fe1a87619fe2a399f17457e3da  rippflow.tar.gz" | sha256sum --check
tar -xzf rippflow.tar.gz
echo "$RUNNER_TEMP/rippflow-v0.1.35-x86_64-linux-gnu/bin" >> "$GITHUB_PATH"
