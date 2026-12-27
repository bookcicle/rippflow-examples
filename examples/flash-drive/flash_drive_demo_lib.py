"""Self-contained Python 3 library implementing Rippflow Flash Drive example contracts.

Matches RF-WH-DRIVE-01 + ADDENDUM A invariants using Python's standard library so every
scenario in `examples/flash-drive/` runs offline with zero external dependencies while
exercising real files, SHA-256 verification, HTTP Range resumption, directory packaging,
safe extraction, and workflow URI preflighting.
"""

from __future__ import annotations

import fnmatch
import hashlib
import io
import json
import os
import posixpath
import re
import secrets
import shutil
import stat
import tarfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any

URI_SCHEMA_VERSION = "flash-drive-uri/v1"
PACKAGE_MANIFEST_ENTRY = "_rippflow_manifest.json"
PACKAGE_MANIFEST_SCHEMA = "flash-drive-package/v1"

# Commercial Phase 1 binary allowances (IEC_BINARY_BYTES) & 12-day temporary retention.
FREE_CLOUD_BYTES = 524_288_000        # 500 MiB
PRO_CLOUD_BYTES = 10_737_418_240      # 10 GiB
RETENTION_DAYS = 12
RETENTION_SECONDS = 1_036_800         # 12 * 86_400

CLOUDFRONT_PRODUCTION_ORIGIN = "https://storage.rippflow.com"
CLOUDFRONT_DEV_ORIGIN = "https://storage.dev.rippflow.com"
CLOUDFRONT_TEST_ORIGIN = "https://storage.test.rippflow.com"

# Default sensitive-material and build/dependency cache exclusions (Section 12).
DEFAULT_SENSITIVE_AND_CACHE_EXCLUDES: tuple[str, ...] = (
    ".env",
    ".env.*",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "*.jks",
    "*.kdbx",
    "id_rsa",
    "id_rsa.*",
    "id_ed25519",
    "id_ed25519.*",
    "id_ecdsa",
    "id_ecdsa.*",
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    "secrets.json",
    "secrets-audit.jsonl",
    "credentials.json",
    "credentials",
    ".npmrc",
    ".netrc",
    ".pypirc",
    ".dockercfg",
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".cache",
    ".gradle",
    ".next",
    ".nuxt",
    ".turbo",
    ".parcel-cache",
    "dist",
    "build",
    ".git",
    ".DS_Store",
)

_FORBIDDEN_URI_MARKERS = (
    "?",
    "#",
    "@",
    "signature=",
    "key-pair-id=",
    "policy=",
    "x-amz-",
    "s3.amazonaws.com",
    "cloudfront.net",
    "token=",
    "bearer ",
)

_SEGMENT_RE = re.compile(r"^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$")
_ARTIFACT_ID_RE = re.compile(r"^fd_[a-z0-9]{16,64}$")
_CLOUD_SCOPE_PREFIXES = ("per_", "prf_", "wh_")
_DIRECT_S3_HOST_RE = re.compile(r"(^|\.)s3([.-][a-z0-9-]+)?\.amazonaws\.com$", re.I)


class FlashDriveError(RuntimeError):
    """Structured Flash Drive error with machine-readable code."""

    def __init__(self, code: str, message: str, *, recoverable: bool = False) -> None:
        super().__init__(f"{code}: {message}")
        self.code = code
        self.message = message
        self.recoverable = recoverable


@dataclass(frozen=True)
class FlashDriveUri:
    version: int
    provider: str       # "local" | "cloud"
    namespace_id: str   # profileId for local; canonical scopeId (per_*, prf_*, wh_*) for cloud
    artifact_id: str    # fd_<16..64 lowercase alnum>

    @property
    def canonical(self) -> str:
        return f"flash://v{self.version}/{self.provider}/{self.namespace_id}/{self.artifact_id}"


def ensure_transport_credential_free(uri: str) -> None:
    lowered = uri.lower()
    for marker in _FORBIDDEN_URI_MARKERS:
        if marker in lowered:
            raise FlashDriveError(
                "FLASH_DRIVE_URI_CONTAINS_TRANSPORT_CREDENTIALS",
                f"URI must be transport-independent and credential-free (matched {marker!r})",
            )


def parse_flash_uri(raw: str) -> FlashDriveUri:
    ensure_transport_credential_free(raw)
    if not raw.startswith("flash://"):
        raise FlashDriveError("FLASH_DRIVE_INVALID_URI", f"expected flash:// scheme: {raw}")
    parts = raw[len("flash://"):].split("/")
    if len(parts) == 4 and parts[0] == "v1":
        _, provider, namespace_id, artifact_id = parts
    elif len(parts) == 3:
        provider, namespace_id, artifact_id = parts
    else:
        raise FlashDriveError("FLASH_DRIVE_INVALID_URI", f"malformed flash:// URI: {raw}")
    if provider not in ("local", "cloud"):
        raise FlashDriveError("FLASH_DRIVE_INVALID_URI", f"unsupported provider {provider!r}")
    if not _SEGMENT_RE.fullmatch(namespace_id):
        raise FlashDriveError("FLASH_DRIVE_INVALID_URI", f"invalid namespace segment {namespace_id!r}")
    if provider == "cloud" and not namespace_id.startswith(_CLOUD_SCOPE_PREFIXES):
        raise FlashDriveError(
            "FLASH_DRIVE_INVALID_SCOPE",
            f"cloud scope must start with per_, prf_, or wh_: {namespace_id!r}",
        )
    if not _ARTIFACT_ID_RE.fullmatch(artifact_id):
        raise FlashDriveError("FLASH_DRIVE_INVALID_URI", f"invalid artifactId {artifact_id!r}")
    return FlashDriveUri(version=1, provider=provider, namespace_id=namespace_id, artifact_id=artifact_id)


