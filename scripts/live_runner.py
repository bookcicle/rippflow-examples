#!/usr/bin/env python3
"""
Unified Mock-Baseline & Explicit External-Worker Live-LLM Runner for Rippflow WASM Reference Apps.

Architectural Contract:
- Model mode (`mock` default vs explicit `live`), provider/model (`bedrock` | `gemini` | `openai`),
  and execution target (`local` | `edge` | `cloud`) are independent configuration axes.
- Switching mode, provider/model, or destination changes ONLY deployment bindings (`handlers.json`
  vs `handlers.local-live.json` + `RF_LLM_WORKER_URL`), NEVER the workflow (`workflow.yaml`) or WASM guests.
- All 5 AI reference apps execute their ONE canonical `workflow.yaml` declaring logical
  `type: async_tool`, `tool: llm_inference`, `service: llm_inference`.
- Default mode is strictly `mock`: credentials in the shell CANNOT activate live inference; mock
  workers run with provider credentials stripped from their child environment.
- Live mode (`--mode live`) requires explicit `--provider`, explicit `--model` (plus distinct
  `--reviewer-provider`/`--reviewer-model` for `software-supply-chain-security`), and positive
  hard limits (`--max-requests`, `--max-input-tokens`, `--max-output-tokens`) plus an estimated
  spend guardrail (`--estimated-spend-guardrail-usd`, alias `--max-spend-usd`).
- Fails closed BEFORE executing any workflow or issuing any network call on invalid args,
  missing credentials, unreachable external worker, or unsupported target capabilities.
- Never falls back silently from live to mock; never prints or writes secrets, API keys,
  Authorization headers, AWS session tokens, AWS account IDs, or `rfacb_v1_*` callback tokens.
"""

from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import http.client
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.parse
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
SHARED_RELEASE = REPO_ROOT / "shared" / "target" / "release"
MERIDIAN_GEN_BIN = SHARED_RELEASE / "meridian-gen"
RF_BROKER_BIN = SHARED_RELEASE / "rf-broker"
RF_LLM_WORKER_BIN = SHARED_RELEASE / "rf-llm-worker"
RF_CERT_HARNESS_BIN = SHARED_RELEASE / "rf-cert-harness"

APPLICABLE_AI_APPS = {
    "model-evaluation": REPO_ROOT / "ai" / "model-evaluation",
    "software-engineering-agent": REPO_ROOT / "ai" / "software-engineering-agent",
    "insurance-claims": REPO_ROOT / "ai" / "insurance-claims",
    "equipment-diagnostics": REPO_ROOT / "ai" / "equipment-diagnostics",
    "software-supply-chain-security": REPO_ROOT / "ai" / "software-supply-chain-security",
}

DETERMINISTIC_APPS = {
    "million-file-processing": REPO_ROOT / "deterministic" / "million-file-processing",
    "enterprise-etl": REPO_ROOT / "deterministic" / "enterprise-etl",
}

LIVE_PROVIDERS = ("bedrock", "gemini", "openai")

SECRET_KEY_PATTERN = re.compile(
    r"(sk-[A-Za-z0-9_\-]{12,}|AIza[0-9A-Za-z_\-]{20,}|AKIA[0-9A-Z]{16}|ASIA[0-9A-Z]{16}|rfacb_v1_[A-Za-z0-9_\-\.]+)",
    re.ASCII,
)
AWS_ACCOUNT_ARN_PATTERN = re.compile(r"arn:aws[a-z\-]*:[a-z0-9\-]+:[a-z0-9\-]*:\d{12}:", re.ASCII)


def sanitize_text(text: str) -> str:
    redacted = SECRET_KEY_PATTERN.sub("[REDACTED]", text)
    redacted = AWS_ACCOUNT_ARN_PATTERN.sub("arn:aws:[REDACTED_ACCOUNT]:", redacted)
    return redacted


def sanitize_obj(value: Any) -> Any:
    if isinstance(value, str):
        return sanitize_text(value)
    if isinstance(value, list):
        return [sanitize_obj(v) for v in value]
    if isinstance(value, dict):
        out: dict[str, Any] = {}
        for k, v in value.items():
            kl = str(k).lower()
            if not isinstance(v, (bool, int, float)) and v is not None and any(
                s in kl
                for s in (
                    "apikey",
                    "api_key",
                    "secret",
                    "sessiontoken",
                    "session_token",
                    "authorization",
                    "callbacktoken",
                    "callback_token",
                )
            ):
                out[k] = "[REDACTED]"
            else:
                out[k] = sanitize_obj(v)
        return out
    return value


def find_rippflow() -> Path:
    env_bin = os.environ.get("RIPPFLOW_BIN")
    if env_bin and Path(env_bin).is_file():
        return Path(env_bin)
    candidate = REPO_ROOT.parent / "rippflow-cli" / "target" / "release" / "rippflow"
    if candidate.is_file():
        return candidate
    sibling = REPO_ROOT.parent.parent / "rf-examples-01" / "rippflow-cli" / "target" / "release" / "rippflow"
    if sibling.is_file():
        return sibling
    found = shutil.which("rippflow")
    if found:
        return Path(found)
    raise SystemExit(
        "ERROR: rippflow binary not found. Set RIPPFLOW_BIN or build release/wasm CLI."
    )


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def collect_app_digests(app_dir: Path) -> dict[str, str]:
    digests: dict[str, str] = {}
    hfile = app_dir / "handlers.json"
    if hfile.is_file():
        data = json.loads(hfile.read_text(encoding="utf-8"))
        for svc, spec in sorted(data.get("handlers", {}).items()):
            if "wasm" in spec:
                wpath = (app_dir / spec["wasm"]).resolve()
                if wpath.is_file():
                    digests[f"{svc}:{spec['wasm']}"] = sha256_file(wpath)
    return digests


def http_json(
    method: str,
    url: str,
    body: dict[str, Any] | None = None,
    timeout: float = 10.0,
) -> tuple[int, dict[str, Any]]:
    parsed = urllib.parse.urlparse(url)
    host = parsed.hostname or "127.0.0.1"
    port = parsed.port or (443 if parsed.scheme == "https" else 80)
    target = parsed.path + (f"?{parsed.query}" if parsed.query else "")
    payload = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {"Accept": "application/json", "Connection": "close"}
    if payload is not None:
        headers["Content-Type"] = "application/json"
        headers["Content-Length"] = str(len(payload))
    conn_cls = (
        http.client.HTTPSConnection if parsed.scheme == "https" else http.client.HTTPConnection
    )
    conn = conn_cls(host, port, timeout=timeout)
    try:
        conn.request(method, target, body=payload, headers=headers)
        resp = conn.getresponse()
        raw = resp.read().decode("utf-8", errors="replace")
        return resp.status, (json.loads(raw) if raw.strip() else {})
    finally:
        conn.close()


def parse_last_json_object(text: str) -> dict[str, Any]:
    stripped = text.strip()
    if stripped.startswith("{") and stripped.endswith("}"):
        try:
            obj = json.loads(stripped)
            if isinstance(obj, dict):
                return obj
        except Exception:
            pass
    dec = json.JSONDecoder()
    best: dict[str, Any] | None = None
    idx = 0
    while idx < len(text):
        pos = text.find("{", idx)
        if pos == -1:
            break
        try:
            obj, end = dec.raw_decode(text, pos)
            if isinstance(obj, dict):
                best = obj
            idx = end
        except Exception:
            idx = pos + 1
    if best is None:
        raise RuntimeError(f"Could not parse JSON object from output:\n{sanitize_text(text[-800:])}")
    return best


def run_cmd(
    cmd: list[str],
    cwd: Path,
    check: bool = True,
    timeout: int = 180,
    env: dict[str, str] | None = None,
) -> subprocess.CompletedProcess[str]:
    merged_env = os.environ.copy()
    if env:
        merged_env.update(env)
    proc = subprocess.run(
        cmd,
        cwd=str(cwd),
        capture_output=True,
        text=True,
        timeout=timeout,
        env=merged_env,
    )
    if check and proc.returncode != 0:
        raise RuntimeError(
            f"Command failed (exit {proc.returncode}): {' '.join(cmd)}\n"
            f"--- STDOUT ---\n{sanitize_text(proc.stdout)}\n"
            f"--- STDERR ---\n{sanitize_text(proc.stderr)}"
        )
    return proc


def check_provider_credentials(
    provider: str,
    aws_profile: str | None,
    aws_region: str | None,
) -> tuple[bool, str, str | None]:
    """Check credential availability without ever printing or storing secret material."""
    if provider == "openai":
        if os.environ.get("OPENAI_API_KEY", "").strip():
            return True, "env:OPENAI_API_KEY", None
        return False, "absent", "LIVE_LLM_MISSING_CREDENTIALS: OPENAI_API_KEY is absent in environment."

    if provider == "gemini":
        for var in ("GEMINI_API_KEY", "GOOGLE_GEMINI_API_KEY", "GOOGLE_API_KEY"):
            if os.environ.get(var, "").strip():
                return True, f"env:{var}", None
        return (
            False,
            "absent",
            "LIVE_LLM_MISSING_CREDENTIALS: GOOGLE_GEMINI_API_KEY (or GEMINI_API_KEY / GOOGLE_API_KEY) is absent in environment.",
        )

    if provider == "bedrock":
        cmd = ["aws", "configure", "export-credentials", "--format", "process"]
        if aws_profile:
            cmd.extend(["--profile", aws_profile])
        try:
            proc = subprocess.run(cmd, capture_output=True, text=True, timeout=10)
            if proc.returncode == 0 and proc.stdout.strip():
                parsed = json.loads(proc.stdout)
                if parsed.get("AccessKeyId") and parsed.get("SecretAccessKey"):
                    src = (
                        f"aws_sso_profile:{aws_profile}"
                        if aws_profile
                        else "aws_default_credential_chain"
                    )
                    return True, src, None
        except Exception:
            pass
        if not aws_profile and os.environ.get("AWS_ACCESS_KEY_ID") and os.environ.get("AWS_SECRET_ACCESS_KEY"):
            return True, "env:AWS_ACCESS_KEY_ID", None
        hint = (
            f"run `aws sso login --profile {aws_profile}`"
            if aws_profile
            else "set --aws-profile <profile> and run `aws sso login`"
        )
        return (
            False,
            "absent",
            f"LIVE_LLM_MISSING_CREDENTIALS: active AWS credentials for Bedrock unavailable ({hint}).",
        )

    return False, "absent", f"LIVE_LLM_INVALID_PROVIDER: unsupported provider '{provider}'"


