# @rippflow-handler-classification: ADAPTED_HANDLER_EXECUTED
"""Customer-owned AWS Lambda WASI 0.2 hosting adapter reusing `local_parity_handlers.wasm` untouched."""
import hashlib
import json
import os
import pathlib
import subprocess

RIPPFLOW_HANDLER_CLASSIFICATION = "ADAPTED_HANDLER_EXECUTED"
REUSES_ORIGINAL_ARTIFACT = True
BUSINESS_LOGIC_REWRITTEN = False
PINNED_WASM_SHA256 = "b5906c13243095b346724bc326f113057021e1bb5f9c96a17f6e7afbf502acca"


def _invoke_wasm_service(service: str, default_phase: str, event, context=None):
    wasm_path = (
        pathlib.Path(__file__).resolve().parents[4]
        / "local-parity-reference"
        / "dist"
        / "local_parity_handlers.wasm"
    )
    actual_sha = hashlib.sha256(wasm_path.read_bytes()).hexdigest()
    if actual_sha != PINNED_WASM_SHA256:
        raise RuntimeError(f"Permanent:WasmDigestMismatch:{actual_sha}")

    host_bin = os.environ.get("RIPPFLOW_WASM_HOST_BIN") or os.environ.get("RIPPFLOW_NATIVE_BIN") or "rippflow"
    phase = os.environ.get("RIPPFLOW_STEP_ID") or default_phase
    attempt = os.environ.get("RIPPFLOW_LAMBDA_ATTEMPT") or "1"
    options_json = os.environ.get("RIPPFLOW_STATIC_OPTIONS_JSON") or "{}"
    exec_id = getattr(context, "aws_request_id", None) or "lambda-exec-1"

    proc = subprocess.run(
        [
            host_bin,
            "wasm",
            "invoke",
            "--wasm",
            str(wasm_path),
            "--sha256",
            PINNED_WASM_SHA256,
            "--service",
            service,
            "--phase",
            phase,
            "--execution-id",
            exec_id,
            "--attempt",
            str(attempt),
            "--guest-profile",
            "wasm-micro",
            "--options",
            options_json,
            "--stdin-payload",
            "--merge-context-mutations",
            "--json",
        ],
        input=json.dumps(event if event is not None else {}),
        text=True,
        capture_output=True,
        timeout=30,
    )
    parsed = json.loads(proc.stdout.strip())
    if parsed.get("ok"):
        out = parsed.get("payload", event)
        outcome = parsed.get("outcome") or "completed"
        if outcome != "completed" and isinstance(out, dict) and "outcome" not in out:
            out = {**out, "outcome": outcome}
        return out
    prefix = "Retryable" if parsed.get("retryable") else "Permanent"
    raise RuntimeError(f"{prefix}:{parsed.get('code', 'WasmError')}:{parsed.get('message', '')}")


def provision_workspace_handler(event, context=None):
    return _invoke_wasm_service("onboarding.provision_workspace", "provision_workspace", event, context)


def verify_kyc_handler(event, context=None):
    return _invoke_wasm_service("onboarding.verify_kyc", "verify_kyc", event, context)


def compensate_workspace_handler(event, context=None):
    return _invoke_wasm_service("onboarding.compensate_workspace", "compensate_workspace", event, context)


def activate_account_handler(event, context=None):
    return _invoke_wasm_service("onboarding.activate_account", "activate_account", event, context)
