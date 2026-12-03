#!/usr/bin/env python3
"""External async_tool approval-gate launcher for Rippflow Reference App 01.

Rippflow invokes this adapter for the `human-approval-gate` (`type: async_tool`)
phase, supplying an `AsyncToolRequest` JSON payload on stdin containing an
ephemeral HMAC-authenticated `callbackToken` (`rfacb_v1_*`) and `callbackUrl`.

This adapter NEVER embeds workflow business logic (all planning, patching,
test orchestration, code review, and finalization live inside the sandboxed
`dist/handler.wasm` WASI 0.2 component). It strictly bridges Rippflow's
authenticated `async_tool` callback ingress with the local host capability
broker's `/v1/approvals/status` endpoint.
"""

from __future__ import annotations

import http.client
import json
import subprocess
import sys
import time
import urllib.parse
from typing import Any, Dict, Tuple


def http_json(
    method: str,
    url: str,
    body: Dict[str, Any] | None = None,
    timeout: float = 5.0,
) -> Tuple[int, Dict[str, Any]]:
    parsed = urllib.parse.urlsplit(url)
    host = parsed.hostname or "127.0.0.1"
    port = parsed.port or (443 if parsed.scheme == "https" else 80)
    target = parsed.path or "/"
    if parsed.query:
        target = f"{target}?{parsed.query}"

    payload_bytes = b""
    headers = {"Connection": "close"}
    if body is not None:
        payload_bytes = json.dumps(body, separators=(",", ":")).encode("utf-8")
        headers["Content-Type"] = "application/json"
        headers["Content-Length"] = str(len(payload_bytes))

    conn = http.client.HTTPConnection(host, port, timeout=timeout)
    try:
        conn.request(method, target, body=payload_bytes if body is not None else None, headers=headers)
        resp = conn.getresponse()
        raw = resp.read()
        try:
            data = json.loads(raw.decode("utf-8")) if raw else {}
        except Exception:
            data = {"raw": raw.decode("utf-8", errors="replace")}
        return resp.status, data
    finally:
        conn.close()


def poll_for_approval(broker_url: str, gate_id: str, deadline_s: float) -> Dict[str, Any] | None:
    encoded_gate = urllib.parse.quote(gate_id, safe="-_.~")
    status_url = f"{broker_url.rstrip('/')}/v1/approvals/status?gateId={encoded_gate}"
    while time.monotonic() < deadline_s:
        try:
            code, data = http_json("GET", status_url, timeout=2.0)
            if code == 200 and data.get("found") is True:
                return data
        except Exception:
            pass
        time.sleep(0.05)
    return None


def build_callback_payload(
    req: Dict[str, Any],
    upstream: Dict[str, Any],
    status_data: Dict[str, Any],
) -> Dict[str, Any]:
    record = status_data.get("record") or {}
    decision = str(record.get("decision") or "rejected")

    base = {
        "action": "async_callback",
        "tenantId": req["tenantId"],
        "workflowId": req["workflowId"],
        "phaseId": req["phaseId"],
        "iterationId": req["iterationId"],
        "operationId": req["operationId"],
        "dispatchGeneration": req["dispatchGeneration"],
        "expectedIssuedOwnershipEpoch": req["issuedOwnershipEpoch"],
        "expectedIssuedCellId": req["issuedCellId"],
        "callbackToken": req["callbackToken"],
    }

    if decision == "approved":
        merged = dict(upstream)
        merged["approval"] = record
        merged["approvalDuplicatesRejected"] = status_data.get("duplicatesRejected", 0)
        base["status"] = "COMPLETED"
        base["resultPayload"] = merged
    else:
        reason_code = "APPROVAL_CANCELLED" if decision == "cancelled" else "APPROVAL_REJECTED"
        base["status"] = "FAILED"
        base["failureReasonCode"] = reason_code
        base["failureMessage"] = (
            f"Human approval gate '{record.get('gateId', '')}' closed with decision '{decision}'"
        )
    return base