def resolve_aws_region(explicit: str | None, aws_profile: str | None) -> str:
    if explicit and explicit.strip():
        return explicit.strip()
    for var in ("AWS_REGION", "AWS_DEFAULT_REGION"):
        val = os.environ.get(var, "").strip()
        if val:
            return val
    cmd = ["aws", "configure", "get", "region"]
    if aws_profile:
        cmd.extend(["--profile", aws_profile])
    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=5)
        if proc.returncode == 0 and proc.stdout.strip():
            return proc.stdout.strip()
    except Exception:
        pass
    return "us-east-1"


def validate_args_and_target(args: argparse.Namespace, rippflow_bin: Path) -> dict[str, Any]:
    """Strict fail-closed pre-run validation BEFORE executing any workflow or issuing any network call."""
    if args.app in DETERMINISTIC_APPS:
        if args.mode == "live":
            raise SystemExit(
                f"ERROR [LIVE_LLM_NOT_APPLICABLE]: '{args.app}' is a 100% deterministic WASM reference application with zero LLM invocations. Run in default mock/offline mode."
            )
        raise SystemExit(
            f"ERROR: '{args.app}' does not use the LLM worker runner. Use `scripts/rf-examples run {args.app}`."
        )
    if args.app not in APPLICABLE_AI_APPS:
        raise SystemExit(
            f"ERROR: unknown app '{args.app}'. Applicable AI apps: {', '.join(APPLICABLE_AI_APPS.keys())}"
        )

    target = args.target.strip().lower()
    app_dir = APPLICABLE_AI_APPS[args.app]

    # Target capability preflight (fail closed with exact missing-capability diagnostic!)
    if target == "cloud":
        raise SystemExit(
            "ERROR [CLOUD_WASM_RUNTIME_UNVERIFIED]: Rippflow Cloud WASM execution is UNVERIFIED pending "
            "missing target capability `wasm-runtime-v1` (in addition to `scoped-deployments-v1` and "
            "`scoped-workflow-executions-v1`) and a separately authorized cloud acceptance run. "
            "See unverified binding templates at `bindings/cloud/bindings.external-https.json` and "
            "`bindings/cloud/bindings.aws-lambda.json`."
        )

    if target == "edge":
        if args.app == "equipment-diagnostics" and args.control_offline and args.mode == "mock":
            # Explicitly supported air-gapped offline Edge SQLite workflow (0 network, 0 async_tool, 0 LLM)!
            pass
        else:
            ev = run_cmd(
                [
                    str(rippflow_bin),
                    "edge",
                    "validate",
                    "--workflow-def",
                    "workflow.yaml",
                    "--handlers",
                    "handlers.json",
                    "--json",
                ],
                cwd=app_dir,
                check=False,
            )
            detail = sanitize_text((ev.stdout + "\n" + ev.stderr).strip()[-500:])
            raise SystemExit(
                f"ERROR [EDGE_ASYNC_TOOL_UNSUPPORTED]: Target `edge` does not support canonical `workflow.yaml` "
                f"with `type: async_tool` (`tool: llm_inference`) in pinned rippflow-core (`edge/executor.rs`). "
                f"Edge validation diagnostic:\n{detail}\n"
                f"Use `--target local` for external async_tool LLM execution, or `--target edge --control-offline --mode mock` "
                f"on `equipment-diagnostics` for air-gapped offline Edge execution."
            )

    spend_guardrail = (
        args.estimated_spend_guardrail_usd
        if args.estimated_spend_guardrail_usd is not None
        else args.max_spend_usd
    )
    timeout_ms = (
        args.upstream_timeout_ms
        if args.upstream_timeout_ms is not None
        else args.live_http_timeout_ms
    )

    if args.mode == "mock":
        default_mock = {
            "model-evaluation": ("mock-alpha", "meridian-fast-v1", None, None),
            "software-engineering-agent": ("mock-alpha", "meridian-fast-v1", None, None),
            "insurance-claims": ("mock-alpha", "meridian-fast-v1", None, None),
            "equipment-diagnostics": ("mock-beta", "meridian-pro-v2", None, None),
            "software-supply-chain-security": (
                "mock-alpha",
                "meridian-fast-v1",
                "mock-beta",
                "meridian-pro-v2",
            ),
        }[args.app]
        return {
            "mode": "mock",
            "target": target,
            "app": args.app,
            "provider": default_mock[0],
            "model": default_mock[1],
            "reviewerProvider": default_mock[2],
            "reviewerModel": default_mock[3],
            "awsProfile": None,
            "awsRegion": None,
            "workerUrl": args.worker_url,
            "credentialSource": "none (deterministic mock; credentials stripped)",
            "limits": {
                "maxRequests": 0,
                "maxRetries": 0,
                "maxInputTokens": args.max_input_tokens,
                "maxOutputTokens": args.max_output_tokens,
                "estimatedSpendGuardrailUsd": 0.0,
                "upstreamTimeoutMs": timeout_ms,
            },
        }

    # Live mode checks
    if args.worker_url:
        # Operator provided an independently running `rf-llm-worker` process! Verify health fail-closed!
        url = args.worker_url.rstrip("/")
        try:
            st, health = http_json("GET", f"{url}/health", timeout=3.0)
            st_cfg, cfg = http_json("GET", f"{url}/v1/worker/config", timeout=3.0)
        except Exception as exc:
            raise SystemExit(
                f"ERROR [EXTERNAL_LLM_WORKER_UNAVAILABLE]: failed to connect to --worker-url {url}: {exc}"
            )
        if st != 200 or not health.get("liveEnabled") or health.get("mode") != "live":
            raise SystemExit(
                f"ERROR [LIVE_WORKER_MODE_MISMATCH]: external worker at {url} is not in live mode (health={health}). Refusing silent fallback to mock."
            )
        w_provider = str(health.get("provider") or "")
        w_model = str(health.get("model") or "")
        if args.provider and args.provider.strip().lower() != w_provider:
            raise SystemExit(
                f"ERROR [WORKER_CONFIG_MISMATCH]: --provider {args.provider} != external worker provider {w_provider}."
            )
        if args.model and args.model.strip() != w_model:
            raise SystemExit(
                f"ERROR [WORKER_CONFIG_MISMATCH]: --model {args.model} != external worker model {w_model}."
            )
        w_rev_p = health.get("reviewerProvider")
        w_rev_m = health.get("reviewerModel")
        if args.app == "software-supply-chain-security":
            if not w_rev_p or not w_rev_m or (w_rev_p == w_provider and w_rev_m == w_model):
                raise SystemExit(
                    "ERROR [DISTINCT_REVIEWER_MODEL_REQUIRED]: external rf-llm-worker must be started with distinct --reviewer-provider and --reviewer-model for software-supply-chain-security."
                )
        return {
            "mode": "live",
            "target": target,
            "app": args.app,
            "provider": w_provider,
            "model": w_model,
            "reviewerProvider": w_rev_p,
            "reviewerModel": w_rev_m,
            "awsProfile": cfg.get("awsProfile") if st_cfg == 200 else None,
            "awsRegion": cfg.get("awsRegion") if st_cfg == 200 else None,
            "workerUrl": url,
            "credentialSource": f"external rf-llm-worker ({url})",
            "limits": {
                "maxRequests": cfg.get("maxLiveRequests", args.max_requests) if st_cfg == 200 else args.max_requests,
                "maxRetries": cfg.get("maxLiveRetries", args.max_retries) if st_cfg == 200 else args.max_retries,
                "maxInputTokens": cfg.get("maxInputTokens", args.max_input_tokens) if st_cfg == 200 else args.max_input_tokens,
                "maxOutputTokens": cfg.get("maxOutputTokens", args.max_output_tokens) if st_cfg == 200 else args.max_output_tokens,
                "estimatedSpendGuardrailUsd": cfg.get("estimatedSpendGuardrailUsd", spend_guardrail) if st_cfg == 200 else spend_guardrail,
                "upstreamTimeoutMs": cfg.get("liveHttpTimeoutMs", timeout_ms) if st_cfg == 200 else timeout_ms,
            },
        }

    # Managed local live worker startup: validate all explicit args & credentials fail-closed!
    if not args.provider or args.provider.strip().lower() not in LIVE_PROVIDERS:
        raise SystemExit(
            f"ERROR [LIVE_LLM_INVALID_PROVIDER]: --mode live requires --provider in {{{', '.join(LIVE_PROVIDERS)}}} (or --worker-url pointing to a running live rf-llm-worker); got '{args.provider or ''}'."
        )
    provider = args.provider.strip().lower()

    if not args.model or not args.model.strip():
        raise SystemExit(
            "ERROR [LIVE_LLM_INVALID_MODEL]: --mode live requires an explicit --model ID (no implicit default model)."
        )
    model = args.model.strip()
    if model.startswith("meridian-") or model.startswith("mock-"):
        raise SystemExit(
            f"ERROR [LIVE_LLM_INVALID_MODEL]: mock model '{model}' cannot be used in --mode live."
        )
    if args.max_requests <= 0:
        raise SystemExit(
            "ERROR [LIVE_LLM_BUDGET_REQUIRED]: --mode live requires --max-requests > 0."
        )
    if args.max_retries < 0 or args.max_retries > 1:
        raise SystemExit(
            f"ERROR [LIVE_LLM_INVALID_LIMITS]: --max-retries must be 0 or 1 in live mode (got {args.max_retries})."
        )
    if args.max_input_tokens <= 0 or args.max_output_tokens <= 0:
        raise SystemExit(
            "ERROR [LIVE_LLM_INVALID_LIMITS]: --max-input-tokens and --max-output-tokens must be > 0."
        )
    if spend_guardrail <= 0.0:
        raise SystemExit(
            "ERROR [LIVE_LLM_BUDGET_REQUIRED]: --mode live requires --estimated-spend-guardrail-usd (> 0)."
        )
    if timeout_ms < 500 or timeout_ms > 120_000:
        raise SystemExit(
            "ERROR [LIVE_LLM_INVALID_LIMITS]: --upstream-timeout-ms must be between 500 and 120000 ms."
        )

    reviewer_provider: str | None = None
    reviewer_model: str | None = None
    if args.app == "software-supply-chain-security":
        if not args.reviewer_provider or not args.reviewer_model:
            raise SystemExit(
                "ERROR [DISTINCT_REVIEWER_MODEL_REQUIRED]: software-supply-chain-security in --mode live requires explicit --reviewer-provider and --reviewer-model distinct from primary --provider/--model."
            )
        reviewer_provider = args.reviewer_provider.strip().lower()
        reviewer_model = args.reviewer_model.strip()
        if reviewer_provider not in LIVE_PROVIDERS:
            raise SystemExit(
                f"ERROR [LIVE_LLM_INVALID_PROVIDER]: invalid --reviewer-provider '{reviewer_provider}'."
            )
        if reviewer_model.startswith("meridian-") or reviewer_model.startswith("mock-"):
            raise SystemExit(
                f"ERROR [LIVE_LLM_INVALID_MODEL]: mock reviewer model '{reviewer_model}' rejected in live mode."
            )
        if reviewer_provider == provider and reviewer_model == model:
            raise SystemExit(
                f"ERROR [DISTINCT_REVIEWER_MODEL_REQUIRED]: reviewer model '{reviewer_provider}:{reviewer_model}' must be distinct from primary '{provider}:{model}'."
            )

    aws_region: str | None = None
    if provider == "bedrock" or reviewer_provider == "bedrock":
        aws_region = resolve_aws_region(args.aws_region, args.aws_profile)

    ok_p, src_p, err_p = check_provider_credentials(provider, args.aws_profile, aws_region)
    if not ok_p:
        raise SystemExit(f"ERROR [{err_p}]")
    cred_sources = [f"{provider}={src_p}"]

    if reviewer_provider and reviewer_provider != provider:
        ok_r, src_r, err_r = check_provider_credentials(reviewer_provider, args.aws_profile, aws_region)
        if not ok_r:
            raise SystemExit(f"ERROR [{err_r}]")
        cred_sources.append(f"{reviewer_provider}={src_r}")

    return {
        "mode": "live",
        "target": target,
        "app": args.app,
        "provider": provider,
        "model": model,
        "reviewerProvider": reviewer_provider,
        "reviewerModel": reviewer_model,
        "awsProfile": args.aws_profile if (provider == "bedrock" or reviewer_provider == "bedrock") else None,
        "awsRegion": aws_region,
        "workerUrl": None,
        "credentialSource": ", ".join(cred_sources),
        "limits": {
            "maxRequests": args.max_requests,
            "maxRetries": args.max_retries,
            "maxInputTokens": args.max_input_tokens,
            "maxOutputTokens": args.max_output_tokens,
            "estimatedSpendGuardrailUsd": spend_guardrail,
            "upstreamTimeoutMs": timeout_ms,
        },
    }


