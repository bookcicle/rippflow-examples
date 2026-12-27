"""Verification suite for all six RF-WH-DRIVE-01 Flash Drive scenarios."""

from __future__ import annotations

import json
import re
import subprocess
import sys
import unittest
from pathlib import Path

try:
    import yaml
except ImportError:
    yaml = None

HERE = Path(__file__).resolve().parent

SCENARIO_SCRIPTS = (
    "01-same-machine-local-handoff/run.py",
    "02-cross-machine-wormhole-handoff/run.py",
    "03-async-offline-origin-handoff/run.py",
    "04-multi-agent-dev-review-pipeline/run.py",
    "05-local-to-cloud-workflow-exchange/run.py",
    "06-directory-packaging-and-safe-extraction/run.py",
)

FORBIDDEN_PUBLIC_MARKERS = re.compile(
    r"/(?:Users|home|private|var/folders|tmp)/|[A-Z]:[\\/]+Users[\\/]"
    r"|AKIA[0-9A-Z]{16}|ASIA[0-9A-Z]{16}"
    r"|AWS_SECRET_ACCESS_KEY=|RIPPFLOW_ACCESS_TOKEN=",
    re.I,
)


class FlashDriveExamplesSuite(unittest.TestCase):
    def test_all_json_yaml_valid_paired_and_public_hygiene_clean(self) -> None:
        for path in sorted(HERE.rglob("*")):
            if (
                not path.is_file()
                or "__pycache__" in path.parts
                or path.suffix == ".pyc"
                or path.name == "test_flash_drive_examples.py"
            ):
                continue
            raw = path.read_text(encoding="utf-8")
            self.assertIsNone(
                FORBIDDEN_PUBLIC_MARKERS.search(raw),
                f"forbidden internal/workstation marker found in {path.relative_to(HERE)}",
            )
            if path.suffix == ".json":
                parsed = json.loads(raw)
                self.assertIsInstance(parsed, (dict, list))
            elif path.suffix in (".yaml", ".yml") and yaml is not None:
                parsed = yaml.safe_load(raw)
                self.assertIsInstance(parsed, dict)

        if yaml is not None:
            for wf_dir in (
                "04-multi-agent-dev-review-pipeline",
                "05-local-to-cloud-workflow-exchange",
            ):
                j = json.loads((HERE / wf_dir / "workflow.json").read_text(encoding="utf-8"))
                y = yaml.safe_load((HERE / wf_dir / "workflow.yaml").read_text(encoding="utf-8"))
                self.assertEqual(j, y, f"workflow.json and workflow.yaml diverge in {wf_dir}")

    def test_all_six_scenarios_run_end_to_end(self) -> None:
        for rel in SCENARIO_SCRIPTS:
            with self.subTest(scenario=rel):
                proc = subprocess.run(
                    [sys.executable, str(HERE / rel)],
                    text=True,
                    capture_output=True,
                    check=True,
                )
                result = json.loads(proc.stdout)
                self.assertEqual(result["scenario"], rel.split("/")[0])

    def test_scenario_specific_invariants(self) -> None:
        # Scenario 01: zero cloud usage & profile isolation
        s01 = json.loads(
            subprocess.check_output([sys.executable, str(HERE / SCENARIO_SCRIPTS[0])], text=True)
        )
        self.assertEqual(s01["provider"], "local")
        self.assertEqual(s01["cloudBytesUsed"], 0)
        self.assertEqual(s01["profileIsolationDenied"], "FLASH_DRIVE_PERMISSION_DENIED")

        # Scenario 02: CloudFront origin, direct S3 blocked, Range resume, 500 MiB / 10 GiB / 12d
        s02 = json.loads(
            subprocess.check_output([sys.executable, str(HERE / SCENARIO_SCRIPTS[1])], text=True)
        )
        self.assertEqual(s02["storageOrigin"], "https://storage.rippflow.com")
        self.assertEqual(s02["directS3Blocked"], "FLASH_DRIVE_DIRECT_S3_FORBIDDEN")
        self.assertGreater(s02["resumedFromByte"], 0)
        self.assertEqual(s02["freeQuotaBytes"], 524_288_000)
        self.assertEqual(s02["proQuotaBytes"], 10_737_418_240)
        self.assertEqual(s02["retentionDays"], 12)

        # Scenario 03: originating device offline during async receive
        s03 = json.loads(
            subprocess.check_output([sys.executable, str(HERE / SCENARIO_SCRIPTS[2])], text=True)
        )
        self.assertFalse(s03["originDeviceOnlineDuringReceive"])
        self.assertEqual(s03["retentionDays"], 12)

        # Scenario 04: multi-agent build -> review -> release URIs
        s04 = json.loads(
            subprocess.check_output([sys.executable, str(HERE / SCENARIO_SCRIPTS[3])], text=True)
        )
        self.assertEqual(s04["payload"]["releaseStatus"], "READY_FOR_MERGE")
        self.assertEqual(len(s04["payload"]["verifiedArtifactUris"]), 2)

        # Scenario 05: zero hot-path dependency, explicit promotion gate, recoverable expiry
        s05 = json.loads(
            subprocess.check_output([sys.executable, str(HERE / SCENARIO_SCRIPTS[4])], text=True)
        )
        self.assertTrue(s05["ordinaryWorkflowZeroFlashDrive"])
        self.assertEqual(s05["silentPromotionBlocked"], "FLASH_DRIVE_CLOUD_PROMOTION_CONFIRMATION_REQUIRED")
        self.assertEqual(s05["expiredErrorCode"], "FLASH_DRIVE_ARTIFACT_EXPIRED")
        self.assertTrue(s05["expiredRecoverable"])

        # Scenario 06: exclusions + traversal/absolute/symlink/overwrite rejection
        s06 = json.loads(
            subprocess.check_output([sys.executable, str(HERE / SCENARIO_SCRIPTS[5])], text=True)
        )
        self.assertEqual(s06["includedFiles"], ["README.md", "src/main.py"])
        self.assertEqual(s06["traversalBlocked"], "FLASH_DRIVE_UNSAFE_ARCHIVE_PATH")
        self.assertEqual(s06["absolutePathBlocked"], "FLASH_DRIVE_UNSAFE_ARCHIVE_PATH")
        self.assertEqual(s06["symlinkBlocked"], "FLASH_DRIVE_UNSAFE_ARCHIVE_LINK")
        self.assertEqual(s06["overwriteBlocked"], "FLASH_DRIVE_OVERWRITE_BLOCKED")

    def test_cloudfront_origin_allowlist_uses_canonical_lane_subdomains(self) -> None:
        sys.path.insert(0, str(HERE))
        import flash_drive_demo_lib as fd

        for valid in (
            "https://storage.dev.rippflow.com/dl/objects/fd_0123456789abcdef",
            "https://storage.test.rippflow.com/dl/objects/fd_0123456789abcdef",
            "https://storage.rippflow.com/dl/objects/fd_0123456789abcdef",
        ):
            fd.assert_cloudfront_transfer_url(valid)

        for invalid in (
            "https://dev.storage.rippflow.com/dl/objects/fd_0123456789abcdef",
            "https://test.storage.rippflow.com/dl/objects/fd_0123456789abcdef",
            "https://rippflow-bucket.s3.us-east-1.amazonaws.com/object",
        ):
            with self.assertRaises(fd.FlashDriveError):
                fd.assert_cloudfront_transfer_url(invalid)


if __name__ == "__main__":
    unittest.main()
