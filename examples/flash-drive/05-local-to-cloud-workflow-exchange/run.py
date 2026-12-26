#!/usr/bin/env python3
"""Scenario 05: Local-to-cloud workflow artifact exchange & BYOC hot-path independence."""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from flash_drive_demo_lib import (  # noqa: E402
    CloudFlashDriveClient,
    FlashDriveError,
    LocalFlashDriveStore,
    LoopbackCloudFrontServer,
    ensure_transport_credential_free,
    promote_local_to_cloud,
)


def _run_pipeline(payload: dict, env: dict[str, str]) -> dict:
    handler = HERE / "handlers" / "exchange_handler.py"
    current = payload
    for service in (
        "flash_drive.exchange.preflight",
        "flash_drive.exchange.process",
        "flash_drive.exchange.publish",
    ):
        proc = subprocess.run(
            [sys.executable, str(handler)],
            input=json.dumps({"service": service, "payload": current}),
            env=env,
            text=True,
            capture_output=True,
            check=True,
        )
        envelope = json.loads(proc.stdout)
        if envelope["outcome"] != "completed":
            return envelope
        current = envelope["payload"]
    return {"outcome": "completed", "payload": current}


def run_demo() -> dict:
    # 1. Ordinary BYOC workflow with NO flash:// URIs runs with zero Flash Drive dependency.
    ordinary_input = json.loads((HERE / "input.json").read_text(encoding="utf-8"))
    clean_env = {k: v for k, v in os.environ.items() if not k.startswith("RIPPFLOW_FLASH_DRIVE_")}
    ordinary_res = _run_pipeline(ordinary_input, clean_env)
    assert ordinary_res["outcome"] == "completed"
    assert ordinary_res["payload"]["flashDriveTouched"] is False
    assert ordinary_res["payload"]["byocHotPathIndependent"] is True
    assert ordinary_res["payload"]["totalQuantity"] == 10

    with tempfile.TemporaryDirectory(prefix="rf-fd-s05-") as tmp, LoopbackCloudFrontServer(plan="free") as edge:
        root = Path(tmp)
        local_store = LocalFlashDriveStore(root / "local-fd")
        cloud_client = CloudFlashDriveClient(edge.base_url)

        # 2. Stage dataset locally, confirm silent promotion is BLOCKED, then promote explicitly.
        dataset = root / "batch-dataset.json"
        dataset.write_text(
            json.dumps({"records": [{"sku": "alpha", "qty": 12}, {"sku": "beta", "qty": 18}]}),
            encoding="utf-8",
        )
        local_manifest = local_store.put(dataset, profile_id="dev-local", agent_id="local-prep")
        local_uri = local_manifest["uri"]

        silent_blocked = None
        try:
            promote_local_to_cloud(
                local_uri,
                local_store=local_store,
                cloud_client=cloud_client,
                profile_id="dev-local",
                scope_id="per_byocdemo01",
                confirm_cloud_publish=False,
            )
        except FlashDriveError as err:
            silent_blocked = err.code
        assert silent_blocked == "FLASH_DRIVE_CLOUD_PROMOTION_CONFIRMATION_REQUIRED"

        cloud_manifest = promote_local_to_cloud(
            local_uri,
            local_store=local_store,
            cloud_client=cloud_client,
            profile_id="dev-local",
            scope_id="per_byocdemo01",
            confirm_cloud_publish=True,
        )
        cloud_uri = cloud_manifest["uri"]
        ensure_transport_credential_free(cloud_uri)

        # 3. Run workflow passing ONLY compact flash://v1/cloud/... URI in workflow state.
        wf_env = {**clean_env, "RIPPFLOW_FLASH_DRIVE_ENDPOINT": edge.base_url}
        wf_input = {
            "jobId": "job-flash-2026-002",
            "deploymentMode": "byoc",
            "cloudScopeId": "per_byocdemo01",
            "inputArtifactUri": cloud_uri,
        }
        wf_res = _run_pipeline(wf_input, wf_env)
        assert wf_res["outcome"] == "completed"
        assert wf_res["payload"]["totalQuantity"] == 30
        out_uri = wf_res["payload"]["outputArtifactUri"]
        ensure_transport_credential_free(out_uri)

        # 4. Expire the temporary 12-day artifact -> workflow fails closed with explicit recoverable error.
        edge.expire_for_test(cloud_uri)
        expired_res = _run_pipeline(wf_input, wf_env)
        assert expired_res["outcome"] == "rework"
        assert expired_res["error"]["code"] == "FLASH_DRIVE_ARTIFACT_EXPIRED"
        assert expired_res["error"]["recoverable"] is True

        return {
            "scenario": "05-local-to-cloud-workflow-exchange",
            "ordinaryWorkflowZeroFlashDrive": True,
            "silentPromotionBlocked": silent_blocked,
            "localUri": local_uri,
            "promotedCloudUri": cloud_uri,
            "outputArtifactUri": out_uri,
            "expiredErrorCode": expired_res["error"]["code"],
            "expiredRecoverable": expired_res["error"]["recoverable"],
        }


def main() -> int:
    print(json.dumps(run_demo(), indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
