#!/usr/bin/env python3
"""
Slim stateless `async_tool` (`tool: llm_inference`) launcher for Rippflow WASM reference apps.

Contract:
- Invoked by Rippflow CLI for any workflow phase declaring `type: async_tool`,
  `tool: llm_inference`, `service: llm_inference`.
- Reads the `AsyncToolRequest` JSON envelope from stdin (containing `operationId`,
  `callbackUrl`, ephemeral HMAC `callbackToken`, `inputs.input`, and `inputs.options`).
- Submits the envelope to the bound external `rf-llm-worker` (`POST {workerUrl}/v1/jobs/submit`),
  prints `{"outcome": "dispatched"}`, and exits 0 immediately so Rippflow releases active
  handler capacity (`workerCapacityReleased: true`) while inference runs asynchronously.
- Switching between local mock, local live (Bedrock/Gemini/OpenAI), and Cloud workers requires
  ONLY changing the deployment binding (`RF_LLM_WORKER_URL` / handler bindings), NEVER editing
  the workflow definition or WASM guests.
- Security: NEVER logs `callbackToken` or any provider credentials; NEVER falls back silently
  to mock when `RF_LLM_BINDING_MODE=external_worker` (live mode).
"""

from __future__ import annotations

import http.client
import json
import os
import subprocess
import sys
import tempfile
import time
import urllib.parse
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
RF_LLM_WORKER_BIN = REPO_ROOT / "shared" / "target" / "release" / "rf-llm-worker"


def post_json(url: str, payload: dict[str, Any], timeout: float = 5.0) -> tuple[int, dict[str, Any]]:
    parsed = urllib.parse.urlsplit(url)
    host = parsed.hostname or "127.0.0.1"
    port = parsed.port or (443 if parsed.scheme == "https" else 80)
    target = parsed.path or "/"
    if parsed.query:
        target = f"{target}?{parsed.query}"
    body = json.dumps(payload, separators=(",", ":")).encode("utf-8")
    headers = {
        "Content-Type": "application/json",
        "Content-Length": str(len(body)),
        "Connection": "close",
    }
    conn_cls = (
        http.client.HTTPSConnection if parsed.scheme == "https" else http.client.HTTPConnection
    )
    conn = conn_cls(host, port, timeout=timeout)
    try:
        conn.request("POST", target, body=body, headers=headers)
        resp = conn.getresponse()
        raw = resp.read().decode("utf-8", errors="replace")
        try:
            data = json.loads(raw) if raw.strip() else {}
        except Exception:
            data = {"raw": raw[:200]}
        return resp.status, data
    finally:
        conn.close()


def get_json(url: str, timeout: float = 3.0) -> tuple[int, dict[str, Any]]:
    parsed = urllib.parse.urlsplit(url)
    host = parsed.hostname or "127.0.0.1"
    port = parsed.port or (443 if parsed.scheme == "https" else 80)
    target = parsed.path or "/"
    if parsed.query:
        target = f"{target}?{parsed.query}"
    conn_cls = (
        http.client.HTTPSConnection if parsed.scheme == "https" else http.client.HTTPConnection
    )
    conn = conn_cls(host, port, timeout=timeout)
    try:
        conn.request("GET", target, headers={"Connection": "close"})
        resp = conn.getresponse()
        raw = resp.read().decode("utf-8", errors="replace")
        try:
            data = json.loads(raw) if raw.strip() else {}
        except Exception:
            data = {"raw": raw[:200]}
        return resp.status, data
    finally:
        conn.close()


def spawn_bundled_mock_oneshot(req: dict[str, Any]) -> None:
    """When running standalone local mock quick start without a pre-started worker,
    start an isolated background `rf-llm-worker --mode mock` strictly in mock mode
    (credentials stripped from child environment, zero outbound calls), submit this single job,
    and let it deliver the authenticated callback cleanly before shutting down."""
    if not RF_LLM_WORKER_BIN.is_file():
        raise RuntimeError(
            f"EXTERNAL_LLM_WORKER_UNAVAILABLE: bundled rf-llm-worker binary missing at {RF_LLM_WORKER_BIN}. Run `scripts/rf-examples build` first."
        )
    helper = (
        "import json, os, shutil, subprocess, sys, tempfile, time, urllib.request\n"
        "worker_bin, req_raw = sys.argv[1], sys.argv[2]\n"
        "tmp = tempfile.mkdtemp(prefix='rf-mock-oneshot-')\n"
        "addr_file = os.path.join(tmp, 'addr.txt')\n"
        "jobs_db = os.path.join(tmp, 'jobs.sqlite')\n"
        "clean_env = {k: v for k, v in os.environ.items() if not (k.startswith('AWS_') or k in ('OPENAI_API_KEY', 'GOOGLE_GEMINI_API_KEY', 'GEMINI_API_KEY', 'RF_LLM_WORKER_URL'))}\n"
        "proc = subprocess.Popen([worker_bin, '--bind', '127.0.0.1:0', '--mode', 'mock', '--jobs-db', jobs_db, '--addr-file', addr_file], env=clean_env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)\n"
        "try:\n"
        "    url = ''\n"
        "    for _ in range(150):\n"
        "        if os.path.isfile(addr_file):\n"
        "            url = open(addr_file).read().strip()\n"
        "            if url: break\n"
        "        time.sleep(0.02)\n"
        "    if url:\n"
        "        r = urllib.request.Request(url + '/v1/jobs/submit', data=req_raw.encode(), headers={'Content-Type': 'application/json'}, method='POST')\n"
        "        urllib.request.urlopen(r, timeout=5).read()\n"
        "        for _ in range(400):\n"
        "            st = json.loads(urllib.request.urlopen(url + '/v1/worker/stats', timeout=2).read())\n"
        "            if st.get('callbackDeliveries', 0) >= 1 or st.get('failedJobs', 0) >= 1 or st.get('timedOutJobs', 0) >= 1:\n"
        "                break\n"
        "            time.sleep(0.05)\n"
        "finally:\n"
        "    proc.terminate()\n"
        "    try: proc.wait(timeout=2)\n"
        "    except Exception: proc.kill()\n"
        "    shutil.rmtree(tmp, ignore_errors=True)\n"
    )
    subprocess.Popen(
        [sys.executable, "-c", helper, str(RF_LLM_WORKER_BIN), json.dumps(req)],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )


