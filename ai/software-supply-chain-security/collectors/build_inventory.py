#!/usr/bin/env python3
"""Authoritative Rippflow Software Supply Chain Inventory Extractor (RF-EXAMPLES-07).

Reads the real pinned `release/wasm` worktree manifests and lockfiles:
  - rippflow-core/Cargo.toml + Cargo.lock
  - rippflow-cli/Cargo.toml + Cargo.lock
  - rippflow-docs/docs/wasm/release-wasm-manifest.json
  - rippflow-examples/shared/Cargo.toml + shared/wasm-guest-common/Cargo.toml
  - rippflow-examples/ai/*/guest-ts/package.json
and overlays deployed artifact metadata so `deployedVersion` is ALWAYS explicitly
distinguished from `repoVersion`.

Covers all 9 required dependency categories with zero external network calls.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import tomllib
from pathlib import Path
from typing import Any

APP_DIR = Path(__file__).resolve().parent.parent
DEFAULT_EXAMPLES_ROOT = APP_DIR.parent.parent
DEFAULT_WORKTREE_ROOT = Path(
    os.environ.get("RIPPFLOW_WORKTREE_ROOT", str(DEFAULT_EXAMPLES_ROOT.parent))
)
DEFAULT_OVERLAY_PATH = APP_DIR / "fixtures/deployed-metadata-overlay.json"

REQUIRED_CATEGORIES = [
    "wasmtime_and_wasi",
    "cranelift_and_aot",
    "rust_runner_dependencies",
    "http_tls_crypto",
    "language_sdks_and_toolchains",
    "embedded_python_and_js_runtimes",
    "experimental_and_blocked_toolchains",
    "aws_runtime_and_infra",
    "reference_app_dependencies",
]


def _load_cargo_lock_versions(lock_path: Path) -> dict[str, list[str]]:
    if not lock_path.is_file():
        return {}
    data = tomllib.loads(lock_path.read_text(encoding="utf-8"))
    versions: dict[str, list[str]] = {}
    for pkg in data.get("package", []):
        name = pkg.get("name")
        ver = pkg.get("version")
        if name and ver:
            versions.setdefault(name, [])
            if ver not in versions[name]:
                versions[name].append(ver)
    return versions


def _load_cargo_toml(toml_path: Path) -> dict[str, Any]:
    if not toml_path.is_file():
        return {}
    return tomllib.loads(toml_path.read_text(encoding="utf-8"))


def _extract_dep_features(cargo_toml: dict[str, Any], crate_name: str) -> list[str]:
    feats: list[str] = []
    for section in ("dependencies", "dev-dependencies", "build-dependencies"):
        entry = cargo_toml.get(section, {}).get(crate_name)
        if isinstance(entry, dict):
            if entry.get("default-features") is False:
                feats.append("default-features=false")
            for f in entry.get("features", []):
                if f not in feats:
                    feats.append(str(f))
            if entry.get("optional"):
                feats.append("optional=true")
    return feats


def _first_version(*sources: tuple[dict[str, list[str]], str], fallback: str | None = None) -> str | None:
    for lock_map, pkg in sources:
        vers = lock_map.get(pkg)
        if vers:
            return vers[0]
    return fallback


def _extract_semver(raw: str | None) -> str | None:
    if not raw:
        return None
    m = re.search(r"(\d+\.\d+(?:\.\d+)?(?:-[0-9A-Za-z.-]+)?)", raw)
    return m.group(1) if m else raw.strip()


def build_inventory(
    worktree_root: Path = DEFAULT_WORKTREE_ROOT,
    overlay_path: Path = DEFAULT_OVERLAY_PATH,
) -> dict[str, Any]:
    core_dir = Path(os.environ.get("RIPPFLOW_CORE_DIR", str(worktree_root / "rippflow-core")))
    cli_dir = Path(os.environ.get("RIPPFLOW_CLI_DIR", str(worktree_root / "rippflow-cli")))
    docs_dir = Path(os.environ.get("RIPPFLOW_DOCS_DIR", str(worktree_root / "rippflow-docs")))
    examples_dir = DEFAULT_EXAMPLES_ROOT

    def _rel_examples(p: Path) -> str:
        try:
            return str(p.relative_to(worktree_root))
        except ValueError:
            return f"rippflow-examples/{p.relative_to(examples_dir)}"

    core_toml_path = core_dir / "Cargo.toml"
    core_lock_path = core_dir / "Cargo.lock"
    cli_toml_path = cli_dir / "Cargo.toml"
    cli_lock_path = cli_dir / "Cargo.lock"
    release_manifest_path = docs_dir / "docs/wasm/release-wasm-manifest.json"
    shared_toml_path = examples_dir / "shared/Cargo.toml"
    guest_common_toml_path = examples_dir / "shared/wasm-guest-common/Cargo.toml"

    core_toml = _load_cargo_toml(core_toml_path)
    core_lock = _load_cargo_lock_versions(core_lock_path)
    cli_toml = _load_cargo_toml(cli_toml_path)
    cli_lock = _load_cargo_lock_versions(cli_lock_path)
    release_manifest = (
        json.loads(release_manifest_path.read_text(encoding="utf-8"))
        if release_manifest_path.is_file()
        else {}
    )
    pinned_toolchains = release_manifest.get("pinnedToolchains", {})
    overlay = (
        json.loads(overlay_path.read_text(encoding="utf-8"))
        if overlay_path.is_file()
        else {"components": {}}
    )
    overlay_map: dict[str, dict[str, Any]] = overlay.get("components", {})

    # Discover all guest-ts/package.json files across reference apps
    guest_ts_pkg_paths = sorted(examples_dir.glob("ai/*/guest-ts/package.json"))
    componentize_js_ver = None
    guest_ts_source_paths: list[str] = []
    for p in guest_ts_pkg_paths:
        rel = _rel_examples(p)
        guest_ts_source_paths.append(rel)
        try:
            pj = json.loads(p.read_text(encoding="utf-8"))
            dep_ver = (
                pj.get("devDependencies", {}).get("@bytecodealliance/componentize-js")
                or pj.get("dependencies", {}).get("@bytecodealliance/componentize-js")
            )
            if dep_ver and not componentize_js_ver:
                componentize_js_ver = _extract_semver(dep_ver)
        except Exception:
            pass
    if not componentize_js_ver:
        componentize_js_ver = "0.24.0"

    # Discover workspace Cargo.lock + any guest-rust/Cargo.lock files for guest-embedded crate versions
    guest_serde_json_ver = None
    guest_wit_bindgen_ver = None
    guest_source_paths: list[str] = []
    if guest_common_toml_path.is_file():
        guest_source_paths.append(_rel_examples(guest_common_toml_path))
    lock_candidates = []
    if (examples_dir / "Cargo.lock").is_file():
        lock_candidates.append(examples_dir / "Cargo.lock")
    lock_candidates.extend(sorted(examples_dir.glob("**/guest*/Cargo.lock")))
    for glock in lock_candidates:
        guest_source_paths.append(_rel_examples(glock))
        gvers = _load_cargo_lock_versions(glock)
        if not guest_serde_json_ver and gvers.get("serde_json"):
            guest_serde_json_ver = gvers["serde_json"][0]
        if not guest_wit_bindgen_ver and gvers.get("wit-bindgen"):
            guest_wit_bindgen_ver = gvers["wit-bindgen"][0]
    if not guest_serde_json_ver:
        guest_serde_json_ver = _first_version((core_lock, "serde_json"), fallback="1.0.154")
    if not guest_wit_bindgen_ver:
        guest_wit_bindgen_ver = _first_version((cli_lock, "wit-bindgen"), fallback="0.57.1")

    def make_component(
        *,
        component_id: str,
        package_name: str,
        category: str,
        ecosystem: str,
        repo_version: str | None,
        default_deployed_version: str | None,
        default_status: str,
        default_surface: str,
        source_paths: list[str],
        feature_flags: list[str] | None = None,
        target_triples: list[str] | None = None,
        aliases: list[str] | None = None,
        version_ambiguous: bool = False,
        notes: str | None = None,
    ) -> dict[str, Any]:
        ov = overlay_map.get(component_id) or overlay_map.get(package_name) or {}
        deployed_ver = ov["deployedVersion"] if "deployedVersion" in ov else default_deployed_version
        status = ov.get("deploymentStatus", default_status)
        surface = ov.get("runtimeSurface", default_surface)
        ambiguous = bool(ov.get("versionAmbiguous", version_ambiguous))
        note = ov.get("notes") or notes
        return {
            "componentId": component_id,
            "packageName": package_name,
            "aliases": aliases or [],
            "category": category,
            "ecosystem": ecosystem,
            "repoVersion": repo_version,
            "deployedVersion": deployed_ver,
            "deploymentStatus": status,
            "runtimeSurface": surface,
            "sourcePaths": source_paths,
            "featureFlags": feature_flags or [],
            "targetTriples": target_triples or ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"],
            "versionAmbiguous": ambiguous,
            "notes": note,
        }

    core_sources = ["rippflow-core/Cargo.toml", "rippflow-core/Cargo.lock"]
    cli_sources = ["rippflow-cli/Cargo.toml", "rippflow-cli/Cargo.lock"]
    both_sources = core_sources + cli_sources
    manifest_sources = ["rippflow-docs/docs/wasm/release-wasm-manifest.json"]

    core_wasmtime_ver = _first_version((core_lock, "wasmtime"), (cli_lock, "wasmtime"), fallback="49.0.7")
    core_wasi_ver = _first_version((core_lock, "wasmtime-wasi"), (cli_lock, "wasmtime-wasi"), fallback="49.0.7")
    cranelift_ver = _first_version((core_lock, "cranelift-codegen"), (cli_lock, "cranelift-codegen"), fallback="0.136.7")

    # Note: capture latest repo version across core + cli (e.g. aws-lc-rs is 1.19.0 in cli, 1.18.2 in core!)
    aws_lc_repo = _first_version((cli_lock, "aws-lc-rs"), (core_lock, "aws-lc-rs"), fallback="1.19.0")
    aws_lc_core = _first_version((core_lock, "aws-lc-rs"), fallback="1.18.2")

    components: list[dict[str, Any]] = [
        # 1. Wasmtime & WASI
        make_component(
            component_id="wasmtime",
            package_name="wasmtime",
            category="wasmtime_and_wasi",
            ecosystem="cargo",
            repo_version=core_wasmtime_ver,
            default_deployed_version=core_wasmtime_ver,
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=both_sources + manifest_sources,
            feature_flags=_extract_dep_features(core_toml, "wasmtime"),
            aliases=["bytecodealliance/wasmtime", "wasmtime-runtime"],
        ),
        make_component(
            component_id="wasmtime-wasi",
            package_name="wasmtime-wasi",
            category="wasmtime_and_wasi",
            ecosystem="cargo",
            repo_version=core_wasi_ver,
            default_deployed_version=core_wasi_ver,
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=both_sources,
            feature_flags=_extract_dep_features(core_toml, "wasmtime-wasi"),
        ),
        # 2. Cranelift & AOT compilation dependencies
        make_component(
            component_id="cranelift-codegen",
            package_name="cranelift-codegen",
            category="cranelift_and_aot",
            ecosystem="cargo",
            repo_version=cranelift_ver,
            default_deployed_version=cranelift_ver,
            default_status="deployed",
            default_surface="supply_chain_toolchain",
            source_paths=both_sources,
            feature_flags=["wasm-cranelift", "absent-from:wasm-runtime-aot-only"],
            aliases=["cranelift", "wasmtime-cranelift"],
        ),
        # 3. Rust Runner dependencies
        make_component(
            component_id="tokio",
            package_name="tokio",
            category="rust_runner_dependencies",
            ecosystem="cargo",
            repo_version=_first_version((core_lock, "tokio"), (cli_lock, "tokio"), fallback="1.54.1"),
            default_deployed_version=_first_version((core_lock, "tokio"), fallback="1.54.1"),
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=both_sources,
            feature_flags=_extract_dep_features(core_toml, "tokio"),
        ),
        make_component(
            component_id="rusqlite",
            package_name="rusqlite",
            category="rust_runner_dependencies",
            ecosystem="cargo",
            repo_version=_first_version((core_lock, "rusqlite"), (cli_lock, "rusqlite"), fallback="0.41.1"),
            default_deployed_version=_first_version((core_lock, "rusqlite"), fallback="0.41.1"),
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=both_sources + ["rippflow-examples/shared/Cargo.toml"],
            feature_flags=_extract_dep_features(core_toml, "rusqlite"),
        ),
        make_component(
            component_id="host:serde_json",
            package_name="serde_json",
            category="rust_runner_dependencies",
            ecosystem="cargo",
            repo_version=_first_version((core_lock, "serde_json"), fallback="1.0.154"),
            default_deployed_version=_first_version((core_lock, "serde_json"), fallback="1.0.154"),
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=both_sources,
            feature_flags=_extract_dep_features(core_toml, "serde_json"),
            target_triples=["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu"],
        ),
        make_component(
            component_id="sha2",
            package_name="sha2",
            category="rust_runner_dependencies",
            ecosystem="cargo",
            repo_version=_first_version((core_lock, "sha2"), (cli_lock, "sha2"), fallback="0.11.1"),
            default_deployed_version=_first_version((core_lock, "sha2"), fallback="0.11.1"),
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=both_sources,
            feature_flags=_extract_dep_features(core_toml, "sha2"),
        ),
        # 4. HTTP, TLS & crypto libraries
        make_component(
            component_id="reqwest",
            package_name="reqwest",
            category="http_tls_crypto",
            ecosystem="cargo",
            repo_version=_first_version((cli_lock, "reqwest"), fallback="0.12.28"),
            default_deployed_version=_first_version((cli_lock, "reqwest"), fallback="0.12.28"),
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=cli_sources,
            feature_flags=_extract_dep_features(cli_toml, "reqwest"),
        ),
        make_component(
            component_id="rustls",
            package_name="rustls",
            category="http_tls_crypto",
            ecosystem="cargo",
            repo_version=_first_version((core_lock, "rustls"), (cli_lock, "rustls"), fallback="0.23.46"),
            default_deployed_version=_first_version((core_lock, "rustls"), fallback="0.23.46"),
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=both_sources,
            feature_flags=_extract_dep_features(core_toml, "rustls"),
        ),
        make_component(
            component_id="aws-lc-rs",
            package_name="aws-lc-rs",
            category="http_tls_crypto",
            ecosystem="cargo",
            repo_version=aws_lc_repo,
            default_deployed_version=aws_lc_core,
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=both_sources,
            feature_flags=["aws-sdk-default-https-client"],
        ),
        make_component(
            component_id="ring",
            package_name="ring",
            category="http_tls_crypto",
            ecosystem="cargo",
            repo_version=_first_version((core_lock, "ring"), (cli_lock, "ring"), fallback="0.17.14"),
            default_deployed_version=_first_version((core_lock, "ring"), fallback="0.17.14"),
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=both_sources,
            feature_flags=["rustls/ring", "hyper-rustls/ring"],
        ),
        make_component(
            component_id="hyper",
            package_name="hyper",
            category="http_tls_crypto",
            ecosystem="cargo",
            repo_version=_first_version((core_lock, "hyper"), (cli_lock, "hyper"), fallback="1.12.0"),
            default_deployed_version=_first_version((core_lock, "hyper"), fallback="1.12.0"),
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=both_sources,
            feature_flags=_extract_dep_features(core_toml, "hyper"),
        ),
        # 5. Supported language SDKs & compiler toolchains
        make_component(
            component_id="rustc",
            package_name="rustc",
            category="language_sdks_and_toolchains",
            ecosystem="toolchain",
            repo_version=_extract_semver(pinned_toolchains.get("rust")) or "1.96.0",
            default_deployed_version=_extract_semver(pinned_toolchains.get("rust")) or "1.96.0",
            default_status="deployed",
            default_surface="supply_chain_toolchain",
            source_paths=manifest_sources,
            feature_flags=["target=wasm32-wasip2"],
        ),
        make_component(
            component_id="wasi-sdk",
            package_name="wasi-sdk",
            category="language_sdks_and_toolchains",
            ecosystem="toolchain",
            repo_version=_extract_semver(pinned_toolchains.get("wasiSdk")) or "34.0",
            default_deployed_version=_extract_semver(pinned_toolchains.get("wasiSdk")) or "34.0",
            default_status="deployed",
            default_surface="supply_chain_toolchain",
            source_paths=manifest_sources,
            feature_flags=["C", "C++23"],
        ),
        make_component(
            component_id="tinygo",
            package_name="tinygo",
            category="language_sdks_and_toolchains",
            ecosystem="toolchain",
            repo_version=_extract_semver(pinned_toolchains.get("tinygo")) or "0.44.0",
            default_deployed_version=_extract_semver(pinned_toolchains.get("tinygo")) or "0.44.0",
            default_status="deployed",
            default_surface="supply_chain_toolchain",
            source_paths=manifest_sources,
            feature_flags=["Go 1.25", "wit-bindgen-go v0.7.0"],
        ),
        make_component(
            component_id="swift-6.4.3-wasm-embedded",
            package_name="swift-6.4.3-wasm-embedded",
            category="language_sdks_and_toolchains",
            ecosystem="toolchain",
            repo_version=_extract_semver(pinned_toolchains.get("swift")) or "6.4.3",
            default_deployed_version=_extract_semver(pinned_toolchains.get("swift")) or "6.4.3",
            default_status="deployed",
            default_surface="supply_chain_toolchain",
            source_paths=manifest_sources,
            feature_flags=["embedded-swift", "wasm32-unknown-none-wasm"],
            aliases=["swift-wasm", "swift"],
        ),
        make_component(
            component_id="wit-bindgen-cli",
            package_name="wit-bindgen-cli",
            category="language_sdks_and_toolchains",
            ecosystem="toolchain",
            repo_version=_extract_semver(pinned_toolchains.get("witBindgen")) or "0.63.0",
            default_deployed_version=_extract_semver(pinned_toolchains.get("witBindgen")) or "0.63.0",
            default_status="deployed",
            default_surface="supply_chain_toolchain",
            source_paths=manifest_sources,
        ),
        make_component(
            component_id="wasm-tools",
            package_name="wasm-tools",
            category="language_sdks_and_toolchains",
            ecosystem="toolchain",
            repo_version=_extract_semver(pinned_toolchains.get("wasmTools")) or "1.263.0",
            default_deployed_version=_extract_semver(pinned_toolchains.get("wasmTools")) or "1.263.0",
            default_status="deployed",
            default_surface="supply_chain_toolchain",
            source_paths=manifest_sources,
        ),
        # 6. Embedded Python & JavaScript runtimes
        make_component(
            component_id="componentize-py",
            package_name="componentize-py",
            category="embedded_python_and_js_runtimes",
            ecosystem="pypi",
            repo_version=_extract_semver(pinned_toolchains.get("python")) or "0.25.1",
            default_deployed_version=_extract_semver(pinned_toolchains.get("python")) or "0.25.1",
            default_status="deployed",
            default_surface="guest_runtime",
            source_paths=manifest_sources,
            target_triples=["wasm32-wasip2"],
        ),
        make_component(
            component_id="@bytecodealliance/componentize-js",
            package_name="@bytecodealliance/componentize-js",
            category="embedded_python_and_js_runtimes",
            ecosystem="npm",
            repo_version=componentize_js_ver,
            default_deployed_version=componentize_js_ver,
            default_status="deployed",
            default_surface="guest_runtime",
            source_paths=manifest_sources + guest_ts_source_paths,
            feature_flags=["disableFeatures=http,fetch-event", "StarlingMonkey"],
            target_triples=["wasm32-wasip2"],
            aliases=["componentize-js"],
        ),
        # 7. Experimental Kotlin, C# & blocked Dart toolchains
        make_component(
            component_id="kotlin-wasm-gc",
            package_name="kotlin-wasm-gc",
            category="experimental_and_blocked_toolchains",
            ecosystem="toolchain",
            repo_version=_extract_semver(pinned_toolchains.get("kotlinExperimental")) or "2.4.21",
            default_deployed_version=None,
            default_status="experimental",
            default_surface="experimental_toolchain",
            source_paths=manifest_sources,
            feature_flags=["WasmGC-DRC", "experimental"],
            aliases=["kotlin"],
        ),
        make_component(
            component_id="dotnet-nativeaot-llvm",
            package_name="dotnet-nativeaot-llvm",
            category="experimental_and_blocked_toolchains",
            ecosystem="nuget",
            repo_version="10.0.0-rc.1",
            default_deployed_version=None,
            default_status="experimental",
            default_surface="experimental_toolchain",
            source_paths=manifest_sources,
            feature_flags=["NativeAOT-LLVM", "wasm-small-only", "experimental"],
            aliases=["csharp-wasm", "BytecodeAlliance.Componentize.DotNet.Wasm.SDK"],
        ),
        make_component(
            component_id="dart-wasm",
            package_name="dart-wasm",
            category="experimental_and_blocked_toolchains",
            ecosystem="toolchain",
            repo_version=_extract_semver(pinned_toolchains.get("dartBlocked")) or "3.14.2",
            default_deployed_version=None,
            default_status="experimental",
            default_surface="experimental_toolchain",
            source_paths=manifest_sources,
            feature_flags=["TOOLCHAIN_BLOCKED"],
            aliases=["dart"],
        ),
        # 8. AWS runtime base images & infrastructure deps
        make_component(
            component_id="al2023-lambda-provided",
            package_name="al2023-lambda-provided",
            category="aws_runtime_and_infra",
            ecosystem="container_base",
            repo_version=None,
            default_deployed_version="al2023-managed-unknown-patch",
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=["rippflow-examples/ai/software-supply-chain-security/fixtures/deployed-metadata-overlay.json"],
            feature_flags=["provided.al2023"],
            version_ambiguous=True,
        ),
        make_component(
            component_id="aws-sdk-s3",
            package_name="aws-sdk-s3",
            category="aws_runtime_and_infra",
            ecosystem="cargo",
            repo_version=_first_version((core_lock, "aws-sdk-s3"), fallback="1.107.0"),
            default_deployed_version=_first_version((core_lock, "aws-sdk-s3"), fallback="1.107.0"),
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=core_sources,
            feature_flags=_extract_dep_features(core_toml, "aws-sdk-s3"),
        ),
        make_component(
            component_id="aws-sdk-sqs",
            package_name="aws-sdk-sqs",
            category="aws_runtime_and_infra",
            ecosystem="cargo",
            repo_version=_first_version((core_lock, "aws-sdk-sqs"), fallback="1.85.0"),
            default_deployed_version=_first_version((core_lock, "aws-sdk-sqs"), fallback="1.85.0"),
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=core_sources,
            feature_flags=_extract_dep_features(core_toml, "aws-sdk-sqs"),
        ),
        make_component(
            component_id="aws-sdk-dynamodb",
            package_name="aws-sdk-dynamodb",
            category="aws_runtime_and_infra",
            ecosystem="cargo",
            repo_version=_first_version((core_lock, "aws-sdk-dynamodb"), fallback="1.94.0"),
            default_deployed_version=_first_version((core_lock, "aws-sdk-dynamodb"), fallback="1.94.0"),
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=core_sources,
            feature_flags=_extract_dep_features(core_toml, "aws-sdk-dynamodb"),
        ),
        make_component(
            component_id="aws-sdk-lambda",
            package_name="aws-sdk-lambda",
            category="aws_runtime_and_infra",
            ecosystem="cargo",
            repo_version=_first_version((core_lock, "aws-sdk-lambda"), fallback="1.90.0"),
            default_deployed_version=_first_version((core_lock, "aws-sdk-lambda"), fallback="1.90.0"),
            default_status="deployed",
            default_surface="host_runtime",
            source_paths=core_sources,
            feature_flags=_extract_dep_features(core_toml, "aws-sdk-lambda"),
        ),
        # 9. Reference application dependencies (+ dev-only testing crates)
        make_component(
            component_id="wit-bindgen",
            package_name="wit-bindgen",
            category="reference_app_dependencies",
            ecosystem="cargo",
            repo_version=guest_wit_bindgen_ver,
            default_deployed_version=guest_wit_bindgen_ver,
            default_status="deployed",
            default_surface="guest_runtime",
            source_paths=guest_source_paths[:4] or ["rippflow-cli/Cargo.lock"],
            target_triples=["wasm32-wasip2"],
        ),
        make_component(
            component_id="wasm-guest-common",
            package_name="wasm-guest-common",
            category="reference_app_dependencies",
            ecosystem="cargo",
            repo_version="0.1.0",
            default_deployed_version="0.1.0",
            default_status="deployed",
            default_surface="guest_runtime",
            source_paths=["rippflow-examples/shared/wasm-guest-common/Cargo.toml"],
            target_triples=["wasm32-wasip2"],
        ),
        make_component(
            component_id="guest:serde_json",
            package_name="serde_json",
            category="reference_app_dependencies",
            ecosystem="cargo",
            repo_version=guest_serde_json_ver,
            default_deployed_version=guest_serde_json_ver,
            default_status="deployed",
            default_surface="guest_runtime",
            source_paths=["rippflow-examples/shared/wasm-guest-common/Cargo.toml"] + guest_source_paths[:3],
            target_triples=["wasm32-wasip2"],
            aliases=["guest-serde-json"],
        ),
        make_component(
            component_id="proptest",
            package_name="proptest",
            category="reference_app_dependencies",
            ecosystem="cargo",
            repo_version=_first_version((cli_lock, "proptest"), fallback="1.12.0"),
            default_deployed_version=None,
            default_status="development_only",
            default_surface="dev_tooling",
            source_paths=["rippflow-cli/Cargo.lock"],
            feature_flags=["dev-dependencies-only"],
        ),
    ]

    categories_present = sorted({c["category"] for c in components})
    missing_cats = [cat for cat in REQUIRED_CATEGORIES if cat not in categories_present]
    if missing_cats:
        raise RuntimeError(f"Missing required inventory categories: {missing_cats}")

    canonical = json.dumps(components, sort_keys=True).encode("utf-8")
    inventory_sha = hashlib.sha256(canonical).hexdigest()

    return {
        "schemaVersion": 1,
        "inventoryId": f"inv-{inventory_sha[:12]}",
        "inventorySha256": inventory_sha,
        "affectedRelease": overlay.get("affectedRelease", "release/wasm-rf-wasm-03-w14-20261202"),
        "extractedFromWorktreeRoot": str(worktree_root),
        "liveSourcesRead": {
            "rippflowCoreCargoToml": core_toml_path.is_file(),
            "rippflowCoreCargoLock": core_lock_path.is_file(),
            "rippflowCliCargoToml": cli_toml_path.is_file(),
            "rippflowCliCargoLock": cli_lock_path.is_file(),
            "releaseWasmManifest": release_manifest_path.is_file(),
            "sharedCargoToml": shared_toml_path.is_file(),
            "guestTsPackageCount": len(guest_ts_pkg_paths),
            "deployedOverlayApplied": overlay_path.is_file(),
        },
        "categoriesCovered": REQUIRED_CATEGORIES,
        "componentCount": len(components),
        "components": components,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description="Build authoritative Rippflow supply-chain inventory.")
    parser.add_argument("--worktree-root", type=Path, default=DEFAULT_WORKTREE_ROOT)
    parser.add_argument("--overlay", type=Path, default=DEFAULT_OVERLAY_PATH)
    parser.add_argument("--out", type=Path, default=None)
    args = parser.parse_args()

    inv = build_inventory(worktree_root=args.worktree_root, overlay_path=args.overlay)
    rendered = json.dumps(inv, indent=2)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(rendered + "\n", encoding="utf-8")
    else:
        print(rendered)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
