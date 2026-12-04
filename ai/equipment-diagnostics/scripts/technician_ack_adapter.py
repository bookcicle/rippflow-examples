#!/usr/bin/env python3
"""Slim external async_tool launcher for Meridian field technician acknowledgement.

All workflow-owned diagnostic business logic executes inside signed WASI 0.2 WASM
components (`dist/offline_diag.wasm` and `dist/cloud_diag.wasm`). This external
launcher exists strictly to dispatch an asynchronous human technician callback
and release worker capacity immediately.
"""
import json
from pathlib import Path
import subprocess
import sys


def main() -> None:
    request = json.load(sys.stdin)
    worker_path = Path(__file__).with_name("technician_ack_worker.py")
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