def main() -> int:
    req = json.load(sys.stdin)
    inputs = req.get("inputs") or {}
    upstream = inputs.get("input") or {}
    options = inputs.get("options") or {}

    binding_mode = os.environ.get("RF_LLM_BINDING_MODE", "local_mock").strip().lower()

    if binding_mode == "external_worker":
        worker_url = (
            os.environ.get("RF_LLM_WORKER_URL", "").strip()
            or str(upstream.get("workerUrl") or "").strip()
            or str(options.get("workerUrl") or "").strip()
        )
        if not worker_url:
            sys.stderr.write(
                "EXTERNAL_LLM_WORKER_UNAVAILABLE: RF_LLM_BINDING_MODE=external_worker requires RF_LLM_WORKER_URL pointing to a running `rf-llm-worker` process (refusing silent fallback to mock).\n"
            )
            return 1
        if os.environ.get("RF_LLM_REQUIRE_LIVE_WORKER", "").strip().lower() in ("1", "true", "yes"):
            try:
                hst, hbody = get_json(f"{worker_url.rstrip('/')}/health", timeout=3.0)
            except Exception as exc:
                sys.stderr.write(
                    f"EXTERNAL_LLM_WORKER_UNAVAILABLE: failed health check at {worker_url}/health: {exc}\n"
                )
                return 1
            if hst != 200 or not hbody.get("liveEnabled"):
                sys.stderr.write(
                    f"LIVE_WORKER_MODE_MISMATCH: expected live rf-llm-worker at {worker_url}, got mode={hbody.get('mode')!r} (refusing silent fallback to mock).\n"
                )
                return 1
    else:
        # Strict default local_mock binding: NEVER reads RF_LLM_WORKER_URL or live credentials!
        worker_url = (
            os.environ.get("RF_MOCK_LLM_WORKER_URL", "").strip()
            or str(upstream.get("mockWorkerUrl") or "").strip()
            or str(options.get("mockWorkerUrl") or "").strip()
        )
        if worker_url:
            try:
                hst, hbody = get_json(f"{worker_url.rstrip('/')}/health", timeout=3.0)
            except Exception as exc:
                sys.stderr.write(
                    f"MOCK_LLM_WORKER_UNAVAILABLE: failed health check at {worker_url}/health: {exc}\n"
                )
                return 1
            if hst != 200 or hbody.get("liveEnabled") is True or hbody.get("mode") != "mock":
                sys.stderr.write(
                    f"MOCK_MODE_LIVE_WORKER_BLOCKED: local_mock binding refused worker at {worker_url} reporting mode={hbody.get('mode')!r}.\n"
                )
                return 1

    if worker_url:
        submit_url = f"{worker_url.rstrip('/')}/v1/jobs/submit"
        try:
            status, body = post_json(submit_url, req, timeout=5.0)
        except Exception as exc:
            sys.stderr.write(
                f"EXTERNAL_LLM_WORKER_UNAVAILABLE: failed to submit job to {submit_url}: {exc}\n"
            )
            return 1
        if status not in (200, 202):
            code = body.get("code", f"HTTP_{status}")
            msg = body.get("message", "worker rejected async LLM job submission")
            sys.stderr.write(f"{code}: {msg}\n")
            return 1
        print(json.dumps({"outcome": "dispatched"}))
        return 0

    # Default local_mock binding: auto-dispatch via bundled deterministic mock worker (0 provider calls!)
    spawn_bundled_mock_oneshot(req)
    print(json.dumps({"outcome": "dispatched"}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