def deliver_callback(req: Dict[str, Any], test_duplicates: bool) -> None:
    inputs = req.get("inputs") or {}
    upstream = inputs.get("input") or {}
    broker_url = str(upstream.get("brokerUrl") or "").rstrip("/")
    gate_id = str(upstream.get("approvalGateId") or f"gate-{upstream.get('runId', req['workflowId'])}")
    callback_url = str(req["callbackUrl"])

    # Bound local wait cleanly inside callback expiration
    expires_ms = int(req.get("callbackExpiresAtEpochMs") or 0)
    now_ms = int(time.time() * 1000)
    remaining_s = max(1.0, min(55.0, (expires_ms - now_ms) / 1000.0)) if expires_ms > now_ms else 55.0
    deadline = time.monotonic() + remaining_s

    if not broker_url:
        fail_payload = {
            "action": "async_callback",
            "tenantId": req["tenantId"],
            "workflowId": req["workflowId"],
            "phaseId": req["phaseId"],
            "iterationId": req["iterationId"],
            "operationId": req["operationId"],
            "dispatchGeneration": req["dispatchGeneration"],
            "expectedIssuedOwnershipEpoch": req["issuedOwnershipEpoch"],
            "expectedIssuedCellId": req["issuedCellId"],
            "callbackToken": req["callbackToken"],
            "status": "FAILED",
            "failureReasonCode": "MISSING_BROKER_URL",
            "failureMessage": "approval_gate_adapter missing brokerUrl in upstream payload",
        }
        http_json("POST", callback_url, fail_payload)
        return

    status_data = poll_for_approval(broker_url, gate_id, deadline)
    if status_data is None:
        return

    cb_payload = build_callback_payload(req, upstream, status_data)
    first_status, first_body = http_json("POST", callback_url, cb_payload)

    if test_duplicates:
        # Exercise Rippflow's native local_async HMAC callback ingress deduplication,
        # mutated-replay conflict rejection (409), and invalid-token rejection (403)
        # while the ephemeral callback listener is still active.
        dup_status, dup_body = http_json("POST", callback_url, cb_payload)

        mutated = json.loads(json.dumps(cb_payload))
        if isinstance(mutated.get("resultPayload"), dict):
            mutated["resultPayload"]["tamperedField"] = "unauthorized-mutation"
        else:
            mutated["failureMessage"] = "tampered-message"
        conflict_status, conflict_body = http_json("POST", callback_url, mutated)

        forged = json.loads(json.dumps(cb_payload))
        forged["callbackToken"] = "rfacb_v1_forged_invalid_token_0000000000"
        unauth_status, unauth_body = http_json("POST", callback_url, forged)

        audit = {
            "gateId": gate_id,
            "operationId": req["operationId"],
            "firstDelivery": {"status": first_status, "body": first_body},
            "duplicateDelivery": {"status": dup_status, "body": dup_body},
            "mutatedReplay": {"status": conflict_status, "body": conflict_body},
            "forgedToken": {"status": unauth_status, "body": unauth_body},
        }
        http_json(
            "POST",
            f"{broker_url}/v1/artifacts/write-json",
            {"relPath": "local-async-callback-dedup.json", "data": audit},
        )


def main() -> int:
    raw = sys.stdin.read()
    req = json.loads(raw)

    if len(sys.argv) > 1 and sys.argv[1] == "--deliver-worker":
        deliver_callback(req, test_duplicates=False)
        return 0

    upstream = (req.get("inputs") or {}).get("input") or {}
    test_duplicates = bool(upstream.get("testLocalAsyncDuplicateCallback", False))

    if test_duplicates:
        # Run inline before emitting {"outcome": "dispatched"} so local_async keeps the
        # callback listener open across duplicate/conflict/forged replay checks.
        deliver_callback(req, test_duplicates=True)
    else:
        # Detach stdio pipes so Rippflow receives {"outcome": "dispatched"} immediately
        # and releases the launcher slot while keeping the worker in our process group
        # (ensuring automatic SIGKILL cleanup on workflow cancellation or timeout).
        proc = subprocess.Popen(
            [sys.executable, __file__, "--deliver-worker"],
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            close_fds=True,
        )
        assert proc.stdin is not None
        proc.stdin.write(raw.encode("utf-8"))
        proc.stdin.close()

    sys.stdout.write(json.dumps({"outcome": "dispatched"}) + "\n")
    sys.stdout.flush()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
