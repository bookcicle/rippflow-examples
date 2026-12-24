#!/usr/bin/env python3
import json
import sys


def emit(outcome: str, payload: dict) -> None:
    print(json.dumps({"outcome": outcome, "payload": payload}))
    sys.exit(0)


raw = json.loads(sys.stdin.read())
service = raw.get("service", "")
payload = raw.get("payload") if isinstance(raw, dict) and "payload" in raw else raw
if payload is None:
    payload = {}
if service == "policy-evaluator":
    budget = int(payload.get("budgetUsd", 0))
    tier = "fast_track" if budget <= 5000 else ("cooling_off" if budget <= 25000 else "denied")
    emit(tier, dict(payload, policyTier=tier, outcome=tier))
elif service == "auto-grant":
    emit("completed", dict(payload, approved=True, approver="policy-engine"))
elif service == "director-escalation":
    emit("completed", dict(payload, approved=True, approver="director-review"))
else:
    sys.stderr.write(f"unknown service: {service}\n")
    sys.exit(1)