def new_artifact_id() -> str:
    return f"fd_{secrets.token_hex(16)}"


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def assert_cloudfront_transfer_url(url: str, *, allowed_loopback_origin: str | None = None) -> None:
    """Enforce CloudFront-only data transfers and fail closed on direct S3 URLs."""
    parsed = urllib.parse.urlparse(url)
    if parsed.scheme == "s3":
        raise FlashDriveError(
            "FLASH_DRIVE_DIRECT_S3_FORBIDDEN",
            "Direct s3:// URIs are forbidden; transfer exclusively through authorized CloudFront endpoints.",
        )
    host = (parsed.hostname or "").lower()
    if _DIRECT_S3_HOST_RE.search(host):
        raise FlashDriveError(
            "FLASH_DRIVE_DIRECT_S3_FORBIDDEN",
            f"Direct Amazon S3 endpoint {host!r} is forbidden; use CloudFront storage.rippflow.com.",
        )
    origin = f"{parsed.scheme}://{parsed.netloc}"
    allowed = {CLOUDFRONT_PRODUCTION_ORIGIN, CLOUDFRONT_DEV_ORIGIN, CLOUDFRONT_TEST_ORIGIN}
    if allowed_loopback_origin:
        allowed.add(allowed_loopback_origin)
    if origin not in allowed:
        raise FlashDriveError(
            "FLASH_DRIVE_UNTRUSTED_ENDPOINT",
            f"Transfer origin {origin!r} is not an authorized CloudFront endpoint.",
        )


def select_provider(
    mode: str,
    *,
    target_wormhole_peer: str | None = None,
    target_machine_is_remote: bool = False,
    require_offline_async_exchange: bool = False,
    cloud_authenticated: bool = False,
) -> str:
    """Mirror RF-WH-DRIVE-01 provider selection rules (LOCAL offline vs CLOUD cross-machine)."""
    if mode == "local":
        return "local"
    if mode == "cloud":
        if not cloud_authenticated:
            raise FlashDriveError(
                "FLASH_DRIVE_CLOUD_UNAUTHENTICATED",
                "Cloud Flash Drive requires an authenticated session.",
                recoverable=True,
            )
        return "cloud"
    if mode != "auto":
        raise FlashDriveError("FLASH_DRIVE_INVALID_MODE", f"unknown mode {mode!r}")

    needs_cloud = bool(target_wormhole_peer) or target_machine_is_remote or require_offline_async_exchange
    if needs_cloud:
        if not cloud_authenticated:
            raise FlashDriveError(
                "FLASH_DRIVE_CLOUD_UNAUTHENTICATED",
                "Cross-machine or offline async handoff requires Cloud Flash Drive authentication.",
                recoverable=True,
            )
        return "cloud"
    return "local"


def should_exclude_rel_path(rel_path: str, patterns: tuple[str, ...] | list[str]) -> bool:
    normalized = rel_path.replace("\\", "/")
    segments = [seg for seg in normalized.split("/") if seg]
    for raw_pat in patterns:
        pat = raw_pat.strip().rstrip("/")
        if not pat:
            continue
        if "/" in pat:
            if fnmatch.fnmatchcase(normalized, pat):
                return True
        else:
            if any(fnmatch.fnmatchcase(seg, pat) for seg in segments):
                return True
    return False


def _validate_archive_member_path(name: str) -> str:
    if not name or name.startswith("/") or name.startswith("\\"):
        raise FlashDriveError("FLASH_DRIVE_UNSAFE_ARCHIVE_PATH", f"absolute path rejected: {name!r}")
    if re.match(r"^[a-zA-Z]:", name) or name.startswith("//"):
        raise FlashDriveError("FLASH_DRIVE_UNSAFE_ARCHIVE_PATH", f"drive or UNC path rejected: {name!r}")
    normalized = posixpath.normpath(name.replace("\\", "/"))
    if normalized in ("", ".", "..") or normalized.startswith("../") or "/../" in f"/{normalized}/":
        raise FlashDriveError("FLASH_DRIVE_UNSAFE_ARCHIVE_PATH", f"path traversal rejected: {name!r}")
    return normalized


