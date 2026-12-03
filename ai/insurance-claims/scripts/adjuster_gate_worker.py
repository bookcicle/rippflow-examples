#!/usr/bin/env python3
"""External human-adjuster gate callback worker for Meridian Insurance Claims Processing.

Polls the local host-capability broker's `/v1/approvals/status` endpoint for an authorized
human adjuster decision (`approved`, `rejected`, or `cancelled`). If the configured SLA wait
window expires without human adjuster action, records an explicit `escalated_timeout` event
(NEVER autonomous approval) and delivers the authenticated Rippflow `async_callback`.
"""
import json
import os
import ssl
import sys
import time
import urllib.error
import urllib.request


def http_json(method: str, url: str, payload=None, timeout: float = 5.0):
    data = None
    headers = {"Accept": "application/json"}
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"

    ssl_context = None
    if url.startswith("https://"):
        ca_cert = os.environ.get("RIPPFLOW_LOCAL_CA_CERT")
        if ca_cert and os.path.isfile(ca_cert):
            ssl_context = ssl.create_default_context(cafile=ca_cert)

    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout, context=ssl_context) as resp:
            raw = resp.read().decode("utf-8")
            return resp.status, json.loads(raw) if raw else {}
    except urllib.error.HTTPError as exc:
        raw = exc.read().decode("utf-8") if exc.fp else ""
        try:
            parsed = json.loads(raw) if raw else {}
        except Exception:
            parsed = {"raw": raw}
        return exc.code, parsed


def main() -> None:
    request = json.load(sys.stdin)
    inputs = request.get("inputs") or {}
    upstream = inputs.get("input") or {}
    if not isinstance(upstream, dict):
        upstream = {}

    broker_url = str(upstream.get("brokerUrl", "")).rstrip("/")
    run_id = str(upstream.get("runId", request.get("workflowId", "run")))
    adjuster_gate_id = str(upstream.get("adjusterGateId", f"adjuster-{run_id}"))
    evidence_gate_id = str(upstream.get("evidenceGateId", f"evidence-{run_id}"))
    adapter_cfg = upstream.get("adjusterAdapterConfig") or {}
    if not isinstance(adapter_cfg, dict):
        adapter_cfg = {}

    poll_timeout_ms = int(adapter_cfg.get("pollTimeoutMs", 15000))
    poll_interval_ms = max(20, int(adapter_cfg.get("pollIntervalMs", 50)))
    delay_before_cb_ms = max(0, int(adapter_cfg.get("delayBeforeCallbackMs", 0)))
    simulate_duplicate = bool(adapter_cfg.get("simulateDuplicateCallback", False))
    duplicate_probe_file = adapter_cfg.get("duplicateProbeFile")
    ready_marker_file = adapter_cfg.get("readyMarkerFile")

    if ready_marker_file:
        with open(str(ready_marker_file), "w", encoding="utf-8") as fh:
            fh.write("polling\n")

    deadline = time.monotonic() + (poll_timeout_ms / 1000.0)
    record = None
    broker_dup_resp = None

    while time.monotonic() <= deadline:
        status, body = http_json(
            "GET",
            f"{broker_url}/v1/approvals/status?gateId={adjuster_gate_id}",
            timeout=3.0,
        )
        if status == 200 and body.get("found") is True and isinstance(body.get("record"), dict):
            record = body["record"]
            break
        time.sleep(poll_interval_ms / 1000.0)

    if record is None:
        # SLA deadline exceeded: escalate explicitly without autonomous approval.
        esc_payload = {
            "gateId": adjuster_gate_id,
            "decision": "escalated_timeout",
            "actor": "system:sla-escalation-timer",
            "callbackId": f"timeout-{run_id}",
            "payload": {
                "reason": "adjuster_sla_deadline_exceeded",
                "pollTimeoutMs": poll_timeout_ms,
                "autonomousApprovalAttempted": False,
            },
        }
        http_json("POST", f"{broker_url}/v1/approvals/submit", esc_payload, timeout=3.0)
        record = {
            "gateId": adjuster_gate_id,
            "decision": "escalated_timeout",
            "actor": "system:sla-escalation-timer",
            "callbackId": f"timeout-{run_id}",
            "deliveryCount": 1,
        }

    if delay_before_cb_ms > 0:
        time.sleep(delay_before_cb_ms / 1000.0)

    callback_url = request["callbackUrl"]

    if simulate_duplicate:
        # 1. Submit a conflicting duplicate external approval event to prove broker-side
        #    deduplication preserves the first committed adjuster decision and increments
        #    `duplicatesRejected`.
        dup_status, broker_dup_resp = http_json(
            "POST",
            f"{broker_url}/v1/approvals/submit",
            {
                "gateId": adjuster_gate_id,
                "decision": "rejected",
                "actor": "duplicate-external-callback",
                "callbackId": f"dup-{run_id}",
                "payload": {"duplicateAttempt": True},
            },
            timeout=3.0,
        )
        broker_dup_resp = {"httpStatus": dup_status, "body": broker_dup_resp}

        # 2. Deliver an unauthenticated rogue duplicate callback to Rippflow's callback ingress
        #    BEFORE the genuine callback to prove cryptographic fail-closed rejection (HTTP 403).
        rogue_cb = {
            "action": "async_callback",
            "tenantId": request["tenantId"],
            "workflowId": request["workflowId"],
            "phaseId": request["phaseId"],
            "iterationId": request["iterationId"],
            "operationId": request["operationId"],
            "dispatchGeneration": request["dispatchGeneration"],
            "expectedIssuedOwnershipEpoch": request["issuedOwnershipEpoch"],
            "expectedIssuedCellId": request["issuedCellId"],
            "callbackToken": "rfacb_v1_invalid_forged_duplicate_token",
            "status": "COMPLETED",
            "resultPayload": {"adjusterCallbackDecision": "rejected"},
        }
        rogue_status, rogue_body = http_json("POST", callback_url, rogue_cb, timeout=3.0)

        if duplicate_probe_file:
            probe = {
                "brokerDuplicateSubmission": broker_dup_resp,
                "rogueCallbackRejection": {"httpStatus": rogue_status, "body": rogue_body},
            }
            with open(str(duplicate_probe_file), "w", encoding="utf-8") as fh:
                json.dump(probe, fh, indent=2)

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
        "resultPayload": {
            "brokerUrl": broker_url,
            "runId": run_id,
            "adjusterGateId": adjuster_gate_id,
            "evidenceGateId": evidence_gate_id,
            "adjusterCallbackDecision": record.get("decision"),
            "adjusterActor": record.get("actor"),
            "callbackId": record.get("callbackId"),
            "llmMadeBindingDecision": False,
        },
    }

    first_status, _first_body = http_json("POST", callback_url, callback, timeout=5.0)
    if first_status != 200:
        raise RuntimeError(f"authenticated callback rejected: HTTP {first_status}")


if __name__ == "__main__":
    main()