class LocalArtifactBroker:
    """Host capability broker strictly for non-LLM local artifacts, approvals, SWE workspace, and SQLite.
    ALWAYS started with `--llm-mode mock` because canonical `workflow.yaml` runs ALL LLM inference
    through the external `rf-llm-worker` (`async_tool: llm_inference`)."""

    def __init__(
        self,
        dataset_root: Path,
        output_root: Path,
        etl_db: Path,
        swe_workspace: Path | None = None,
    ) -> None:
        self.dataset_root = dataset_root
        self.output_root = output_root
        self.etl_db = etl_db
        self.registry_db = etl_db.parent / "supply-chain-registry.db"
        self.swe_workspace = swe_workspace
        self.addr_file = output_root.parent / f"broker-addr-{os.getpid()}-{time.time_ns()}.txt"
        self.proc: subprocess.Popen[str] | None = None
        self.base_url: str = ""

    def __enter__(self) -> LocalArtifactBroker:
        self.dataset_root.mkdir(parents=True, exist_ok=True)
        self.output_root.mkdir(parents=True, exist_ok=True)
        cmd = [
            str(RF_BROKER_BIN),
            "--bind",
            "127.0.0.1:0",
            "--dataset-root",
            str(self.dataset_root),
            "--output-root",
            str(self.output_root),
            "--etl-db",
            str(self.etl_db),
            "--budget-micro-usd",
            "5000000",
            "--budget-tokens",
            "1000000",
            "--addr-file",
            str(self.addr_file),
            "--llm-mode",
            "mock",
        ]
        if self.swe_workspace is not None:
            cmd.extend(["--swe-workspace", str(self.swe_workspace)])
        clean_env = {
            k: v
            for k, v in os.environ.items()
            if not (k.startswith("AWS_") or k in ("OPENAI_API_KEY", "GOOGLE_GEMINI_API_KEY", "GEMINI_API_KEY"))
        }
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=clean_env
        )
        deadline = time.monotonic() + 15.0
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                out, err = self.proc.communicate()
                raise RuntimeError(
                    f"rf-broker exited early (rc={self.proc.returncode}):\n{sanitize_text(out)}\n{sanitize_text(err)}"
                )
            if self.addr_file.is_file():
                url = self.addr_file.read_text(encoding="utf-8").strip()
                if url.startswith("http://127.0.0.1:"):
                    try:
                        status, body = http_json("GET", f"{url}/health", timeout=1.0)
                        if status == 200 and body.get("ok"):
                            self.base_url = url
                            return self
                    except Exception:
                        pass
            time.sleep(0.05)
        raise RuntimeError("timed out waiting for rf-broker startup")

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if self.proc is not None:
            if self.proc.poll() is None:
                self.proc.terminate()
                try:
                    self.proc.communicate(timeout=4.0)
                except subprocess.TimeoutExpired:
                    self.proc.kill()
                    self.proc.communicate()
        if self.addr_file.exists():
            self.addr_file.unlink()


class ExternalLlmWorkerHandle:
    """Connects to an operator-managed `--worker-url` OR starts a dedicated `rf-llm-worker`
    process (strictly credential-stripped in `--mode mock`, explicitly bounded in `--mode live`)."""

    def __init__(self, scratch: Path, resolved: dict[str, Any], swe_workspace: Path | None = None) -> None:
        self.scratch = scratch
        self.resolved = resolved
        self.swe_workspace = swe_workspace
        self.jobs_db = scratch / "llm-worker-jobs.sqlite"
        self.addr_file = scratch / f"llm-worker-{os.getpid()}-{time.time_ns()}.addr"
        self.proc: subprocess.Popen[str] | None = None
        self.base_url: str = ""
        self.managed: bool = not bool(resolved.get("workerUrl"))

    def __enter__(self) -> ExternalLlmWorkerHandle:
        if not self.managed:
            self.base_url = str(self.resolved["workerUrl"]).rstrip("/")
            return self

        self.scratch.mkdir(parents=True, exist_ok=True)
        mode = self.resolved["mode"]
        cmd = [
            str(RF_LLM_WORKER_BIN),
            "--bind",
            "127.0.0.1:0",
            "--mode",
            mode,
            "--jobs-db",
            str(self.jobs_db),
            "--addr-file",
            str(self.addr_file),
        ]
        if self.swe_workspace is not None:
            cmd.extend(["--swe-workspace", str(self.swe_workspace)])

        if mode == "live":
            lim = self.resolved["limits"]
            cmd.extend(
                [
                    "--provider",
                    self.resolved["provider"],
                    "--model",
                    self.resolved["model"],
                    "--max-requests",
                    str(lim["maxRequests"]),
                    "--max-retries",
                    str(lim["maxRetries"]),
                    "--max-input-tokens",
                    str(lim["maxInputTokens"]),
                    "--max-output-tokens",
                    str(lim["maxOutputTokens"]),
                    "--estimated-spend-guardrail-usd",
                    str(lim["estimatedSpendGuardrailUsd"]),
                    "--upstream-timeout-ms",
                    str(lim["upstreamTimeoutMs"]),
                ]
            )
            if self.resolved.get("reviewerProvider") and self.resolved.get("reviewerModel"):
                cmd.extend(
                    [
                        "--reviewer-provider",
                        self.resolved["reviewerProvider"],
                        "--reviewer-model",
                        self.resolved["reviewerModel"],
                    ]
                )
            if self.resolved.get("awsProfile"):
                cmd.extend(["--aws-profile", self.resolved["awsProfile"]])
            if self.resolved.get("awsRegion"):
                cmd.extend(["--aws-region", self.resolved["awsRegion"]])
            child_env = os.environ.copy()
        else:
            # Strip ALL provider credentials so mock worker provably cannot touch real providers!
            child_env = {
                k: v
                for k, v in os.environ.items()
                if not (k.startswith("AWS_") or k in ("OPENAI_API_KEY", "GOOGLE_GEMINI_API_KEY", "GEMINI_API_KEY"))
            }

        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=child_env
        )
        deadline = time.monotonic() + 15.0
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                out, err = self.proc.communicate()
                raise RuntimeError(
                    f"rf-llm-worker exited early (rc={self.proc.returncode}):\n{sanitize_text(out)}\n{sanitize_text(err)}"
                )
            if self.addr_file.is_file():
                url = self.addr_file.read_text(encoding="utf-8").strip()
                if url.startswith("http://127.0.0.1:"):
                    try:
                        st, health = http_json("GET", f"{url}/health", timeout=1.0)
                        if st == 200 and health.get("ok"):
                            self.base_url = url
                            return self
                    except Exception:
                        pass
            time.sleep(0.03)
        raise RuntimeError("timed out waiting for rf-llm-worker startup")

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        if self.proc is not None:
            if self.proc.poll() is None:
                self.proc.terminate()
                try:
                    self.proc.communicate(timeout=4.0)
                except subprocess.TimeoutExpired:
                    self.proc.kill()
                    self.proc.communicate()
        if self.addr_file.exists():
            self.addr_file.unlink()

    def handlers_and_env(self) -> tuple[str, dict[str, str]]:
        if self.resolved["mode"] == "live":
            return (
                "handlers.local-live.json",
                {
                    "RF_LLM_WORKER_URL": self.base_url,
                    "RF_LLM_REQUIRE_LIVE_WORKER": "1",
                },
            )
        return (
            "handlers.json",
            {
                "RF_MOCK_LLM_WORKER_URL": self.base_url,
            },
        )