def package_directory(
    source_dir: Path,
    out_archive_path: Path,
    *,
    extra_excludes: list[str] | None = None,
    include_defaults: bool = True,
) -> dict[str, Any]:
    """Package a directory into a deterministic tar.gz archive with automatic sensitive/cache exclusions."""
    root = source_dir.resolve()
    if not root.is_dir():
        raise FlashDriveError("FLASH_DRIVE_NOT_A_DIRECTORY", f"{source_dir} is not a directory")
    patterns: list[str] = list(DEFAULT_SENSITIVE_AND_CACHE_EXCLUDES) if include_defaults else []
    if extra_excludes:
        patterns.extend(extra_excludes)

    included_files: list[dict[str, Any]] = []
    excluded_paths: list[str] = []

    out_archive_path.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(out_archive_path, "w:gz") as tf:
        for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
            rel_dir = Path(dirpath).relative_to(root).as_posix()
            # Prune excluded subdirectories before descending.
            kept_dirs: list[str] = []
            for d in sorted(dirnames):
                rel = d if rel_dir == "." else f"{rel_dir}/{d}"
                full = Path(dirpath) / d
                if full.is_symlink() or should_exclude_rel_path(rel, patterns):
                    excluded_paths.append(rel + "/")
                else:
                    kept_dirs.append(d)
            dirnames[:] = kept_dirs

            for fname in sorted(filenames):
                rel = fname if rel_dir == "." else f"{rel_dir}/{fname}"
                full = Path(dirpath) / fname
                if full.is_symlink() or should_exclude_rel_path(rel, patterns):
                    excluded_paths.append(rel)
                    continue
                if not full.is_file():
                    continue
                digest = sha256_file(full)
                size = full.stat().st_size
                mode = stat.S_IMODE(full.stat().st_mode) & 0o777
                info = tarfile.TarInfo(name=rel)
                info.size = size
                info.mode = mode
                with full.open("rb") as fh:
                    tf.addfile(info, fh)
                included_files.append({"path": rel, "bytes": size, "sha256": digest})

        pkg_manifest = {
            "schema": PACKAGE_MANIFEST_SCHEMA,
            "fileCount": len(included_files),
            "totalSourceBytes": sum(item["bytes"] for item in included_files),
            "excludedCount": len(excluded_paths),
            "files": included_files,
        }
        manifest_bytes = json.dumps(pkg_manifest, indent=2, sort_keys=True).encode("utf-8")
        m_info = tarfile.TarInfo(name=PACKAGE_MANIFEST_ENTRY)
        m_info.size = len(manifest_bytes)
        m_info.mode = 0o644
        tf.addfile(m_info, io.BytesIO(manifest_bytes))

    archive_bytes = out_archive_path.stat().st_size
    archive_sha256 = sha256_file(out_archive_path)
    return {
        "archivePath": str(out_archive_path),
        "archiveByteLength": archive_bytes,
        "archiveSha256": archive_sha256,
        "includedFiles": included_files,
        "excludedPaths": sorted(excluded_paths),
        "manifest": pkg_manifest,
    }


def safe_extract_archive(
    archive_path: Path,
    destination_dir: Path,
    *,
    allow_overwrite: bool = False,
    max_files: int = 100_000,
    max_total_bytes: int = 16 * 1024 * 1024 * 1024,
) -> dict[str, Any]:
    """Safely extract a packaged directory archive, failing closed on traversal/symlinks/corruption."""
    destination_dir.mkdir(parents=True, exist_ok=True)
    dest_root = destination_dir.resolve()
    files_extracted = 0
    bytes_extracted = 0
    extracted_digests: dict[str, str] = {}
    manifest_data: dict[str, Any] | None = None

    with tarfile.open(archive_path, "r:*") as tf:
        for member in tf.getmembers():
            if member.issym() or member.islnk():
                raise FlashDriveError(
                    "FLASH_DRIVE_UNSAFE_ARCHIVE_LINK",
                    f"symlink/hardlink member rejected during safe extraction: {member.name!r}",
                )
            if member.isdev() or member.ischr() or member.isblk() or member.isfifo():
                raise FlashDriveError(
                    "FLASH_DRIVE_UNSAFE_ARCHIVE_SPECIAL",
                    f"special device/FIFO member rejected: {member.name!r}",
                )
            safe_rel = _validate_archive_member_path(member.name)
            if member.isdir():
                target_dir = (dest_root / safe_rel).resolve()
                if dest_root != target_dir and dest_root not in target_dir.parents:
                    raise FlashDriveError("FLASH_DRIVE_UNSAFE_ARCHIVE_PATH", f"directory escapes root: {safe_rel}")
                target_dir.mkdir(parents=True, exist_ok=True)
                continue
            if not member.isfile():
                raise FlashDriveError("FLASH_DRIVE_UNSAFE_ARCHIVE_ENTRY", f"unsupported archive entry: {safe_rel}")

            files_extracted += 1
            if files_extracted > max_files:
                raise FlashDriveError("FLASH_DRIVE_ARCHIVE_BOMB", "archive exceeds max_files safety limit")
            bytes_extracted += member.size
            if bytes_extracted > max_total_bytes:
                raise FlashDriveError("FLASH_DRIVE_ARCHIVE_BOMB", "archive exceeds max_total_bytes safety limit")

            extracted_stream = tf.extractfile(member)
            assert extracted_stream is not None
            raw = extracted_stream.read()
            if safe_rel == PACKAGE_MANIFEST_ENTRY:
                manifest_data = json.loads(raw.decode("utf-8"))
                continue

            target = (dest_root / safe_rel).resolve()
            if dest_root not in target.parents:
                raise FlashDriveError("FLASH_DRIVE_UNSAFE_ARCHIVE_PATH", f"file escapes destination: {safe_rel}")
            if target.exists() and not allow_overwrite:
                raise FlashDriveError(
                    "FLASH_DRIVE_OVERWRITE_BLOCKED",
                    f"destination file already exists (pass overwrite=True to replace): {safe_rel}",
                )
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(raw)
            # Strip setuid/setgid/sticky bits and never execute extracted data.
            safe_mode = (member.mode & 0o666) | 0o600
            os.chmod(target, safe_mode)
            extracted_digests[safe_rel] = sha256_bytes(raw)

    manifest_verified = False
    if manifest_data is not None:
        expected = {entry["path"]: entry["sha256"] for entry in manifest_data.get("files", [])}
        if expected != extracted_digests:
            raise FlashDriveError(
                "FLASH_DRIVE_INTEGRITY_MISMATCH",
                "extracted file digests do not match _rippflow_manifest.json",
            )
        manifest_verified = True

    return {
        "destination": str(dest_root),
        "filesExtracted": len(extracted_digests),
        "bytesExtracted": bytes_extracted,
        "manifestVerified": manifest_verified,
        "untrustedData": True,
        "files": sorted(extracted_digests.keys()),
    }


