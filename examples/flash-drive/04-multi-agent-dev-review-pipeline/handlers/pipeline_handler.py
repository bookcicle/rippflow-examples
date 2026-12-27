#!/usr/bin/env python3
"""Local Rippflow workflow handler for Scenario 04 (multi-agent dev & review pipeline).

Exchanges ONLY compact flash://v1/... artifact URIs across workflow phases so neither
execution state nor LLM context carries raw patches, logs, or base64 blobs.
"""

from __future__ import annotations

import json
import os
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from flash_drive_demo_lib import (  # noqa: E402
    LocalFlashDriveStore,
    ensure_transport_credential_free,
    preflight_workflow_artifact_inputs,
)


def _open_store() -> LocalFlashDriveStore:
    root = os.environ.get("RIPPFLOW_FLASH_DRIVE_DIR")
    if not root:
        raise RuntimeError("RIPPFLOW_FLASH_DRIVE_DIR must be set for local pipeline simulation")
    return LocalFlashDriveStore(Path(root))


def run() -> int:
    envelope = json.loads(sys.stdin.read() or "{}")
    service = envelope.get("service", "")
    payload = envelope.get("payload") or {}
    profile_id = str(payload.get("profileId", "dev-pipeline"))
    change_id = str(payload.get("changeId", "chg-001"))
    store = _open_store()

    if service == "flash_drive.pipeline.build":
        with tempfile.TemporaryDirectory(prefix="rf-fd-s04-build-") as tmp:
            pkg_dir = Path(tmp) / f"{change_id}-patch"
            pkg_dir.mkdir(parents=True)
            (pkg_dir / "change.diff").write_text(
                "--- a/src/checkout.rs\n+++ b/src/checkout.rs\n@@ -1 +1 @@\n-tax = 0\n+tax = calc_tax(amount)\n",
                encoding="utf-8",
            )
            (pkg_dir / "unit-tests.json").write_text(
                json.dumps({"suite": "checkout-service", "passed": 128, "failed": 0}),
                encoding="utf-8",
            )
            manifest = store.put(
                pkg_dir,
                profile_id=profile_id,
                agent_id="builder-agent",
                device_id="dev-workstation",
                package_directory_flag=True,
                workflow_name="flash-drive-multi-agent-review",
                execution_id=change_id,
            )
            store.share(
                manifest["uri"],
                owner_profile_id=profile_id,
                grantee_kind="agent",
                grantee_id="reviewer-agent",
                actions=["read", "stat"],
            )
        out = {
            **payload,
            "patchArtifactUri": manifest["uri"],
            "patchArtifactSha256": manifest["sha256"],
            "builtBy": "builder-agent",
        }
        print(json.dumps({"outcome": "completed", "payload": out}))
        return 0

    if service == "flash_drive.pipeline.review":
        resolved = preflight_workflow_artifact_inputs(
            payload, local_store=store, profile_id=profile_id, agent_id="reviewer-agent"
        )
        assert len(resolved) == 1
        patch_uri = payload["patchArtifactUri"]
        ensure_transport_credential_free(patch_uri)

        with tempfile.TemporaryDirectory(prefix="rf-fd-s04-review-") as tmp:
            extracted_dir = Path(tmp) / "inspected"
            res = store.get(patch_uri, extracted_dir, profile_id=profile_id, agent_id="reviewer-agent", extract=True)
            assert res["sha256Verified"] is True
            test_report = json.loads((extracted_dir / "unit-tests.json").read_text(encoding="utf-8"))
            approved = test_report["failed"] == 0

            verdict_file = Path(tmp) / "review-verdict.json"
            verdict_file.write_text(
                json.dumps(
                    {
                        "changeId": change_id,
                        "reviewedArtifactUri": patch_uri,
                        "approved": approved,
                        "testsPassed": test_report["passed"],
                        "reviewer": "reviewer-agent",
                    },
                    indent=2,
                ),
                encoding="utf-8",
            )
            verdict_manifest = store.put(
                verdict_file,
                profile_id=profile_id,
                agent_id="reviewer-agent",
                device_id="dev-workstation",
                workflow_name="flash-drive-multi-agent-review",
                execution_id=change_id,
            )
            store.share(
                verdict_manifest["uri"],
                owner_profile_id=profile_id,
                grantee_kind="agent",
                grantee_id="release-agent",
                actions=["read", "stat"],
            )
        out = {
            **payload,
            "reviewApproved": approved,
            "reviewArtifactUri": verdict_manifest["uri"],
            "reviewArtifactSha256": verdict_manifest["sha256"],
            "reviewedBy": "reviewer-agent",
        }
        print(json.dumps({"outcome": "completed", "payload": out}))
        return 0

    if service == "flash_drive.pipeline.release":
        resolved = preflight_workflow_artifact_inputs(
            payload, local_store=store, profile_id=profile_id, agent_id="release-agent"
        )
        assert len(resolved) == 2
        with tempfile.TemporaryDirectory(prefix="rf-fd-s04-rel-") as tmp:
            verdict_path = Path(tmp) / "verdict.json"
            store.get(
                payload["reviewArtifactUri"],
                verdict_path,
                profile_id=profile_id,
                agent_id="release-agent",
                extract=False,
            )
            verdict = json.loads(verdict_path.read_text(encoding="utf-8"))
            assert verdict["approved"] is True
        out = {
            **payload,
            "releaseStatus": "READY_FOR_MERGE",
            "verifiedArtifactUris": [payload["patchArtifactUri"], payload["reviewArtifactUri"]],
            "releasedBy": "release-agent",
        }
        print(json.dumps({"outcome": "completed", "payload": out}))
        return 0

    sys.stderr.write(f"unknown service: {service}\n")
    return 2


if __name__ == "__main__":
    raise SystemExit(run())
