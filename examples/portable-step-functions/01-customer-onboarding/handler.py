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
if service == "kyc-verifier":
    out = dict(payload, kycVerified=True)
    emit("completed", out)
elif service == "workspace-provisioner":
    out = dict(payload, workspaceId="ws-" + payload.get("customerId", "demo"))
    emit("completed", out)
elif service == "welcome-notifier":
    out = dict(payload, welcomeSent=True, onboardingStatus="ACTIVE")
    emit("completed", out)
else:
    sys.stderr.write(f"unknown service: {service}\n")
    sys.exit(1)