@dataclass
class LocalFlashDriveStore:
    """Offline LOCAL Flash Drive store with profile isolation and zero cloud usage."""

    root: Path
    max_capacity_bytes: int = 2 * 1024 * 1024 * 1024
    default_retention_seconds: int = RETENTION_SECONDS

    def __post_init__(self) -> None:
        (self.root / "blobs").mkdir(parents=True, exist_ok=True)
        (self.root / "manifests").mkdir(parents=True, exist_ok=True)

    def _manifest_path(self, artifact_id: str) -> Path:
        return self.root / "manifests" / f"{artifact_id}.json"

    def _blob_path(self, artifact_id: str) -> Path:
        return self.root / "blobs" / artifact_id

    def put(
        self,
        source: Path,
        *,
        profile_id: str = "default",
        agent_id: str = "agent",
        device_id: str = "local-workstation",
        package_directory_flag: bool = False,
        extra_excludes: list[str] | None = None,
        display_name: str | None = None,
        workflow_name: str | None = None,
        execution_id: str | None = None,
    ) -> dict[str, Any]:
        artifact_id = new_artifact_id()
        blob_path = self._blob_path(artifact_id)
        is_dir = source.is_dir() or package_directory_flag
        excluded_paths: list[str] = []
        if is_dir:
            pkg = package_directory(source, blob_path, extra_excludes=extra_excludes)
            digest = pkg["archiveSha256"]
            byte_len = pkg["archiveByteLength"]
            excluded_paths = pkg["excludedPaths"]
            name = display_name or f"{source.name}.tar.gz"
        else:
            shutil.copyfile(source, blob_path)
            digest = sha256_file(blob_path)
            byte_len = blob_path.stat().st_size
            name = display_name or source.name

        now = int(time.time())
        uri = FlashDriveUri(1, "local", profile_id, artifact_id).canonical
        manifest = {
            "schemaVersion": 1,
            "uri": uri,
            "artifactId": artifact_id,
            "provider": "local",
            "profileId": profile_id,
            "displayName": name,
            "byteLength": byte_len,
            "sha256": digest,
            "isDirectoryPackage": is_dir,
            "excludedPaths": excluded_paths,
            "originatingAgent": agent_id,
            "originatingDevice": device_id,
            "originatingWorkflow": workflow_name,
            "originatingExecution": execution_id,
            "createdAtEpoch": now,
            "expiresAtEpoch": now + self.default_retention_seconds,
            "shares": [],
        }
        self._manifest_path(artifact_id).write_text(json.dumps(manifest, indent=2), encoding="utf-8")
        return manifest

    def _authorize(self, manifest: dict[str, Any], *, profile_id: str, agent_id: str) -> None:
        if manifest["profileId"] == profile_id:
            return
        for grant in manifest.get("shares", []):
            if (grant["kind"] == "profile" and grant["id"] == profile_id) or (
                grant["kind"] == "agent" and grant["id"] == agent_id
            ):
                if "read" in grant.get("actions", []):
                    return
        raise FlashDriveError(
            "FLASH_DRIVE_PERMISSION_DENIED",
            f"profile {profile_id!r} (agent {agent_id!r}) is not authorized for {manifest['uri']}",
        )

    def stat(self, raw_uri: str, *, profile_id: str = "default", agent_id: str = "agent") -> dict[str, Any]:
        parsed = parse_flash_uri(raw_uri)
        if parsed.provider != "local":
            raise FlashDriveError("FLASH_DRIVE_PROVIDER_MISMATCH", f"expected local URI: {raw_uri}")
        mpath = self._manifest_path(parsed.artifact_id)
        if not mpath.is_file():
            raise FlashDriveError("FLASH_DRIVE_ARTIFACT_NOT_FOUND", f"artifact not found: {raw_uri}", recoverable=True)
        manifest = json.loads(mpath.read_text(encoding="utf-8"))
        self._authorize(manifest, profile_id=profile_id, agent_id=agent_id)
        if int(time.time()) >= int(manifest["expiresAtEpoch"]):
            raise FlashDriveError(
                "FLASH_DRIVE_ARTIFACT_EXPIRED",
                f"artifact {parsed.artifact_id} expired at epoch {manifest['expiresAtEpoch']}",
                recoverable=True,
            )
        return manifest

    def share(
        self,
        raw_uri: str,
        *,
        owner_profile_id: str,
        grantee_kind: str,
        grantee_id: str,
        actions: list[str] | None = None,
    ) -> dict[str, Any]:
        manifest = self.stat(raw_uri, profile_id=owner_profile_id, agent_id="owner")
        if manifest["profileId"] != owner_profile_id:
            raise FlashDriveError("FLASH_DRIVE_PERMISSION_DENIED", "only owning profile may share local artifact")
        manifest["shares"].append(
            {"kind": grantee_kind, "id": grantee_id, "actions": actions or ["read", "stat"]}
        )
        self._manifest_path(manifest["artifactId"]).write_text(json.dumps(manifest, indent=2), encoding="utf-8")
        return manifest

    def get(
        self,
        raw_uri: str,
        destination: Path,
        *,
        profile_id: str = "default",
        agent_id: str = "agent",
        extract: bool = True,
        overwrite: bool = False,
    ) -> dict[str, Any]:
        manifest = self.stat(raw_uri, profile_id=profile_id, agent_id=agent_id)
        blob = self._blob_path(manifest["artifactId"])
        actual_sha = sha256_file(blob)
        if actual_sha != manifest["sha256"]:
            raise FlashDriveError("FLASH_DRIVE_INTEGRITY_MISMATCH", "local blob SHA-256 verification failed")
        if manifest["isDirectoryPackage"] and extract:
            extracted = safe_extract_archive(blob, destination, allow_overwrite=overwrite)
            return {"manifest": manifest, "sha256Verified": True, "extracted": extracted}
        if destination.exists() and not overwrite:
            raise FlashDriveError("FLASH_DRIVE_OVERWRITE_BLOCKED", f"{destination} already exists")
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(blob, destination)
        return {"manifest": manifest, "sha256Verified": True, "destination": str(destination)}

    def expire_for_test(self, raw_uri: str) -> None:
        parsed = parse_flash_uri(raw_uri)
        mpath = self._manifest_path(parsed.artifact_id)
        manifest = json.loads(mpath.read_text(encoding="utf-8"))
        manifest["expiresAtEpoch"] = int(time.time()) - 60
        mpath.write_text(json.dumps(manifest, indent=2), encoding="utf-8")

    def usage(self, *, profile_id: str | None = None) -> dict[str, Any]:
        now = int(time.time())
        committed = 0
        count = 0
        for mpath in (self.root / "manifests").glob("*.json"):
            m = json.loads(mpath.read_text(encoding="utf-8"))
            if profile_id and m["profileId"] != profile_id:
                continue
            if now < int(m["expiresAtEpoch"]):
                committed += int(m["byteLength"])
                count += 1
        return {
            "provider": "local",
            "committedBytes": committed,
            "quotaBytes": self.max_capacity_bytes,
            "activeArtifactCount": count,
            "cloudBytesUsed": 0,
            "retentionDays": self.default_retention_seconds // 86_400,
        }