def wait_for_file(path: Path, timeout: float, proc: subprocess.Popen[str]) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.is_file():
            return
        if proc.poll() is not None:
            out, err = proc.communicate()
            raise RuntimeError(
                f"workflow exited before creating {path.name} (rc={proc.returncode}):\n"
                f"STDOUT:\n{sanitize_text(out)}\nSTDERR:\n{sanitize_text(err)}"
            )
        time.sleep(0.1)
    raise TimeoutError(f"timed out waiting for {path}")


def extract_async_telemetry(wf_report: dict[str, Any], worker_stats: dict[str, Any]) -> dict[str, Any]:
    events = wf_report.get("events") or []
    timeline = wf_report.get("phaseTimeline") or []
    suspended = [e for e in events if e.get("event") == "async_tool_suspended"]
    callback_waits = [
        {
            "phase": e.get("phase"),
            "shard": e.get("shard"),
            "callbackWaitMs": e.get("callbackWaitMs"),
            "status": e.get("callbackStatus"),
        }
        for e in events
        if e.get("callbackWaitMs") is not None
    ]
    if not callback_waits:
        callback_waits = [
            {
                "phase": t.get("phase"),
                "shard": t.get("shard"),
                "callbackWaitMs": t.get("callbackWaitTimeMs") or t.get("callbackWaitMs"),
                "durationMs": t.get("durationMs"),
                "callbackRejectionCount": t.get("callbackRejectionCount", 0),
            }
            for t in timeline
            if t.get("callbackWaitTimeMs") is not None or t.get("callbackWaitMs") is not None
        ]
    return {
        "asyncSuspendedCount": len(suspended),
        "allWorkerCapacityReleased": bool(suspended)
        and all(e.get("workerCapacityReleased") is True for e in suspended),
        "callbackWaits": callback_waits,
        "callbackRejections": wf_report.get("callbackRejections") or [],
        "workerJobs": worker_stats.get("jobs") or [],
        "workerProviderSubmissions": worker_stats.get("providerSubmissions", 0),
        "workerCallbackDeliveries": worker_stats.get("callbackDeliveries", 0),
        "workerDeduplicatedJobs": worker_stats.get("deduplicatedJobs", 0),
        "workerHaltedReason": worker_stats.get("haltedReason"),
    }


def print_startup_banner(resolved: dict[str, Any], out_dir: Path | None) -> None:
    lim = resolved["limits"]
    reviewer = (
        f"{resolved['reviewerProvider']}:{resolved['reviewerModel']}"
        if resolved.get("reviewerProvider")
        else "none"
    )
    print("====================================================================")
    print(f"Rippflow External-Worker Async LLM Runner — {resolved['app']}")
    print(f"  Execution Target  : {resolved['target']}")
    print(f"  Model Mode        : {resolved['mode'].upper()} (default=mock; live requires explicit --mode live)")
    print(f"  Logical AsyncTool : llm_inference (same workflow.yaml & WASM guests across mock/live/providers)")
    print(f"  Primary Target    : {resolved['provider']}:{resolved['model']}")
    if reviewer != "none":
        print(f"  Reviewer Target   : {reviewer}")
    if resolved.get("awsProfile") or resolved.get("awsRegion"):
        print(
            f"  AWS Config        : profile={resolved.get('awsProfile') or 'default'} region={resolved.get('awsRegion')}"
        )
    print(f"  Credential Source : {resolved['credentialSource']}")
    if resolved["mode"] == "live":
        print(
            f"  Hard Ceilings     : maxRequests={lim['maxRequests']} maxRetries={lim['maxRetries']} "
            f"maxInTok={lim['maxInputTokens']} maxOutTok={lim['maxOutputTokens']} "
            f"upstreamTimeoutMs={lim['upstreamTimeoutMs']}"
        )
        print(
            f"  Spend Guardrail   : estimated=${lim['estimatedSpendGuardrailUsd']:.2f} "
            "(estimated uniform reference rate; NOT a verified provider dollar billing cap)"
        )
    if out_dir:
        print(f"  Sanitized Out Dir : {out_dir}")
    print("====================================================================", flush=True)


def run_model_evaluation(
    rippflow_bin: Path, resolved: dict[str, Any], scratch: Path
) -> dict[str, Any]:
    app_dir = APPLICABLE_AI_APPS["model-evaluation"]
    dataset_dir = scratch / "dataset"
    out_dir = scratch / "output"
    etl_db = scratch / "etl.db"
    run_cmd(
        [
            str(MERIDIAN_GEN_BIN),
            "generate",
            "--profile",
            "smoke",
            "--domains",
            "eval",
            "--seed",
            "20261203",
            "--out",
            str(dataset_dir),
        ],
        cwd=app_dir,
    )

    provider = resolved["provider"]
    model = resolved["model"]
    task_id = "EVAL-EXT-01"
    is_live = resolved["mode"] == "live"

    with LocalArtifactBroker(dataset_dir, out_dir, etl_db) as broker, ExternalLlmWorkerHandle(
        scratch / "worker", resolved
    ) as worker:
        handlers_file, run_env = worker.handlers_and_env()
        # Provider-agnostic input! Switching mock <-> Bedrock <-> Gemini <-> OpenAI requires
        # ZERO changes to workflow.yaml, WASM guests, or even this shard/model input!
        inp_payload: dict[str, Any] = {
            "brokerUrl": broker.base_url,
            "runId": f"eval-{resolved['mode']}-{provider}",
            "models": ["async:primary"],
            "disableFallback": True,
        }
        inp_file = scratch / "input.json"
        dev_report = scratch / "dev-report.json"
        inp_file.write_text(json.dumps(inp_payload, indent=2), encoding="utf-8")

        t0 = time.perf_counter()
        proc = run_cmd(
            [
                str(rippflow_bin),
                "dev",
                "workflow.yaml",
                "--handlers",
                handlers_file,
                "--input",
                str(inp_file),
                "--shards",
                task_id,
                "--report",
                str(dev_report),
            ],
            cwd=app_dir,
            check=False,
            env=run_env,
        )
        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        _, worker_stats = http_json("GET", f"{worker.base_url}/v1/worker/stats")
        _, worker_cfg = http_json("GET", f"{worker.base_url}/v1/worker/config")
        llm_stats = worker_stats.get("llmStats") or {}
        budget_snap = worker_stats.get("budgetSnapshot") or {}

        wf_report_text = dev_report.read_text(encoding="utf-8") if dev_report.is_file() else ""
        callback_token_leaked = "rfacb_v1_" in wf_report_text
        wf_report = json.loads(wf_report_text) if wf_report_text.strip() else {}
        async_tel = extract_async_telemetry(wf_report, worker_stats)

        report_path = out_dir / "model-evaluation-report.json"
        eval_report = (
            json.loads(report_path.read_text(encoding="utf-8"))
            if report_path.is_file()
            else None
        )

        assertions: dict[str, Any] = {}
        passed = False
        err_msg: str | None = None
        if proc.returncode != 0 or eval_report is None:
            err_msg = sanitize_text((proc.stderr or proc.stdout or "workflow failed")[-1200:])
        else:
            cell = (eval_report.get("results") or [{}])[0]
            missing_keys = cell.get("missingKeys") or []
            missing_keywords = cell.get("missingKeywords") or []
            assertions = {
                "workflowCompleted": proc.returncode == 0,
                "handlersBinding": handlers_file,
                "completedCells": eval_report.get("completedCells"),
                "taskId": cell.get("taskId"),
                "actualProvider": cell.get("provider"),
                "actualModel": cell.get("model"),
                "scorerComponent": eval_report.get("scorerComponent"),
                "providerExecutionMode": eval_report.get("providerExecutionMode"),
                "liveProviderResultsIncluded": eval_report.get("liveProviderResultsIncluded"),
                "validJson": cell.get("validJson"),
                "matchedKeys": cell.get("matchedKeys"),
                "missingKeys": missing_keys,
                "matchedKeywords": cell.get("matchedKeywords"),
                "missingKeywords": missing_keywords,
                "qualityScore": cell.get("qualityScore"),
                "cellStatus": cell.get("status"),
                "callbackTokenLeaked": callback_token_leaked,
                "workerCapacityReleased": async_tel["allWorkerCapacityReleased"],
                "liveRequestsUsed": llm_stats.get("liveAttemptsUsed", 0),
                "providerSubmissions": worker_stats.get("providerSubmissions", 0),
            }
            if is_live:
                passed = (
                    eval_report.get("completedCells") == 1
                    and eval_report.get("scorerComponent") == "dist/scorer_ts.wasm"
                    and eval_report.get("liveProviderResultsIncluded") is True
                    and cell.get("provider") == provider
                    and cell.get("model") == model
                    and cell.get("taskId") == task_id
                    and cell.get("validJson") is True
                    and len(missing_keys) == 0
                    and (cell.get("qualityScore") or 0) > 0
                    and not callback_token_leaked
                    and async_tel["allWorkerCapacityReleased"]
                    and llm_stats.get("liveAttemptsUsed", 0) >= 1
                )
            else:
                passed = (
                    eval_report.get("completedCells") == 1
                    and eval_report.get("scorerComponent") == "dist/scorer_ts.wasm"
                    and eval_report.get("liveProviderResultsIncluded") is False
                    and cell.get("taskId") == task_id
                    and cell.get("validJson") is True
                    and len(missing_keys) == 0
                    and not callback_token_leaked
                    and async_tel["allWorkerCapacityReleased"]
                    and llm_stats.get("liveAttemptsUsed", 0) == 0
                )
            if not passed:
                err_msg = f"model-evaluation assertions not satisfied: {assertions}"

        return {
            "caseId": f"model-evaluation:{task_id}:{resolved['mode']}:{provider}",
            "workflow": "ai/model-evaluation/workflow.yaml",
            "handlersBinding": handlers_file,
            "elapsedMs": elapsed_ms,
            "passed": passed,
            "error": err_msg,
            "assertions": assertions,
            "asyncTelemetry": sanitize_obj(async_tel),
            "workerConfig": sanitize_obj(worker_cfg),
            "llmStats": sanitize_obj(llm_stats),
            "budgetSnapshot": sanitize_obj(budget_snap),
            "outputsSummary": sanitize_obj(eval_report),
        }


