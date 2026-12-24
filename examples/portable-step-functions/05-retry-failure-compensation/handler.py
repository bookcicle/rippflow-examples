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
if service == "ledger-debitor":
    emit("completed", dict(payload, ledgerDebited=True))
elif service == "partner-gateway":
    if payload.get("simulateGatewayFailure"):
        sys.stderr.write("partner gateway unavailable\n")
        sys.exit(1)
    emit("completed", dict(payload, wireConfirmed=True, status="SETTLED"))
elif service == "ledger-compensator":
    emit("completed", dict(payload, ledgerRefunded=True, status="COMPENSATED"))
else:
    sys.stderr.write(f"unknown service: {service}\n")
    sys.exit(1)