@dataclass
class _CloudState:
    plan: str = "free"
    quota_bytes: int = FREE_CLOUD_BYTES
    pending: dict[str, dict[str, Any]] = field(default_factory=dict)
    blobs: dict[str, bytes] = field(default_factory=dict)
    manifests: dict[str, dict[str, Any]] = field(default_factory=dict)
    lock: threading.Lock = field(default_factory=threading.Lock)


class LoopbackCloudFrontServer:
    """Loopback contract server emulating CloudFront-only `storage.rippflow.com`."""

    def __init__(self, *, plan: str = "free") -> None:
        quota = PRO_CLOUD_BYTES if plan == "pro" else FREE_CLOUD_BYTES
        self.state = _CloudState(plan=plan, quota_bytes=quota)
        self._server: ThreadingHTTPServer | None = None
        self._thread: threading.Thread | None = None
        self.base_url: str = ""

    def __enter__(self) -> LoopbackCloudFrontServer:
        state = self.state
        server_ref: dict[str, str] = {}

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
                return

            def _send_json(self, status: int, body: dict[str, Any]) -> None:
                raw = json.dumps(body).encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def _read_body(self) -> bytes:
                length = int(self.headers.get("Content-Length", "0"))
                return self.rfile.read(length) if length > 0 else b""

            def do_POST(self) -> None:  # noqa: N802
                path = urllib.parse.urlparse(self.path).path
                body = json.loads(self._read_body().decode("utf-8") or "{}")
                if path == "/v1/flash-drive/uploads/initiate":
                    size = int(body["byteLength"])
                    with state.lock:
                        used = sum(int(m["byteLength"]) for m in state.manifests.values())
                        if used + size > state.quota_bytes:
                            self._send_json(413, {"code": "FLASH_DRIVE_QUOTA_EXCEEDED"})
                            return
                        aid = new_artifact_id()
                        scope_id = body["scopeId"]
                        state.pending[aid] = {
                            "artifactId": aid,
                            "scopeId": scope_id,
                            "displayName": body["displayName"],
                            "byteLength": size,
                            "expectedSha256": body["sha256"],
                            "isDirectoryPackage": bool(body.get("isDirectoryPackage", False)),
                            "originatingAgent": body.get("originatingAgent", "agent"),
                            "originatingDevice": body.get("originatingDevice", "device"),
                            "originatingWorkflow": body.get("originatingWorkflow"),
                            "originatingExecution": body.get("originatingExecution"),
                        }
                    upload_url = f"{server_ref['base']}/ul/{aid}?Policy=demo&Signature=demo&Key-Pair-Id=CFDEMO"
                    self._send_json(200, {"artifactId": aid, "uploadUrl": upload_url})
                    return

                if path == "/v1/flash-drive/uploads/complete":
                    aid = body["artifactId"]
                    with state.lock:
                        pend = state.pending.pop(aid, None)
                        blob = state.blobs.get(aid)
                        if pend is None or blob is None:
                            self._send_json(404, {"code": "FLASH_DRIVE_UPLOAD_NOT_FOUND"})
                            return
                        digest = sha256_bytes(blob)
                        if digest != pend["expectedSha256"] or len(blob) != pend["byteLength"]:
                            self._send_json(400, {"code": "FLASH_DRIVE_INTEGRITY_MISMATCH"})
                            return
                        now = int(time.time())
                        uri = FlashDriveUri(1, "cloud", pend["scopeId"], aid).canonical
                        manifest = {
                            "schemaVersion": 1,
                            "uri": uri,
                            "artifactId": aid,
                            "provider": "cloud",
                            "scopeId": pend["scopeId"],
                            "displayName": pend["displayName"],
                            "byteLength": len(blob),
                            "sha256": digest,
                            "isDirectoryPackage": pend["isDirectoryPackage"],
                            "originatingAgent": pend["originatingAgent"],
                            "originatingDevice": pend["originatingDevice"],
                            "originatingWorkflow": pend["originatingWorkflow"],
                            "originatingExecution": pend["originatingExecution"],
                            "storageOrigin": CLOUDFRONT_PRODUCTION_ORIGIN,
                            "retentionDays": RETENTION_DAYS,
                            "retentionSeconds": RETENTION_SECONDS,
                            "createdAtEpoch": now,
                            "expiresAtEpoch": now + RETENTION_SECONDS,
                            "shares": [],
                        }
                        state.manifests[aid] = manifest
                    self._send_json(200, {"artifact": manifest})
                    return

                m_dl = re.fullmatch(r"/v1/flash-drive/artifacts/(fd_[a-z0-9]+)/download-url", path)
                if m_dl:
                    aid = m_dl.group(1)
                    with state.lock:
                        manifest = state.manifests.get(aid)
                    if not manifest:
                        self._send_json(404, {"code": "FLASH_DRIVE_ARTIFACT_NOT_FOUND"})
                        return
                    if int(time.time()) >= int(manifest["expiresAtEpoch"]):
                        self._send_json(410, {"code": "FLASH_DRIVE_ARTIFACT_EXPIRED"})
                        return
                    dl_url = f"{server_ref['base']}/dl/{aid}?Policy=demo&Signature=demo&Key-Pair-Id=CFDEMO"
                    self._send_json(200, {"downloadUrl": dl_url, "artifact": manifest})
                    return

                m_share = re.fullmatch(r"/v1/flash-drive/artifacts/(fd_[a-z0-9]+)/share", path)
                if m_share:
                    aid = m_share.group(1)
                    with state.lock:
                        manifest = state.manifests.get(aid)
                        if not manifest:
                            self._send_json(404, {"code": "FLASH_DRIVE_ARTIFACT_NOT_FOUND"})
                            return
                        manifest["shares"].append(
                            {
                                "kind": body["granteeKind"],
                                "id": body["granteeId"],
                                "actions": body.get("actions", ["read", "stat"]),
                            }
                        )
                    self._send_json(200, {"artifact": manifest})
                    return

                self._send_json(404, {"code": "NOT_FOUND"})

            def do_PUT(self) -> None:  # noqa: N802
                path = urllib.parse.urlparse(self.path).path
                m_ul = re.fullmatch(r"/ul/(fd_[a-z0-9]+)", path)
                if not m_ul:
                    self._send_json(404, {"code": "NOT_FOUND"})
                    return
                aid = m_ul.group(1)
                data = self._read_body()
                with state.lock:
                    state.blobs[aid] = data
                self.send_response(200)
                self.send_header("ETag", f'"{sha256_bytes(data)[:16]}"')
                self.send_header("Content-Length", "0")
                self.end_headers()

            def do_GET(self) -> None:  # noqa: N802
                path = urllib.parse.urlparse(self.path).path
                if path == "/v1/flash-drive/usage":
                    with state.lock:
                        now = int(time.time())
                        active = [m for m in state.manifests.values() if now < int(m["expiresAtEpoch"])]
                        committed = sum(int(m["byteLength"]) for m in active)
                    self._send_json(
                        200,
                        {
                            "provider": "cloud",
                            "plan": state.plan,
                            "unitSystem": "IEC_BINARY_BYTES",
                            "committedBytes": committed,
                            "quotaBytes": state.quota_bytes,
                            "activeArtifactCount": len(active),
                            "retentionDays": RETENTION_DAYS,
                            "retentionSeconds": RETENTION_SECONDS,
                        },
                    )
                    return

                m_stat = re.fullmatch(r"/v1/flash-drive/artifacts/(fd_[a-z0-9]+)", path)
                if m_stat:
                    aid = m_stat.group(1)
                    with state.lock:
                        manifest = state.manifests.get(aid)
                    if not manifest:
                        self._send_json(404, {"code": "FLASH_DRIVE_ARTIFACT_NOT_FOUND"})
                        return
                    if int(time.time()) >= int(manifest["expiresAtEpoch"]):
                        self._send_json(410, {"code": "FLASH_DRIVE_ARTIFACT_EXPIRED"})
                        return
                    self._send_json(200, {"artifact": manifest})
                    return

                m_dl = re.fullmatch(r"/dl/(fd_[a-z0-9]+)", path)
                if m_dl:
                    aid = m_dl.group(1)
                    with state.lock:
                        blob = state.blobs.get(aid)
                    if blob is None:
                        self._send_json(404, {"code": "FLASH_DRIVE_ARTIFACT_NOT_FOUND"})
                        return
                    range_hdr = self.headers.get("Range")
                    if range_hdr and range_hdr.startswith("bytes="):
                        start_s, _, end_s = range_hdr[len("bytes="):].partition("-")
                        start = int(start_s)
                        end = int(end_s) if end_s else len(blob) - 1
                        chunk = blob[start : end + 1]
                        self.send_response(206)
                        self.send_header("Content-Range", f"bytes {start}-{end}/{len(blob)}")
                        self.send_header("Content-Length", str(len(chunk)))
                        self.end_headers()
                        self.wfile.write(chunk)
                        return
                    self.send_response(200)
                    self.send_header("Content-Length", str(len(blob)))
                    self.end_headers()
                    self.wfile.write(blob)
                    return

                self._send_json(404, {"code": "NOT_FOUND"})

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        host, port = self._server.server_address
        self.base_url = f"http://{host}:{port}"
        server_ref["base"] = self.base_url
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        return self

    def expire_for_test(self, raw_uri: str) -> None:
        parsed = parse_flash_uri(raw_uri)
        with self.state.lock:
            self.state.manifests[parsed.artifact_id]["expiresAtEpoch"] = int(time.time()) - 60

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()


