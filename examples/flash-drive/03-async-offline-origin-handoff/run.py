#!/usr/bin/env python3
"""Scenario 03: Asynchronous handoff with the originating device offline."""

from __future__ import annotations

import json
import shutil
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from flash_drive_demo_lib import (  # noqa: E402
    RETENTION_DAYS,
    RETENTION_SECONDS,
    CloudFlashDriveClient,
    LoopbackCloudFrontServer,
    ensure_transport_credential_free,
    select_provider,
)


def run_demo() -> dict:
    # 1. Auto-selection picks CLOUD when offline async exchange is required.
    provider = select_provider(
        "auto",
        require_offline_async_exchange=True,
        cloud_authenticated=True,
    )
    assert provider == "cloud"

    with tempfile.TemporaryDirectory(prefix="rf-fd-s03-") as tmp, LoopbackCloudFrontServer(plan="free") as edge:
        root = Path(tmp)

        # 2. Originating device creates a package, uploads to Cloud Flash Drive, and records URI.
        origin_workspace = root / "origin-laptop-east"
        (origin_workspace / "artifacts").mkdir(parents=True)
        (origin_workspace / "artifacts" / "benchmark.json").write_text(
            json.dumps({"p99Ms": 14.2, "throughputRps": 1200}, indent=2),
            encoding="utf-8",
        )
        (origin_workspace / "notes.md").write_text("Ready for async review.\n", encoding="utf-8")

        origin_client = CloudFlashDriveClient(edge.base_url)
        manifest = origin_client.put(
            origin_workspace,
            scope_id="per_demoaccount01",
            agent_id="night-shift-agent",
            device_id="laptop-east",
            package_directory_flag=True,
        )
        uri = manifest["uri"]
        ensure_transport_credential_free(uri)

        # 3. Simulate originating device going completely offline (remove its workspace & client).
        shutil.rmtree(origin_workspace)
        origin_device_online = False
        del origin_client

        # 4. Receiving workstation wakes later and retrieves asynchronously without origin device.
        receiver_client = CloudFlashDriveClient(edge.base_url)
        meta = receiver_client.stat(uri)
        assert meta["originatingDevice"] == "laptop-east"
        assert meta["retentionDays"] == RETENTION_DAYS
        assert meta["retentionSeconds"] == RETENTION_SECONDS

        receiver_out = root / "receiver-desktop-west"
        retrieved = receiver_client.get(uri, receiver_out, extract=True)
        assert retrieved["sha256Verified"] is True
        assert retrieved["extracted"]["manifestVerified"] is True
        bench = json.loads((receiver_out / "artifacts" / "benchmark.json").read_text(encoding="utf-8"))
        assert bench["p99Ms"] == 14.2

        return {
            "scenario": "03-async-offline-origin-handoff",
            "provider": provider,
            "uri": uri,
            "originDeviceOnlineDuringReceive": origin_device_online,
            "sha256": manifest["sha256"],
            "retentionDays": meta["retentionDays"],
            "extractedFiles": retrieved["extracted"]["files"],
        }


def main() -> int:
    print(json.dumps(run_demo(), indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
