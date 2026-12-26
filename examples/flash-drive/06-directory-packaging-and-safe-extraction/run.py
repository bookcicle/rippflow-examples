#!/usr/bin/env python3
"""Scenario 06: Directory packaging with automatic exclusions & hardened safe extraction."""

from __future__ import annotations

import argparse
import io
import json
import os
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from flash_drive_demo_lib import (  # noqa: E402
    FlashDriveError,
    LocalFlashDriveStore,
    safe_extract_archive,
)


def _create_sample_project(project_dir: Path) -> None:
    """Populate a realistic temporary workspace containing both safe code and excluded secrets/caches."""
    (project_dir / "src").mkdir(parents=True)
    (project_dir / "src" / "main.py").write_text("print('hello flash drive')\n", encoding="utf-8")
    (project_dir / "README.md").write_text("# Sample Project\n", encoding="utf-8")

    # Sensitive material that MUST be excluded automatically (synthetic dummy placeholders only).
    (project_dir / ".env").write_text("DEMO_PLACEHOLDER=never_package\n", encoding="utf-8")
    (project_dir / ".env.local").write_text("LOCAL_FLAG=never_package\n", encoding="utf-8")
    (project_dir / "id_ed25519").write_text("SYNTHETIC_DUMMY_KEY_DO_NOT_PACKAGE\n", encoding="utf-8")
    (project_dir / ".ssh").mkdir()
    (project_dir / ".ssh" / "config").write_text("Host demo\n", encoding="utf-8")
    (project_dir / "secrets.json").write_text('{"synthetic": true}\n', encoding="utf-8")

    # Caches and custom-excluded files that MUST be excluded.
    (project_dir / "node_modules" / "pkg").mkdir(parents=True)
    (project_dir / "node_modules" / "pkg" / "index.js").write_text("module.exports = 1;\n", encoding="utf-8")
    (project_dir / "target" / "debug").mkdir(parents=True)
    (project_dir / "target" / "debug" / "app.bin").write_bytes(b"\x00\x01\x02")
    (project_dir / "__pycache__").mkdir()
    (project_dir / "__pycache__" / "main.cpython-313.pyc").write_bytes(b"cache")
    (project_dir / "debug.log").write_text("verbose trace\n", encoding="utf-8")


def _assert_adversarial_archives_blocked(root: Path) -> dict[str, str]:
    """Verify safe_extract_archive fails closed on traversal, absolute paths, and symlinks."""
    results: dict[str, str] = {}

    # 1. Path traversal archive (../escape.txt)
    traversal_tar = root / "evil-traversal.tar.gz"
    with tarfile.open(traversal_tar, "w:gz") as tf:
        data = b"escaped"
        info = tarfile.TarInfo(name="../escape.txt")
        info.size = len(data)
        tf.addfile(info, io.BytesIO(data))
    try:
        safe_extract_archive(traversal_tar, root / "out-traversal")
    except FlashDriveError as err:
        results["traversalBlocked"] = err.code
    assert results.get("traversalBlocked") == "FLASH_DRIVE_UNSAFE_ARCHIVE_PATH"

    # 2. Absolute path archive (/etc/shadow-demo)
    abs_tar = root / "evil-abs.tar.gz"
    with tarfile.open(abs_tar, "w:gz") as tf:
        data = b"abs"
        info = tarfile.TarInfo(name="/etc/shadow-demo")
        info.size = len(data)
        tf.addfile(info, io.BytesIO(data))
    try:
        safe_extract_archive(abs_tar, root / "out-abs")
    except FlashDriveError as err:
        results["absolutePathBlocked"] = err.code
    assert results.get("absolutePathBlocked") == "FLASH_DRIVE_UNSAFE_ARCHIVE_PATH"

    # 3. Symlink entry archive
    sym_tar = root / "evil-symlink.tar.gz"
    with tarfile.open(sym_tar, "w:gz") as tf:
        info = tarfile.TarInfo(name="link-out")
        info.type = tarfile.SYMTYPE
        info.linkname = "../../sensitive"
        tf.addfile(info)
    try:
        safe_extract_archive(sym_tar, root / "out-symlink")
    except FlashDriveError as err:
        results["symlinkBlocked"] = err.code
    assert results.get("symlinkBlocked") == "FLASH_DRIVE_UNSAFE_ARCHIVE_LINK"

    return results