class CloudFlashDriveClient:
    """CloudFront-only Cloud Flash Drive client supporting resumable HTTP Range downloads."""

    def __init__(self, endpoint: str) -> None:
        self.endpoint = endpoint.rstrip("/")

    def _json_request(self, method: str, path: str, payload: dict[str, Any] | None = None) -> dict[str, Any]:
        url = f"{self.endpoint}{path}"
        data = json.dumps(payload).encode("utf-8") if payload is not None else None
        req = urllib.request.Request(
            url,
            data=data,
            method=method,
            headers={"Content-Type": "application/json", "Accept": "application/json"},
        )
        try:
            with urllib.request.urlopen(req, timeout=15) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as err:
            raw = err.read().decode("utf-8", errors="replace")
            try:
                body = json.loads(raw)
                code = body.get("code", f"HTTP_{err.code}")
            except json.JSONDecodeError:
                code = f"HTTP_{err.code}"
            raise FlashDriveError(code, f"{method} {path} failed with {err.code}", recoverable=err.code in (404, 410)) from err

    def put(
        self,
        source: Path,
        *,
        scope_id: str,
        agent_id: str = "agent",
        device_id: str = "workstation",
        package_directory_flag: bool = False,
        extra_excludes: list[str] | None = None,
        display_name: str | None = None,
        workflow_name: str | None = None,
        execution_id: str | None = None,
    ) -> dict[str, Any]:
        if not scope_id.startswith(_CLOUD_SCOPE_PREFIXES):
            raise FlashDriveError("FLASH_DRIVE_INVALID_SCOPE", f"invalid cloud scopeId: {scope_id}")

        is_dir = source.is_dir() or package_directory_flag
        tmp_archive: Path | None = None
        try:
            if is_dir:
                tmp_archive = source.parent / f".{source.name}-{secrets.token_hex(4)}.tar.gz"
                pkg = package_directory(source, tmp_archive, extra_excludes=extra_excludes)
                payload_bytes = tmp_archive.read_bytes()
                digest = pkg["archiveSha256"]
                name = display_name or f"{source.name}.tar.gz"
            else:
                payload_bytes = source.read_bytes()
                digest = sha256_bytes(payload_bytes)
                name = display_name or source.name
        finally:
            if tmp_archive is not None and tmp_archive.exists():
                tmp_archive.unlink()

        init = self._json_request(
            "POST",
            "/v1/flash-drive/uploads/initiate",
            {
                "scopeId": scope_id,
                "displayName": name,
                "byteLength": len(payload_bytes),
                "sha256": digest,
                "isDirectoryPackage": is_dir,
                "originatingAgent": agent_id,
                "originatingDevice": device_id,
                "originatingWorkflow": workflow_name,
                "originatingExecution": execution_id,
            },
        )
        upload_url = init["uploadUrl"]
        assert_cloudfront_transfer_url(upload_url, allowed_loopback_origin=self.endpoint)
        put_req = urllib.request.Request(upload_url, data=payload_bytes, method="PUT")
        with urllib.request.urlopen(put_req, timeout=15) as resp:
            if resp.status not in (200, 201):
                raise FlashDriveError("FLASH_DRIVE_UPLOAD_FAILED", f"unexpected status {resp.status}")

        completed = self._json_request("POST", "/v1/flash-drive/uploads/complete", {"artifactId": init["artifactId"]})
        return completed["artifact"]

    def stat(self, raw_uri: str) -> dict[str, Any]:
        parsed = parse_flash_uri(raw_uri)
        if parsed.provider != "cloud":
            raise FlashDriveError("FLASH_DRIVE_PROVIDER_MISMATCH", f"expected cloud URI: {raw_uri}")
        return self._json_request("GET", f"/v1/flash-drive/artifacts/{parsed.artifact_id}")["artifact"]

    def share(self, raw_uri: str, *, grantee_kind: str, grantee_id: str, actions: list[str] | None = None) -> dict[str, Any]:
        parsed = parse_flash_uri(raw_uri)
        return self._json_request(
            "POST",
            f"/v1/flash-drive/artifacts/{parsed.artifact_id}/share",
            {"granteeKind": grantee_kind, "granteeId": grantee_id, "actions": actions or ["read", "stat"]},
        )["artifact"]

    def get(
        self,
        raw_uri: str,
        destination: Path,
        *,
        extract: bool = True,
        resume: bool = False,
        overwrite: bool = False,
    ) -> dict[str, Any]:
        parsed = parse_flash_uri(raw_uri)
        resp = self._json_request("POST", f"/v1/flash-drive/artifacts/{parsed.artifact_id}/download-url", {})
        download_url = resp["downloadUrl"]
        manifest = resp["artifact"]
        assert_cloudfront_transfer_url(download_url, allowed_loopback_origin=self.endpoint)

        resumed_from_byte = 0
        if resume and destination.is_file() and not manifest["isDirectoryPackage"]:
            existing = destination.read_bytes()
            resumed_from_byte = len(existing)
            req = urllib.request.Request(download_url, headers={"Range": f"bytes={resumed_from_byte}-"})
            with urllib.request.urlopen(req, timeout=15) as dl:
                if dl.status != 206:
                    raise FlashDriveError("FLASH_DRIVE_RANGE_UNSUPPORTED", f"expected 206 Partial Content, got {dl.status}")
                raw = existing + dl.read()
        else:
            with urllib.request.urlopen(download_url, timeout=15) as dl:
                raw = dl.read()

        if sha256_bytes(raw) != manifest["sha256"]:
            raise FlashDriveError("FLASH_DRIVE_INTEGRITY_MISMATCH", "downloaded cloud artifact SHA-256 mismatch")

        if manifest["isDirectoryPackage"] and extract:
            tmp_pkg = destination.parent / f".{parsed.artifact_id}.tar.gz"
            try:
                tmp_pkg.parent.mkdir(parents=True, exist_ok=True)
                tmp_pkg.write_bytes(raw)
                extracted = safe_extract_archive(tmp_pkg, destination, allow_overwrite=overwrite)
            finally:
                if tmp_pkg.exists():
                    tmp_pkg.unlink()
            return {"manifest": manifest, "sha256Verified": True, "extracted": extracted, "resumedFromByte": resumed_from_byte}

        if destination.exists() and not overwrite and not resume:
            raise FlashDriveError("FLASH_DRIVE_OVERWRITE_BLOCKED", f"{destination} already exists")
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes(raw)
        return {"manifest": manifest, "sha256Verified": True, "destination": str(destination), "resumedFromByte": resumed_from_byte}

    def usage(self) -> dict[str, Any]:
        return self._json_request("GET", "/v1/flash-drive/usage")


