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
if service == "order-normalizer":
    out = dict(payload, normalized=True)
    emit("completed", out)
elif service == "fraud-scorer":
    out = {"branch": "fraud", "fraudDecision": "ALLOW", "orderId": payload.get("orderId", "ord-770")}
    emit("completed", out)
elif service == "tax-calculator":
    out = {"branch": "tax", "taxCents": 1598, "orderId": payload.get("orderId", "ord-770")}
    emit("completed", out)
elif service == "settlement-joiner":
    branches = payload if isinstance(payload, list) else [payload]
    emit("completed", {"settled": True, "parallelBranchCount": len(branches), "branches": branches})
else:
    sys.stderr.write(f"unknown service: {service}\n")
    sys.exit(1)