def run_software_engineering_agent(
    rippflow_bin: Path, resolved: dict[str, Any], scratch: Path
) -> dict[str, Any]:
    app_dir = APPLICABLE_AI_APPS["software-engineering-agent"]
    dataset_dir = scratch / "dataset"
    out_dir = scratch / "output"
    etl_db = scratch / "etl.db"
    swe_ws = scratch / "swe-workspace"

    run_cmd(
        [
            str(MERIDIAN_GEN_BIN),
            "generate",
            "--profile",
            "smoke",
            "--domains",
            "repos",
            "--seed",
            "20261203",
            "--out",
            str(dataset_dir),
        ],
        cwd=app_dir,
    )

    provider = resolved["provider"]
    is_live = resolved["mode"] == "live"
    gate_id = f"gate-swe-{resolved['mode']}-{provider}"
    run_id = f"swe-{resolved['mode']}-{provider}"

    with LocalArtifactBroker(dataset_dir, out_dir, etl_db, swe_workspace=swe_ws) as broker, ExternalLlmWorkerHandle(
        scratch / "worker", resolved, swe_workspace=swe_ws
    ) as worker:
        handlers_file, run_env = worker.handlers_and_env()
        in_file = scratch / "input.json"
        report_file = scratch / "run-report.json"
        in_file.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "approvalGateId": gate_id,
                },
                indent=2,
            ),
            encoding="utf-8",
        )

        merged_env = os.environ.copy()
        merged_env.update(run_env)
        t0 = time.perf_counter()
        proc = subprocess.Popen(
            [
                str(rippflow_bin),
                "run",
                "workflow.yaml",
                "--handlers",
                handlers_file,
                "--input",
                str(in_file),
                "--report",
                str(report_file),
                "--timeout-seconds",
                "180",
                "--json",
            ],
            cwd=str(app_dir),
            env=merged_env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

        err_msg: str | None = None
        approval_submitted = False
        final_before_approval = False
        try:
            wait_for_file(out_dir / "swe-review-draft.json", timeout=150.0, proc=proc)
            final_before_approval = (out_dir / "swe-final-package.json").exists()
            code, sub = http_json(
                "POST",
                f"{broker.base_url}/v1/approvals/submit",
                {
                    "gateId": gate_id,
                    "decision": "approved",
                    "actor": "staff-engineer-01",
                    "callbackId": f"cb-{run_id}",
                    "payload": {"comment": "Verified async-worker patch & passing isolated unittests"},
                },
            )
            approval_submitted = code == 200 and sub.get("duplicateCallback") is False
            stdout, stderr = proc.communicate(timeout=45.0)
        except Exception as exc:
            if proc.poll() is None:
                proc.terminate()
                try:
                    stdout, stderr = proc.communicate(timeout=5.0)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    stdout, stderr = proc.communicate()
            else:
                stdout, stderr = proc.communicate()
            err_msg = sanitize_text(f"{exc}\n{stderr[-800:]}")

        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        _, worker_stats = http_json("GET", f"{worker.base_url}/v1/worker/stats")
        _, worker_cfg = http_json("GET", f"{worker.base_url}/v1/worker/config")
        llm_stats = worker_stats.get("llmStats") or {}
        budget_snap = worker_stats.get("budgetSnapshot") or {}

        wf_report_text = report_file.read_text(encoding="utf-8") if report_file.is_file() else ""
        callback_token_leaked = "rfacb_v1_" in wf_report_text
        wf_report = json.loads(wf_report_text) if wf_report_text.strip() else {}
        async_tel = extract_async_telemetry(wf_report, worker_stats)

        verifier_res = None
        if (out_dir / "swe-final-package.json").is_file():
            vp = run_cmd(
                [
                    str(RF_CERT_HARNESS_BIN),
                    "verify-swe",
                    "--workspace",
                    str(swe_ws),
                    "--output",
                    str(out_dir),
                ],
                cwd=app_dir,
                check=False,
            )
            if vp.stdout.strip():
                try:
                    verifier_res = parse_last_json_object(vp.stdout)
                except Exception:
                    verifier_res = {"passed": False, "raw": sanitize_text(vp.stdout[-500:])}

        final_pkg = (
            json.loads((out_dir / "swe-final-package.json").read_text(encoding="utf-8"))
            if (out_dir / "swe-final-package.json").is_file()
            else None
        )
        assertions = {
            "handlersBinding": handlers_file,
            "workflowStatus": wf_report.get("status"),
            "finalPackageExistedBeforeApproval": final_before_approval,
            "approvalSubmitted": approval_submitted,
            "asyncSuspendedCount": async_tel["asyncSuspendedCount"],
            "allWorkerCapacityReleased": async_tel["allWorkerCapacityReleased"],
            "callbackTokenLeaked": callback_token_leaked,
            "independentUnittestAndVerifySwePassed": bool(
                verifier_res and verifier_res.get("passed") is True
            ),
            "liveRequestsUsed": llm_stats.get("liveAttemptsUsed", 0),
            "providerSubmissions": worker_stats.get("providerSubmissions", 0),
        }

        passed = (
            err_msg is None
            and proc.returncode == 0
            and wf_report.get("status") == "completed"
            and not final_before_approval
            and approval_submitted
            and async_tel["asyncSuspendedCount"] >= 4
            and async_tel["allWorkerCapacityReleased"]
            and not callback_token_leaked
            and assertions["independentUnittestAndVerifySwePassed"]
            and (
                (llm_stats.get("liveAttemptsUsed", 0) >= 3)
                if is_live
                else (llm_stats.get("liveAttemptsUsed", 0) == 0)
            )
        )
        if not passed and err_msg is None:
            err_msg = f"software-engineering-agent assertions not satisfied: {assertions}"

        return {
            "caseId": f"software-engineering-agent:ENG-4021:{resolved['mode']}:{provider}",
            "workflow": "ai/software-engineering-agent/workflow.yaml",
            "handlersBinding": handlers_file,
            "elapsedMs": elapsed_ms,
            "passed": passed,
            "error": err_msg,
            "assertions": assertions,
            "asyncTelemetry": sanitize_obj(async_tel),
            "workerConfig": sanitize_obj(worker_cfg),
            "verifierResult": sanitize_obj(verifier_res),
            "llmStats": sanitize_obj(llm_stats),
            "budgetSnapshot": sanitize_obj(budget_snap),
            "outputsSummary": sanitize_obj(final_pkg),
        }


def run_insurance_claims(
    rippflow_bin: Path, resolved: dict[str, Any], scratch: Path
) -> dict[str, Any]:
    app_dir = APPLICABLE_AI_APPS["insurance-claims"]
    dataset_dir = scratch / "dataset"
    out_dir = scratch / "output"
    etl_db = scratch / "etl.db"
    run_cmd(
        [
            str(MERIDIAN_GEN_BIN),
            "generate",
            "--profile",
            "smoke",
            "--domains",
            "claims",
            "--seed",
            "20261203",
            "--out",
            str(dataset_dir),
        ],
        cwd=app_dir,
    )

    provider = resolved["provider"]
    is_live = resolved["mode"] == "live"
    claim_id = "CLM-2026-00001"
    run_id = f"claims-{resolved['mode']}-{provider}"
    adj_gate = f"adjuster-{run_id}"

    with LocalArtifactBroker(dataset_dir, out_dir, etl_db) as broker, ExternalLlmWorkerHandle(
        scratch / "worker", resolved
    ) as worker:
        handlers_file, run_env = worker.handlers_and_env()
        code, _ = http_json(
            "POST",
            f"{broker.base_url}/v1/approvals/submit",
            {
                "gateId": adj_gate,
                "decision": "approved",
                "actor": "adjuster-senior-01",
                "callbackId": f"cb-{run_id}",
                "payload": {"notes": "verified deterministic payout recommendation"},
            },
        )
        assert code == 200
        inp_file = scratch / "input.json"
        dev_report = scratch / "dev-report.json"
        inp_file.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "claimIds": [claim_id],
                    "adjusterGateId": adj_gate,
                },
                indent=2,
            ),
            encoding="utf-8",
        )

        t0 = time.perf_counter()
        proc = run_cmd(
            [
                str(rippflow_bin),
                "dev",
                "workflow.yaml",
                "--handlers",
                handlers_file,
                "--shards",
                claim_id,
                "--input",
                str(inp_file),
                "--report",
                str(dev_report),
                "--json",
            ],
            cwd=app_dir,
            check=False,
            env=run_env,
        )
        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        _, worker_stats = http_json("GET", f"{worker.base_url}/v1/worker/stats")
        _, worker_cfg = http_json("GET", f"{worker.base_url}/v1/worker/config")
        llm_stats = worker_stats.get("llmStats") or {}
        budget_snap = worker_stats.get("budgetSnapshot") or {}

        wf_report_text = dev_report.read_text(encoding="utf-8") if dev_report.is_file() else ""
        callback_token_leaked = "rfacb_v1_" in wf_report_text
        wf_report = json.loads(wf_report_text) if wf_report_text.strip() else {}
        async_tel = extract_async_telemetry(wf_report, worker_stats)

        summary_path = out_dir / "claims-completion-summary.json"
        summary = (
            json.loads(summary_path.read_text(encoding="utf-8"))
            if summary_path.is_file()
            else None
        )
        verifier_res = None
        if summary is not None:
            vp = run_cmd(
                [
                    str(RF_CERT_HARNESS_BIN),
                    "verify-claims",
                    "--dataset",
                    str(dataset_dir),
                    "--output",
                    str(out_dir),
                ],
                cwd=app_dir,
                check=False,
            )
            if vp.stdout.strip():
                try:
                    verifier_res = parse_last_json_object(vp.stdout)
                except Exception:
                    verifier_res = {"passed": False, "raw": sanitize_text(vp.stdout[-500:])}

        err_msg: str | None = None
        assertions: dict[str, Any] = {}
        passed = False
        if proc.returncode != 0 or summary is None:
            err_msg = sanitize_text((proc.stderr or proc.stdout or "workflow failed")[-1200:])
        else:
            c = (summary.get("processedClaims") or [{}])[0]
            assertions = {
                "handlersBinding": handlers_file,
                "claimId": c.get("claimId"),
                "ruleOutcome": c.get("ruleOutcome"),
                "payoutAuthorized": c.get("payoutAuthorized"),
                "recommendedPayoutCents": c.get("recommendedPayoutCents"),
                "authorizedPayoutCents": c.get("authorizedPayoutCents"),
                "llmMadeBindingDecision": c.get("llmMadeBindingDecision"),
                "policyEngineRuntime": c.get("policyEngineRuntime"),
                "callbackTokenLeaked": callback_token_leaked,
                "allWorkerCapacityReleased": async_tel["allWorkerCapacityReleased"],
                "verifyClaimsPassed": bool(verifier_res and verifier_res.get("passed") is True),
                "liveRequestsUsed": llm_stats.get("liveAttemptsUsed", 0),
                "providerSubmissions": worker_stats.get("providerSubmissions", 0),
            }
            passed = (
                c.get("claimId") == claim_id
                and c.get("ruleOutcome") == "eligible_for_adjuster_approval"
                and c.get("payoutAuthorized") is True
                and c.get("authorizedPayoutCents") == c.get("recommendedPayoutCents")
                and c.get("llmMadeBindingDecision") is False
                and c.get("policyEngineRuntime") == "typescript-wasm-micro"
                and not callback_token_leaked
                and async_tel["allWorkerCapacityReleased"]
                and assertions["verifyClaimsPassed"]
                and (
                    (llm_stats.get("liveAttemptsUsed", 0) >= 1)
                    if is_live
                    else (llm_stats.get("liveAttemptsUsed", 0) == 0)
                )
            )
            if not passed:
                err_msg = f"insurance-claims assertions not satisfied: {assertions}"

        return {
            "caseId": f"insurance-claims:{claim_id}:{resolved['mode']}:{provider}",
            "workflow": "ai/insurance-claims/workflow.yaml",
            "handlersBinding": handlers_file,
            "elapsedMs": elapsed_ms,
            "passed": passed,
            "error": err_msg,
            "assertions": assertions,
            "asyncTelemetry": sanitize_obj(async_tel),
            "workerConfig": sanitize_obj(worker_cfg),
            "verifierResult": sanitize_obj(verifier_res),
            "llmStats": sanitize_obj(llm_stats),
            "budgetSnapshot": sanitize_obj(budget_snap),
            "outputsSummary": sanitize_obj(summary),
        }