def promote_local_to_cloud(
    local_uri: str,
    *,
    local_store: LocalFlashDriveStore,
    cloud_client: CloudFlashDriveClient,
    profile_id: str,
    scope_id: str,
    confirm_cloud_publish: bool,
) -> dict[str, Any]:
    """Explicitly promote a LOCAL artifact to CLOUD; NEVER silently promote without confirmation."""
    if not confirm_cloud_publish:
        raise FlashDriveError(
            "FLASH_DRIVE_CLOUD_PROMOTION_CONFIRMATION_REQUIRED",
            "Local artifacts are NEVER silently promoted to Cloud; pass confirm_cloud_publish=True (--confirm-cloud-publish).",
        )
    manifest = local_store.stat(local_uri, profile_id=profile_id, agent_id="promoter")
    blob = local_store._blob_path(manifest["artifactId"])
    return cloud_client.put(
        blob,
        scope_id=scope_id,
        agent_id=manifest["originatingAgent"],
        device_id=manifest["originatingDevice"],
        package_directory_flag=False,
        display_name=manifest["displayName"],
        workflow_name=manifest.get("originatingWorkflow"),
        execution_id=manifest.get("originatingExecution"),
    )


def discover_flash_uris(value: Any) -> list[str]:
    """Collect unique flash:// URIs referenced in a workflow JSON state object."""
    found: set[str] = set()

    def walk(node: Any) -> None:
        if isinstance(node, str) and node.strip().startswith("flash://"):
            found.add(node.strip())
        elif isinstance(node, list):
            for item in node:
                walk(item)
        elif isinstance(node, dict):
            for v in node.values():
                walk(v)

    walk(value)
    return sorted(found)


def preflight_workflow_artifact_inputs(
    payload: Any,
    *,
    local_store: LocalFlashDriveStore | None = None,
    cloud_client: CloudFlashDriveClient | None = None,
    profile_id: str = "default",
    agent_id: str = "workflow-runner",
) -> list[dict[str, Any]]:
    """Validate flash:// URIs before phase execution. Returns [] with zero I/O for ordinary workflows."""
    uris = discover_flash_uris(payload)
    if not uris:
        return []
    resolved: list[dict[str, Any]] = []
    for raw in uris:
        parsed = parse_flash_uri(raw)
        if parsed.provider == "local":
            if local_store is None:
                raise FlashDriveError("FLASH_DRIVE_LOCAL_UNAVAILABLE", f"local store unavailable for {raw}", recoverable=True)
            resolved.append(local_store.stat(raw, profile_id=profile_id, agent_id=agent_id))
        else:
            if cloud_client is None:
                raise FlashDriveError("FLASH_DRIVE_CLOUD_UNAVAILABLE", f"cloud client unavailable for {raw}", recoverable=True)
            resolved.append(cloud_client.stat(raw))
    return resolved
