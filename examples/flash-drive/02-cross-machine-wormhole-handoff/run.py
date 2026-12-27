#!/usr/bin/env python3
"""Scenario 02: Cross-machine Wormhole handoff (CLOUD via CloudFront storage.rippflow.com)."""

from __future__ import annotations

import json
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from flash_drive_demo_lib import (  # noqa: E402
    CLOUDFRONT_PRODUCTION_ORIGIN,
    FREE_CLOUD_BYTES,
    PRO_CLOUD_BYTES,
    RETENTION_DAYS,
    RETENTION_SECONDS,
    CloudFlashDriveClient,
    FlashDriveError,
    LoopbackCloudFrontServer,
    assert_cloudfront_transfer_url,
    ensure_transport_credential_free,
    select_provider,
)


def run_demo() -> dict:
    # 1. Auto-selection picks CLOUD for Wormhole cross-machine handoffs.
    provider = select_provider(
        "auto",
        target_wormhole_peer="wh_macbook_linux",
        target_machine_is_remote=True,
        cloud_authenticated=True,
    )
    assert provider == "cloud"

    # 2. Direct S3 URLs must ALWAYS fail closed (CloudFront-only transfer plane).
    s3_rejected = None
    try:
        assert_cloudfront_transfer_url("https://rippflow-bucket.s3.us-east-1.amazonaws.com/object")
    except FlashDriveError as err:
        s3_rejected = err.code
    assert s3_rejected == "FLASH_DRIVE_DIRECT_S3_FORBIDDEN"

    # 3. Exercise full CloudFront initiate -> /ul/ PUT -> complete -> /dl/ Range GET roundtrip.
    with tempfile.TemporaryDirectory(prefix="rf-fd-s02-") as tmp, LoopbackCloudFrontServer(plan="pro") as edge:
        root = Path(tmp)
        client_mac = CloudFlashDriveClient(edge.base_url)
        client_linux = CloudFlashDriveClient(edge.base_url)

        artifact_file = root / "crash-trace.bin"
        payload = (b"TRACE_FRAME:0x42:repro-payload\n" * 512)
        artifact_file.write_bytes(payload)

        manifest = client_mac.put(
            artifact_file,
            scope_id="wh_macbook_linux",
            agent_id="mac-debugger",
            device_id="macbook-pro",
        )
        uri = manifest["uri"]
        assert uri.startswith("flash://v1/cloud/wh_macbook_linux/fd_")
        assert manifest["storageOrigin"] == CLOUDFRONT_PRODUCTION_ORIGIN
        assert manifest["retentionDays"] == RETENTION_DAYS
        assert manifest["retentionSeconds"] == RETENTION_SECONDS
        ensure_transport_credential_free(uri)

        # Simulate an interrupted partial download on Machine B, then resume via HTTP Range (206).
        linux_dest = root / "linux-received" / "crash-trace.bin"
        linux_dest.parent.mkdir(parents=True, exist_ok=True)
        partial_len = 4096
        linux_dest.write_bytes(payload[:partial_len])

        retrieved = client_linux.get(uri, linux_dest, resume=True, extract=False)
        assert retrieved["sha256Verified"] is True
        assert retrieved["resumedFromByte"] == partial_len
        assert linux_dest.read_bytes() == payload

        usage = client_linux.usage()
        assert usage["plan"] == "pro"
        assert usage["quotaBytes"] == PRO_CLOUD_BYTES
        assert usage["committedBytes"] == len(payload)
        assert usage["retentionDays"] == RETENTION_DAYS

        return {
            "scenario": "02-cross-machine-wormhole-handoff",
            "provider": provider,
            "storageOrigin": manifest["storageOrigin"],
            "uri": uri,
            "sha256": manifest["sha256"],
            "resumedFromByte": retrieved["resumedFromByte"],
            "directS3Blocked": s3_rejected,
            "freeQuotaBytes": FREE_CLOUD_BYTES,
            "proQuotaBytes": PRO_CLOUD_BYTES,
            "retentionDays": RETENTION_DAYS,
            "usage": usage,
        }


def main() -> int:
    print(json.dumps(run_demo(), indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
