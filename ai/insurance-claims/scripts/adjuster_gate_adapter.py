#!/usr/bin/env python3
"""Slim authenticated async_tool launcher for Meridian Insurance Claims adjuster approval gate.

Hands off callback polling & authenticated HMAC callback delivery to `adjuster_gate_worker.py`,
returns `{"outcome": "dispatched"}` immediately within the launcher timeout, and NEVER logs
or echoes `callbackToken`.
"""
import json
from pathlib import Path
import subprocess
import sys


def main() -> None:
    request = json.load(sys.stdin)
    worker_path = Path(__file__).with_name("adjuster_gate_worker.py")
    child = subprocess.Popen(
        [sys.executable, str(worker_path)],
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    assert child.stdin is not None
    child.stdin.write(json.dumps(request).encode("utf-8"))
    child.stdin.close()
    print(json.dumps({"outcome": "dispatched"}))


if __name__ == "__main__":
    main()
