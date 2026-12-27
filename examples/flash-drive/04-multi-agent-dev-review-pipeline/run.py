#!/usr/bin/env python3
"""Scenario 04: Run the 3-agent development and review pipeline end-to-end."""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent


def run_demo() -> dict:
    handler = HERE / "handlers" / "pipeline_handler.py"
    payload = json.loads((HERE / "input.json").read_text(encoding="utf-8"))

    with tempfile.TemporaryDirectory(prefix="rf-fd-s04-") as tmp:
        env = {**os.environ, "RIPPFLOW_FLASH_DRIVE_DIR": str(Path(tmp) / "flash-drive")}
        for service in (
            "flash_drive.pipeline.build",
            "flash_drive.pipeline.review",
            "flash_drive.pipeline.release",
        ):
            proc = subprocess.run(
                [sys.executable, str(handler)],
                input=json.dumps({"service": service, "payload": payload}),
                env=env,
                text=True,
                capture_output=True,
                check=True,
            )
            envelope = json.loads(proc.stdout)
            assert envelope["outcome"] == "completed"
            payload = envelope["payload"]
            # State stays compact: only flash:// URIs, never inline base64 or large diffs.
            assert len(json.dumps(payload)) < 2048

    assert payload["reviewApproved"] is True
    assert payload["releaseStatus"] == "READY_FOR_MERGE"
    assert len(payload["verifiedArtifactUris"]) == 2
    return {
        "scenario": "04-multi-agent-dev-review-pipeline",
        "payload": payload,
    }


def main() -> int:
    print(json.dumps(run_demo(), indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