def run_equipment_diagnostics(
    rippflow_bin: Path,
    resolved: dict[str, Any],
    scratch: Path,
    control_offline: bool = False,
) -> dict[str, Any]:
    app_dir = APPLICABLE_AI_APPS["equipment-diagnostics"]
    dataset_dir = scratch / "dataset"
    out_dir = scratch / "output"
    etl_db = scratch / "etl.db"
    run_cmd(
        [
            str(MERIDIAN_GEN_BIN),
            "generate",
            "--profile",
            "smoke",
            "--domains",
            "devices",
            "--seed",
            "20261203",
            "--out",
            str(dataset_dir),
        ],
        cwd=app_dir,
    )

    devices = json.loads((dataset_dir / "devices/devices.json").read_text(encoding="utf-8"))
    scenarios = json.loads(
        (dataset_dir / "devices/fault-scenarios.json").read_text(encoding="utf-8")
    )

    device_id = "MS-DEV-00001" if control_offline else "MS-DEV-00002"
    dev = next(d for d in devices if d["deviceId"] == device_id)
    scen = next(s for s in scenarios if s["deviceId"] == device_id)
    provider = resolved["provider"]
    is_live = resolved["mode"] == "live"
    run_id = f"diag-{'offline-control' if control_offline else 'cloud'}-{resolved['mode']}-{provider}"
    gate_id = f"tech-gate-{run_id}"

    # Air-gapped Edge target (`--target edge --control-offline --mode mock`)
    if resolved["target"] == "edge" and control_offline:
        inp_file = scratch / "offline-edge-input.json"
        edge_db = scratch / "edge-offline.sqlite"
        inp_file.write_text(
            json.dumps(
                {
                    "deviceId": device_id,
                    "runId": run_id,
                    "online": False,
                    "faultCode": scen["faultCode"],
                    "faultDescription": scen["faultDescription"],
                    "telemetry": scen["telemetry"],
                    "nominalThresholds": dev["nominalThresholds"],
                    "device": dev,
                    "probeAirGapBoundary": True,
                },
                indent=2,
            ),
            encoding="utf-8",
        )
        t0 = time.perf_counter()
        proc = run_cmd(
            [
                str(rippflow_bin),
                "edge",
                "run",
                "--workflow-def",
                "workflow.offline.json",
                "--handlers",
                "handlers.offline.json",
                "--db",
                str(edge_db),
                "--input",
                str(inp_file),
                "--json",
            ],
            cwd=app_dir,
            check=False,
        )
        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        parsed = parse_last_json_object(proc.stdout) if proc.stdout.strip() else {}
        return {
            "caseId": "equipment-diagnostics:MS-DEV-00001-airgapped-edge:mock",
            "workflow": "ai/equipment-diagnostics/workflow.offline.json",
            "handlersBinding": "handlers.offline.json",
            "elapsedMs": elapsed_ms,
            "passed": proc.returncode == 0 and parsed.get("status") == "completed",
            "error": None if proc.returncode == 0 else sanitize_text(proc.stderr[-800:]),
            "assertions": {
                "target": "edge",
                "airGapped": True,
                "liveRequestsUsed": 0,
                "externalHttpCallsMade": 0,
            },
            "outputsSummary": sanitize_obj(parsed),
        }

    with LocalArtifactBroker(dataset_dir, out_dir, etl_db) as broker, ExternalLlmWorkerHandle(
        scratch / "worker", resolved
    ) as worker:
        handlers_file, run_env = worker.handlers_and_env()
        code, _ = http_json(
            "POST",
            f"{broker.base_url}/v1/approvals/submit",
            {
                "gateId": gate_id,
                "decision": "acknowledged",
                "actor": "field-tech-meridian-01",
                "callbackId": f"cb-{run_id}",
                "payload": {
                    "deviceId": device_id,
                    "interlockVerified": True,
                    "autonomousActuationAttempted": False,
                },
            },
        )
        assert code == 200

        payload = {
            "brokerUrl": broker.base_url,
            "deviceId": device_id,
            "runId": run_id,
            "online": True,
            "strictCloudRequired": False,
            "faultCode": scen["faultCode"],
            "faultDescription": scen["faultDescription"],
            "telemetry": scen["telemetry"],
            "nominalThresholds": dev["nominalThresholds"],
            "device": dev,
            "technicianGateId": gate_id,
        }
        inp_file = scratch / "input.json"
        dev_report = scratch / "dev-report.json"
        inp_file.write_text(json.dumps(payload, indent=2), encoding="utf-8")

        t0 = time.perf_counter()
        proc = run_cmd(
            [
                str(rippflow_bin),
                "dev",
                "workflow.yaml",
                "--handlers",
                handlers_file,
                "--input",
                str(inp_file),
                "--report",
                str(dev_report),
                "--json",
            ],
            cwd=app_dir,
            check=False,
            env=run_env,
        )
        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        _, worker_stats = http_json("GET", f"{worker.base_url}/v1/worker/stats")
        _, worker_cfg = http_json("GET", f"{worker.base_url}/v1/worker/config")
        llm_stats = worker_stats.get("llmStats") or {}
        budget_snap = worker_stats.get("budgetSnapshot") or {}

        wf_report_text = dev_report.read_text(encoding="utf-8") if dev_report.is_file() else ""
        callback_token_leaked = "rfacb_v1_" in wf_report_text
        wf_report = json.loads(wf_report_text) if wf_report_text.strip() else {}
        async_tel = extract_async_telemetry(wf_report, worker_stats)

        rec_path = out_dir / "diagnostics-service-record.json"
        rec = json.loads(rec_path.read_text(encoding="utf-8")) if rec_path.is_file() else None
        verifier_res = None
        if rec is not None:
            vp = run_cmd(
                [
                    str(RF_CERT_HARNESS_BIN),
                    "verify-diagnostics",
                    "--output",
                    str(out_dir),
                ],
                cwd=app_dir,
                check=False,
            )
            if vp.stdout.strip():
                try:
                    verifier_res = parse_last_json_object(vp.stdout)
                except Exception:
                    verifier_res = {"passed": False, "raw": sanitize_text(vp.stdout[-500:])}

        err_msg: str | None = None
        assertions: dict[str, Any] = {}
        passed = False
        if proc.returncode != 0 or rec is None:
            err_msg = sanitize_text((proc.stderr or proc.stdout or "workflow failed")[-1200:])
        else:
            assertions = {
                "handlersBinding": handlers_file,
                "deviceId": rec.get("deviceId"),
                "faultCode": rec.get("faultCode"),
                "resolutionRoute": rec.get("resolutionRoute"),
                "cloudAnalysisUsed": rec.get("cloudAnalysisUsed"),
                "advisoryOnly": rec.get("advisoryOnly"),
                "autonomousActuationAttempted": rec.get("autonomousActuationAttempted"),
                "finalStatus": rec.get("finalStatus"),
                "llmProviderMode": rec.get("llmProviderMode"),
                "callbackTokenLeaked": callback_token_leaked,
                "asyncSuspendedCount": async_tel["asyncSuspendedCount"],
                "verifyDiagnosticsPassed": bool(
                    verifier_res and verifier_res.get("passed") is True
                ),
                "liveRequestsUsed": llm_stats.get("liveAttemptsUsed", 0),
                "providerSubmissions": worker_stats.get("providerSubmissions", 0),
            }
            if control_offline:
                passed = (
                    rec.get("deviceId") == "MS-DEV-00001"
                    and rec.get("resolutionRoute") == "local_deterministic"
                    and rec.get("cloudAnalysisUsed") is False
                    and rec.get("advisoryOnly") is True
                    and rec.get("autonomousActuationAttempted") is False
                    and rec.get("finalStatus") == "resolved"
                    and async_tel["asyncSuspendedCount"] == 0
                    and worker_stats.get("providerSubmissions", 0) == 0
                    and llm_stats.get("liveAttemptsUsed", 0) == 0
                    and assertions["verifyDiagnosticsPassed"]
                )
            else:
                passed = (
                    rec.get("deviceId") == "MS-DEV-00002"
                    and rec.get("resolutionRoute") == "cloud_assisted"
                    and rec.get("cloudAnalysisUsed") is True
                    and rec.get("advisoryOnly") is True
                    and rec.get("autonomousActuationAttempted") is False
                    and rec.get("finalStatus") == "resolved"
                    and not callback_token_leaked
                    and async_tel["allWorkerCapacityReleased"]
                    and assertions["verifyDiagnosticsPassed"]
                    and (
                        (llm_stats.get("liveAttemptsUsed", 0) >= 1)
                        if is_live
                        else (llm_stats.get("liveAttemptsUsed", 0) == 0)
                    )
                )
            if not passed:
                err_msg = f"equipment-diagnostics assertions not satisfied: {assertions}"

        case_tag = "MS-DEV-00001-offline-control" if control_offline else "MS-DEV-00002-cloud"
        return {
            "caseId": f"equipment-diagnostics:{case_tag}:{resolved['mode']}:{provider}",
            "workflow": "ai/equipment-diagnostics/workflow.yaml",
            "handlersBinding": handlers_file,
            "elapsedMs": elapsed_ms,
            "passed": passed,
            "error": err_msg,
            "assertions": assertions,
            "asyncTelemetry": sanitize_obj(async_tel),
            "workerConfig": sanitize_obj(worker_cfg),
            "verifierResult": sanitize_obj(verifier_res),
            "llmStats": sanitize_obj(llm_stats),
            "budgetSnapshot": sanitize_obj(budget_snap),
            "outputsSummary": sanitize_obj(rec),
        }


