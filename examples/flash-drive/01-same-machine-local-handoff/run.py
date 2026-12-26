#!/usr/bin/env python3
"""Scenario 01: Same-machine trusted agent handoff (LOCAL, offline, zero cloud usage)."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from flash_drive_demo_lib import (  # noqa: E402
    FlashDriveError,
    LocalFlashDriveStore,
    ensure_transport_credential_free,
    select_provider,
)


def run_simulated() -> dict:
    with tempfile.TemporaryDirectory(prefix="rf-fd-s01-") as tmp:
        root = Path(tmp)
        store = LocalFlashDriveStore(root / "flash-drive")

        # 1. Auto-selection picks LOCAL for same-machine handoff even with zero cloud auth.
        provider = select_provider(
            "auto",
            target_wormhole_peer=None,
            target_machine_is_remote=False,
            require_offline_async_exchange=False,
            cloud_authenticated=False,
        )
        assert provider == "local"

        # 2. Agent A (neon) creates a workspace artifact directory and publishes locally.
        build_dir = root / "neon-build"
        (build_dir / "src").mkdir(parents=True)
        (build_dir / "src" / "service.rs").write_text("pub fn version() -> u32 { 1 }\n", encoding="utf-8")
        (build_dir / "metrics.json").write_text(json.dumps({"passed": 42, "failed": 0}), encoding="utf-8")

        manifest = store.put(
            build_dir,
            profile_id="dev-local",
            agent_id="neon",
            device_id="workstation-a",
            package_directory_flag=True,
        )
        uri = manifest["uri"]
        assert uri.startswith("flash://v1/local/dev-local/fd_")
        ensure_transport_credential_free(uri)

        # 3. Profile isolation: another profile is denied before explicit share.
        denied_code = None
        try:
            store.stat(uri, profile_id="isolated-profile", agent_id="carbon")
        except FlashDriveError as err:
            denied_code = err.code
        assert denied_code == "FLASH_DRIVE_PERMISSION_DENIED"

        # 4. Agent B (astra) in the same trusted profile retrieves & verifies SHA-256 offline.
        astra_out = root / "astra-checkout"
        retrieved = store.get(uri, astra_out, profile_id="dev-local", agent_id="astra", extract=True)
        assert retrieved["sha256Verified"] is True
        assert retrieved["extracted"]["manifestVerified"] is True
        assert (astra_out / "src" / "service.rs").read_text(encoding="utf-8") == "pub fn version() -> u32 { 1 }\n"

        # 5. Explicit share unlocks read-only access for qa-review profile.
        store.share(uri, owner_profile_id="dev-local", grantee_kind="profile", grantee_id="qa-review")
        qa_stat = store.stat(uri, profile_id="qa-review", agent_id="qa-bot")
        assert qa_stat["sha256"] == manifest["sha256"]

        # 6. Verify zero cloud usage.
        usage = store.usage(profile_id="dev-local")
        assert usage["cloudBytesUsed"] == 0
        assert usage["activeArtifactCount"] == 1

        return {
            "scenario": "01-same-machine-local-handoff",
            "mode": "simulated",
            "provider": provider,
            "uri": uri,
            "sha256": manifest["sha256"],
            "profileIsolationDenied": denied_code,
            "sharedProfileAuthorized": True,
            "cloudBytesUsed": usage["cloudBytesUsed"],
        }


def run_cli(rippflow_bin: str) -> dict:
    with tempfile.TemporaryDirectory(prefix="rf-fd-s01-cli-") as tmp:
        root = Path(tmp)
        fd_root = root / "flash-drive"
        build_dir = root / "neon-build"
        (build_dir / "src").mkdir(parents=True)
        (build_dir / "src" / "service.rs").write_text("pub fn version() -> u32 { 1 }\n", encoding="utf-8")

        env_neon = {**os.environ, "RIPPFLOW_FLASH_DRIVE_DIR": str(fd_root), "RIPPFLOW_AGENT_ID": "neon"}
        put_proc = subprocess.run(
            [rippflow_bin, "drive", "put", str(build_dir), "--local", "--package", "--profile", "dev-local", "--json"],
            env=env_neon,
            text=True,
            capture_output=True,
            check=True,
        )
        put_json = json.loads(put_proc.stdout)
        uri = put_json["uri"]
        ensure_transport_credential_free(uri)

        astra_out = root / "astra-checkout"
        env_astra = {**os.environ, "RIPPFLOW_FLASH_DRIVE_DIR": str(fd_root), "RIPPFLOW_AGENT_ID": "astra"}
        subprocess.run(
            [rippflow_bin, "drive", "get", uri, "--profile", "dev-local", "--out", str(astra_out), "--extract", "--json"],
            env=env_astra,
            text=True,
            capture_output=True,
            check=True,
        )
        assert (astra_out / "src" / "service.rs").read_text(encoding="utf-8") == "pub fn version() -> u32 { 1 }\n"
        return {
            "scenario": "01-same-machine-local-handoff",
            "mode": "cli",
            "provider": "local",
            "uri": uri,
            "cloudBytesUsed": 0,
        }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode", choices=("simulated", "cli"), default="simulated")
    parser.add_argument("--rippflow-bin", default=os.environ.get("RIPPFLOW_BIN", "rippflow"))
    args = parser.parse_args()
    result = run_cli(args.rippflow_bin) if args.mode == "cli" else run_simulated()
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
