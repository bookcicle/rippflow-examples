#!/usr/bin/env python3
"""Local Rippflow handler for Scenario 05 (local-to-cloud workflow artifact exchange).

Demonstrates:
- Zero Flash Drive dependency when workflow inputs contain no `flash://` URIs (BYOC compatible).
- Out-of-band retrieval & SHA-256 verification when a `flash://v1/cloud/...` URI is supplied.
- Explicit recoverable `FLASH_DRIVE_ARTIFACT_EXPIRED` error when a temporary artifact has expired.
"""

from __future__ import annotations

import json
import os
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from flash_drive_demo_lib import (  # noqa: E402
    CloudFlashDriveClient,
    FlashDriveError,
    discover_flash_uris,
    ensure_transport_credential_free,
    preflight_workflow_artifact_inputs,
)


def _cloud_client() -> CloudFlashDriveClient | None:
    endpoint = os.environ.get("RIPPFLOW_FLASH_DRIVE_ENDPOINT")
    return CloudFlashDriveClient(endpoint) if endpoint else None


def run() -> int:
    envelope = json.loads(sys.stdin.read() or "{}")
    service = envelope.get("service", "")
    payload = envelope.get("payload") or {}

    if service == "flash_drive.exchange.preflight":
        uris = discover_flash_uris(payload)
        if not uris:
            # Zero Flash Drive dependency: ordinary & BYOC workflows run without touching Flash Drive.
            out = {
                **payload,
                "flashDriveTouched": False,
                "resolvedArtifactCount": 0,
                "byocHotPathIndependent": True,
            }
            print(json.dumps({"outcome": "completed", "payload": out}))
            return 0

        try:
            resolved = preflight_workflow_artifact_inputs(payload, cloud_client=_cloud_client())
        except FlashDriveError as err:
            print(
                json.dumps(
                    {
                        "outcome": "rework" if err.recoverable else "failed",
                        "error": {
                            "code": err.code,
                            "recoverable": err.recoverable,
                            "message": err.message,
                        },
                        "payload": payload,
                    }
                )
            )
            return 0

        out = {
            **payload,
            "flashDriveTouched": True,
            "resolvedArtifactCount": len(resolved),
            "byocHotPathIndependent": True,
        }
        print(json.dumps({"outcome": "completed", "payload": out}))
        return 0

    if service == "flash_drive.exchange.process":
        artifact_uri = payload.get("inputArtifactUri")
        if not artifact_uri:
            total_qty = sum(int(r.get("qty", 0)) for r in payload.get("records", []))
            out = {**payload, "totalQuantity": total_qty, "sourceMode": "inline-byoc"}
            print(json.dumps({"outcome": "completed", "payload": out}))
            return 0

        ensure_transport_credential_free(artifact_uri)
        client = _cloud_client()
        assert client is not None
        with tempfile.TemporaryDirectory(prefix="rf-fd-s05-proc-") as tmp:
            dl_path = Path(tmp) / "dataset.json"
            client.get(artifact_uri, dl_path, extract=False)
            records = json.loads(dl_path.read_text(encoding="utf-8"))["records"]
            total_qty = sum(int(r["qty"]) for r in records)

            result_path = Path(tmp) / "computed-summary.json"
            result_path.write_text(
                json.dumps({"jobId": payload["jobId"], "totalQuantity": total_qty, "recordCount": len(records)}),
                encoding="utf-8",
            )
            out_manifest = client.put(
                result_path,
                scope_id=str(payload.get("cloudScopeId", "per_byocdemo01")),
                agent_id="byoc-worker",
                device_id="byoc-cell-us-east-1",
                workflow_name="flash-drive-local-to-cloud-exchange",
                execution_id=str(payload["jobId"]),
            )
        out = {
            **payload,
            "totalQuantity": total_qty,
            "outputArtifactUri": out_manifest["uri"],
            "outputArtifactSha256": out_manifest["sha256"],
            "sourceMode": "flash-drive-uri-reference",
        }
        print(json.dumps({"outcome": "completed", "payload": out}))
        return 0

    if service == "flash_drive.exchange.publish":
        out = {
            **payload,
            "workflowStatus": "COMPLETED",
        }
        print(json.dumps({"outcome": "completed", "payload": out}))
        return 0

    sys.stderr.write(f"unknown service: {service}\n")
    return 2


if __name__ == "__main__":
    raise SystemExit(run())