def run_supply_chain_security(
    rippflow_bin: Path, resolved: dict[str, Any], scratch: Path
) -> dict[str, Any]:
    app_dir = APPLICABLE_AI_APPS["software-supply-chain-security"]
    dataset_dir = scratch / "dataset"
    out_dir = scratch / "output"
    etl_db = scratch / "etl.db"
    dataset_dir.mkdir(parents=True, exist_ok=True)
    out_dir.mkdir(parents=True, exist_ok=True)

    if "RIPPFLOW_WORKTREE_ROOT" not in os.environ:
        if not (REPO_ROOT.parent / "rippflow-core" / "Cargo.lock").is_file():
            sibling = REPO_ROOT.parent.parent / "rf-examples-01"
            if (sibling / "rippflow-core" / "Cargo.lock").is_file():
                os.environ["RIPPFLOW_WORKTREE_ROOT"] = str(sibling)

    sys.path.insert(0, str(app_dir))
    from collectors.advisory_collectors import build_combined_snapshot  # noqa: E402

    # Single-finding synthetic advisory fixture (CVE-2026-9001 Wasmtime patch update) -> 1 primary + 1 distinct reviewer call!
    snap = build_combined_snapshot(fixture_path=app_dir / "fixtures" / "advisories-patch-update.json")
    (dataset_dir / "supply-chain-snapshot.json").write_text(
        json.dumps(snap, indent=2), encoding="utf-8"
    )
    (dataset_dir / "README-readonly-probe.txt").write_text(
        "Rippflow synthetic read-only repository probe\n", encoding="utf-8"
    )

    provider = resolved["provider"]
    rev_provider = resolved["reviewerProvider"]
    rev_model = resolved["reviewerModel"]
    is_live = resolved["mode"] == "live"
    run_id = f"sc-single-{resolved['mode']}-{provider}"
    slot_id = f"2026-12-04T02:00Z-{resolved['mode']}-{provider}"

    with LocalArtifactBroker(dataset_dir, out_dir, etl_db) as broker, ExternalLlmWorkerHandle(
        scratch / "worker", resolved
    ) as worker:
        handlers_file, run_env = worker.handlers_and_env()
        inp_file = scratch / "input.json"
        dev_report = scratch / "dev-report.json"
        inp_file.write_text(
            json.dumps(
                {
                    "brokerUrl": broker.base_url,
                    "runId": run_id,
                    "scheduleSlotId": slot_id,
                    "scheduledUtc": "2026-12-04T02:00:00Z",
                    "realEmailDeliveryEnabled": False,
                    "realRepoMutationsEnabled": False,
                    "inspectRepoRel": "README-readonly-probe.txt",
                    "inspectRepoMode": "read",
                },
                indent=2,
            ),
            encoding="utf-8",
        )

        t0 = time.perf_counter()
        proc = run_cmd(
            [
                str(rippflow_bin),
                "dev",
                "workflow.yaml",
                "--handlers",
                handlers_file,
                "--input",
                str(inp_file),
                "--shards",
                "slot-0,slot-1",
                "--report",
                str(dev_report),
            ],
            cwd=app_dir,
            check=False,
            env=run_env,
        )
        elapsed_ms = round((time.perf_counter() - t0) * 1000.0, 2)
        _, worker_stats = http_json("GET", f"{worker.base_url}/v1/worker/stats")
        _, worker_cfg = http_json("GET", f"{worker.base_url}/v1/worker/config")
        llm_stats = worker_stats.get("llmStats") or {}
        budget_snap = worker_stats.get("budgetSnapshot") or {}

        wf_report_text = dev_report.read_text(encoding="utf-8") if dev_report.is_file() else ""
        callback_token_leaked = "rfacb_v1_" in wf_report_text
        wf_report = json.loads(wf_report_text) if wf_report_text.strip() else {}
        async_tel = extract_async_telemetry(wf_report, worker_stats)

        report_path = out_dir / "supply-chain-report.json"
        email_path = out_dir / "notification-email.json"
        sc_report = (
            json.loads(report_path.read_text(encoding="utf-8"))
            if report_path.is_file()
            else None
        )
        email_doc = (
            json.loads(email_path.read_text(encoding="utf-8"))
            if email_path.is_file()
            else None
        )
        verifier_res = None
        if sc_report is not None and broker.registry_db.is_file():
            vp = run_cmd(
                [
                    str(RF_CERT_HARNESS_BIN),
                    "verify-supply-chain",
                    "--output",
                    str(out_dir),
                    "--registry-db",
                    str(broker.registry_db),
                ],
                cwd=app_dir,
                check=False,
            )
            if vp.stdout.strip():
                try:
                    verifier_res = parse_last_json_object(vp.stdout)
                except Exception:
                    verifier_res = {"passed": False, "raw": sanitize_text(vp.stdout[-500:])}

        err_msg: str | None = None
        assertions: dict[str, Any] = {}
        passed = False
        if proc.returncode != 0 or sc_report is None or email_doc is None:
            err_msg = sanitize_text((proc.stderr or proc.stdout or "workflow failed")[-1200:])
        else:
            findings = sc_report.get("findings") or []
            f0 = findings[0] if findings else {}
            review = f0.get("review") or {}
            assertions = {
                "handlersBinding": handlers_file,
                "overallStatus": sc_report.get("overallStatus"),
                "findingsCount": len(findings),
                "cveId": f0.get("cveId"),
                "impactClass": f0.get("impactClass"),
                "deployedVersion": f0.get("deployedVersion"),
                "lifecycleState": f0.get("lifecycleState"),
                "reviewerModel": review.get("reviewerModel"),
                "verificationStatus": review.get("verificationStatus"),
                "overrideDeterministicVersionMatch": review.get(
                    "overrideDeterministicVersionMatch"
                ),
                "deterministicMatchingAuthoritative": review.get(
                    "deterministicMatchingAuthoritative"
                ),
                "realEmailSent": email_doc.get("realEmailSent"),
                "emailDeliveryMode": email_doc.get("deliveryMode"),
                "callbackTokenLeaked": callback_token_leaked,
                "allWorkerCapacityReleased": async_tel["allWorkerCapacityReleased"],
                "verifySupplyChainPassed": bool(
                    verifier_res and verifier_res.get("passed") is True
                ),
                "liveRequestsUsed": llm_stats.get("liveAttemptsUsed", 0),
                "providerSubmissions": worker_stats.get("providerSubmissions", 0),
            }
            passed = (
                len(findings) == 1
                and f0.get("cveId") == "CVE-2026-9001"
                and f0.get("impactClass") == "PRODUCTION_HOST_IMPACT"
                and review.get("reviewerModel") == rev_model
                and review.get("overrideDeterministicVersionMatch") is False
                and review.get("deterministicMatchingAuthoritative") is True
                and email_doc.get("realEmailSent") is False
                and not callback_token_leaked
                and async_tel["allWorkerCapacityReleased"]
                and assertions["verifySupplyChainPassed"]
                and worker_stats.get("providerSubmissions", 0) == 2
                and (
                    (llm_stats.get("liveAttemptsUsed", 0) >= 2)
                    if is_live
                    else (llm_stats.get("liveAttemptsUsed", 0) == 0)
                )
            )
            if not passed:
                err_msg = f"software-supply-chain-security assertions not satisfied: {assertions}"

        return {
            "caseId": f"software-supply-chain-security:CVE-2026-9001:{resolved['mode']}:{provider}+{rev_provider}",
            "workflow": "ai/software-supply-chain-security/workflow.yaml",
            "handlersBinding": handlers_file,
            "elapsedMs": elapsed_ms,
            "passed": passed,
            "error": err_msg,
            "assertions": assertions,
            "asyncTelemetry": sanitize_obj(async_tel),
            "workerConfig": sanitize_obj(worker_cfg),
            "verifierResult": sanitize_obj(verifier_res),
            "llmStats": sanitize_obj(llm_stats),
            "budgetSnapshot": sanitize_obj(budget_snap),
            "outputsSummary": sanitize_obj(
                {
                    "overallStatus": sc_report.get("overallStatus") if sc_report else None,
                    "findings": sc_report.get("findings") if sc_report else [],
                    "notificationEmail": email_doc,
                }
            ),
        }


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description="Unified External-Worker Async LLM Runner for Rippflow WASM Reference Apps"
    )
    p.add_argument("app", help="Reference application name")
    p.add_argument(
        "--mode",
        choices=["mock", "live"],
        default="mock",
        help="Execution mode: 'mock' (default, zero outbound LLM calls) or 'live' (explicit opt-in).",
    )
    p.add_argument(
        "--target",
        choices=["local", "edge", "cloud"],
        default="local",
        help="Execution target: 'local' (default), 'edge' (air-gapped offline only), or 'cloud' (unverified).",
    )
    p.add_argument(
        "--worker-url",
        default=None,
        help="Optional URL of an independently running `rf-llm-worker` process (e.g. http://127.0.0.1:8787).",
    )
    p.add_argument(
        "--provider",
        default=None,
        help="Required in --mode live (unless --worker-url set): bedrock | gemini | openai",
    )
    p.add_argument(
        "--model",
        default=None,
        help="Required in --mode live (unless --worker-url set): exact model or Bedrock inference profile ID",
    )
    p.add_argument(
        "--reviewer-provider",
        default=None,
        help="Required in --mode live for software-supply-chain-security: distinct reviewer provider",
    )
    p.add_argument(
        "--reviewer-model",
        default=None,
        help="Required in --mode live for software-supply-chain-security: distinct reviewer model ID",
    )
    p.add_argument(
        "--aws-profile",
        default=None,
        help="Optional AWS SSO/CLI profile name for Bedrock live mode",
    )
    p.add_argument(
        "--aws-region",
        default=None,
        help="Optional AWS region for Bedrock live mode (defaults to AWS_REGION/profile/us-east-1)",
    )
    p.add_argument(
        "--max-requests",
        type=int,
        default=6,
        help="Hard ceiling on live upstream LLM attempts (including retries) for this run (default: 6)",
    )
    p.add_argument(
        "--max-retries",
        type=int,
        default=1,
        help="Maximum pre-acceptance retries per logical live LLM call (0 or 1; default: 1)",
    )
    p.add_argument(
        "--max-input-tokens",
        type=int,
        default=4000,
        help="Hard per-request live input token ceiling (default: 4000)",
    )
    p.add_argument(
        "--max-output-tokens",
        type=int,
        default=1024,
        help="Hard per-request live output token ceiling (default: 1024)",
    )
    p.add_argument(
        "--estimated-spend-guardrail-usd",
        type=float,
        default=None,
        help="Estimated spend guardrail in USD using a uniform reference rate (NOT a verified provider dollar billing cap; default: 0.25)",
    )
    p.add_argument(
        "--max-spend-usd",
        type=float,
        default=0.25,
        help="Legacy alias for --estimated-spend-guardrail-usd (estimated reference rate guardrail, default: 0.25)",
    )
    p.add_argument(
        "--upstream-timeout-ms",
        type=int,
        default=None,
        help="Upstream provider HTTPS timeout ms inside external rf-llm-worker (500..120000; default: 30000)",
    )
    p.add_argument(
        "--live-http-timeout-ms",
        type=int,
        default=30000,
        help="Legacy alias for --upstream-timeout-ms (default: 30000)",
    )
    p.add_argument(
        "--control-offline",
        action="store_true",
        help="For equipment-diagnostics: run local deterministic MS-DEV-00001 control asserting 0 LLM calls",
    )
    p.add_argument(
        "--out-dir",
        default=None,
        help="Optional directory to write sanitized run-report.json",
    )
    return p


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    for binary in (MERIDIAN_GEN_BIN, RF_BROKER_BIN, RF_LLM_WORKER_BIN, RF_CERT_HARNESS_BIN):
        if not binary.is_file():
            raise SystemExit(
                f"ERROR: shared tool missing ({binary}). Run `scripts/rf-examples build` first."
            )
    rippflow_bin = find_rippflow()
    resolved = validate_args_and_target(args, rippflow_bin)
    out_dir_path = Path(args.out_dir).resolve() if args.out_dir else None
    print_startup_banner(resolved, out_dir_path)

    started_at = dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    app_dir = APPLICABLE_AI_APPS[args.app]
    digests = collect_app_digests(app_dir)

    with tempfile.TemporaryDirectory(prefix=f"rf-async-llm-{args.app}-") as tmp_str:
        scratch = Path(tmp_str)
        if args.app == "model-evaluation":
            case_res = run_model_evaluation(rippflow_bin, resolved, scratch)
        elif args.app == "software-engineering-agent":
            case_res = run_software_engineering_agent(rippflow_bin, resolved, scratch)
        elif args.app == "insurance-claims":
            case_res = run_insurance_claims(rippflow_bin, resolved, scratch)
        elif args.app == "equipment-diagnostics":
            case_res = run_equipment_diagnostics(
                rippflow_bin, resolved, scratch, control_offline=args.control_offline
            )
        elif args.app == "software-supply-chain-security":
            case_res = run_supply_chain_security(rippflow_bin, resolved, scratch)
        else:
            raise SystemExit(f"Unsupported app: {args.app}")

    completed_at = dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    llm_stats = case_res.get("llmStats") or {}
    recent = llm_stats.get("recentCalls") or []
    prompt_tokens = sum(
        int(c.get("promptTokens", (c.get("usage") or {}).get("promptTokens", 0))) for c in recent
    )
    completion_tokens = sum(
        int(c.get("completionTokens", (c.get("usage") or {}).get("completionTokens", 0)))
        for c in recent
    )
    total_tokens = sum(
        int(c.get("totalTokens", (c.get("usage") or {}).get("totalTokens", 0))) for c in recent
    )
    live_attempts_used = int(llm_stats.get("liveAttemptsUsed", 0))
    live_retries_used = sum(max(0, int(c.get("attemptsUsed", 1)) - 1) for c in recent)

    report = sanitize_obj(
        {
            "schemaVersion": 2,
            "architecture": "external_async_tool_llm_inference_worker",
            "startedAtUtc": started_at,
            "completedAtUtc": completed_at,
            "app": args.app,
            "target": resolved["target"],
            "mode": resolved["mode"],
            "provider": resolved["provider"],
            "model": resolved["model"],
            "reviewerProvider": resolved["reviewerProvider"],
            "reviewerModel": resolved["reviewerModel"],
            "awsProfile": resolved["awsProfile"],
            "awsRegion": resolved["awsRegion"],
            "credentialSource": resolved["credentialSource"],
            "hardEnforcedCeilings": {
                "maxRequests": resolved["limits"]["maxRequests"],
                "maxRetries": resolved["limits"]["maxRetries"],
                "maxInputTokens": resolved["limits"]["maxInputTokens"],
                "maxOutputTokens": resolved["limits"]["maxOutputTokens"],
                "upstreamTimeoutMs": resolved["limits"]["upstreamTimeoutMs"],
            },
            "estimatedSpendGuardrail": {
                "usd": resolved["limits"]["estimatedSpendGuardrailUsd"],
                "kind": "estimated_uniform_reference_rate_not_verified_billing_cap",
                "disclaimer": "Budget guardrail uses a uniform reference rate rather than provider-specific pricing; hard request and token ceilings are enforced strictly on every submitted upstream attempt.",
            },
            "wasmDigests": digests,
            "usageSummary": {
                "promptTokens": prompt_tokens,
                "completionTokens": completion_tokens,
                "totalTokens": total_tokens,
                "liveRequestsUsed": live_attempts_used,
                "liveAttemptsUsed": live_attempts_used,
                "liveRetriesUsed": live_retries_used,
                "liveFailures": int(llm_stats.get("malformedOutputCount", 0)),
                "costMeasurement": "unknown" if resolved["mode"] == "live" else "simulated_mock_rate_card",
                "billedCostUsd": None,
                "providerCostNotice": (
                    "Billed USD cost is reported as unknown unless a verified provider billing/pricing source is configured; token counts are provider-reported."
                    if resolved["mode"] == "live"
                    else "Deterministic mock run; zero real provider cost."
                ),
            },
            "result": case_res,
            "passed": bool(case_res.get("passed")),
        }
    )

    if out_dir_path is not None:
        out_dir_path.mkdir(parents=True, exist_ok=True)
        out_file = out_dir_path / "run-report.json"
        out_file.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"Wrote sanitized report: {out_file}")

    print(
        json.dumps(
            {
                "caseId": case_res["caseId"],
                "target": resolved["target"],
                "mode": resolved["mode"],
                "provider": resolved["provider"],
                "model": resolved["model"],
                "handlersBinding": case_res.get("handlersBinding"),
                "passed": report["passed"],
                "elapsedMs": case_res["elapsedMs"],
                "usageSummary": report["usageSummary"],
                "assertions": case_res.get("assertions"),
                "error": case_res.get("error"),
            },
            indent=2,
        )
    )
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