def run_simulated() -> dict:
    with tempfile.TemporaryDirectory(prefix="rf-fd-s06-") as tmp:
        root = Path(tmp)
        project = root / "sample-project"
        _create_sample_project(project)

        store = LocalFlashDriveStore(root / "flash-drive")
        manifest = store.put(
            project,
            profile_id="dev-local",
            agent_id="packager",
            package_directory_flag=True,
            extra_excludes=["*.log"],
        )

        out_dir = root / "extracted-project"
        extracted = store.get(manifest["uri"], out_dir, profile_id="dev-local", agent_id="consumer", extract=True)
        assert extracted["sha256Verified"] is True
        assert extracted["extracted"]["manifestVerified"] is True
        assert sorted(extracted["extracted"]["files"]) == ["README.md", "src/main.py"]

        for forbidden in (
            ".env",
            ".env.local",
            "id_ed25519",
            ".ssh/config",
            "secrets.json",
            "node_modules/pkg/index.js",
            "target/debug/app.bin",
            "__pycache__/main.cpython-313.pyc",
            "debug.log",
        ):
            assert not (out_dir / forbidden).exists(), f"{forbidden} must be excluded"

        # Second extraction into non-empty destination without overwrite=True must fail closed.
        overwrite_blocked = None
        try:
            store.get(manifest["uri"], out_dir, profile_id="dev-local", agent_id="consumer", extract=True, overwrite=False)
        except FlashDriveError as err:
            overwrite_blocked = err.code
        assert overwrite_blocked == "FLASH_DRIVE_OVERWRITE_BLOCKED"

        adversarial = _assert_adversarial_archives_blocked(root)
        return {
            "scenario": "06-directory-packaging-and-safe-extraction",
            "mode": "simulated",
            "uri": manifest["uri"],
            "includedFiles": extracted["extracted"]["files"],
            "excludedPaths": manifest["excludedPaths"],
            "overwriteBlocked": overwrite_blocked,
            **adversarial,
        }


def run_cli(rippflow_bin: str) -> dict:
    with tempfile.TemporaryDirectory(prefix="rf-fd-s06-cli-") as tmp:
        root = Path(tmp)
        project = root / "sample-project"
        _create_sample_project(project)
        fd_root = root / "flash-drive"
        env = {**os.environ, "RIPPFLOW_FLASH_DRIVE_DIR": str(fd_root), "RIPPFLOW_AGENT_ID": "packager"}

        put_proc = subprocess.run(
            [
                rippflow_bin,
                "drive",
                "put",
                str(project),
                "--local",
                "--package",
                "--exclude",
                "*.log",
                "--profile",
                "dev-local",
                "--json",
            ],
            env=env,
            text=True,
            capture_output=True,
            check=True,
        )
        uri = json.loads(put_proc.stdout)["uri"]
        out_dir = root / "extracted-project"
        subprocess.run(
            [rippflow_bin, "drive", "get", uri, "--profile", "dev-local", "--out", str(out_dir), "--extract", "--json"],
            env=env,
            text=True,
            capture_output=True,
            check=True,
        )
        assert (out_dir / "src" / "main.py").is_file()
        assert not (out_dir / ".env").exists()
        assert not (out_dir / "id_ed25519").exists()
        assert not (out_dir / "node_modules").exists()
        assert not (out_dir / "debug.log").exists()
        return {
            "scenario": "06-directory-packaging-and-safe-extraction",
            "mode": "cli",
            "uri": uri,
            "verifiedExclusions": True,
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
