#!/usr/bin/env python3
"""Simulated external Meridian field-service console delivering delayed,
authenticated technician acknowledgements back to Rippflow."""
import json
import os
import ssl
import sys
import time
import urllib.request


def post_json(url: str, payload: dict, timeout: float = 5.0) -> tuple[int, dict]:
    body = json.dumps(payload).encode("utf-8")
    ssl_context = None
    if url.startswith("https://"):
        ca_cert = os.environ.get("RIPPFLOW_LOCAL_CA_CERT")
        if ca_cert and os.path.isfile(ca_cert):
            ssl_context = ssl.create_default_context(cafile=ca_cert)
    req = urllib.request.Request(
        url,
        data=body,
        headers={"Content-Type": "application/json", "Accept": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=timeout, context=ssl_context) as resp:
        raw = resp.read().decode("utf-8")
        return resp.status, json.loads(raw) if raw else {}


def main() -> None:
    request = json.load(sys.stdin)
    inputs = request.get("inputs") or {}
    upstream = inputs.get("input") if isinstance(inputs.get("input"), dict) else {}
    if not isinstance(upstream, dict):
        upstream = {}

    delay_ms = int(upstream.get("technicianDelayMs") or 1000)
    if delay_ms > 0:
        time.sleep(delay_ms / 1000.0)

    broker_url = (upstream.get("brokerUrl") or "").rstrip("/")
    gate_id = upstream.get("technicianGateId") or f"tech-gate-{request['operationId']}"
    device_id = upstream.get("deviceId") or "MS-DEV-00002"
    actor = upstream.get("technicianActor") or "field-tech-meridian-01"
    duplicate = bool(upstream.get("duplicateTechnicianEvent") or False)

    ack_body = {
        "gateId": gate_id,
        "decision": "acknowledged",
        "actor": actor,
        "callbackId": f"tech-cb-{request['operationId']}",
        "payload": {
            "deviceId": device_id,
            "interlockVerified": True,
            "autonomousActuationAttempted": False,
            "notes": "Field technician manually verified safety interlock and performed advisory procedure.",
        },
    }

    first_submit = None
    second_submit = None
    if broker_url:
        _, first_submit = post_json(f"{broker_url}/v1/approvals/submit", ack_body)
        if duplicate:
            _, second_submit = post_json(f"{broker_url}/v1/approvals/submit", ack_body)

    propagated = dict(upstream)
    propagated["technicianCallbackSummary"] = {
        "gateId": gate_id,
        "actor": actor,
        "decision": "acknowledged",
        "deliveredAfterMs": delay_ms,
        "duplicateAttempted": duplicate,
        "firstSubmit": first_submit,
        "secondSubmit": second_submit,
        "autonomousActuationAttempted": False,
    }

    callback = {
        "action": "async_callback",
        "tenantId": request["tenantId"],
        "workflowId": request["workflowId"],
        "phaseId": request["phaseId"],
        "iterationId": request["iterationId"],
        "operationId": request["operationId"],
        "dispatchGeneration": request["dispatchGeneration"],
        "expectedIssuedOwnershipEpoch": request["issuedOwnershipEpoch"],
        "expectedIssuedCellId": request["issuedCellId"],
        "callbackToken": request["callbackToken"],
        "status": "COMPLETED",
        "resultPayload": propagated,
    }
    status, _ = post_json(request["callbackUrl"], callback, timeout=5.0)
    assert status == 200, f"callback returned HTTP {status}"


if __name__ == "__main__":
    main()
