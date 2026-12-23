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
if service == "image-classifier":
    conf = int(payload.get("confidence", 0))
    route = "catalog_ready" if conf >= 80 else "quarantine"
    out = dict(payload, classification=route, outcome=route)
    emit(route, out)
elif service == "catalog-publisher":
    out = dict(payload, publishedCatalog=True, route="catalog")
    emit("completed", out)
elif service == "moderation-quarantine":
    out = dict(payload, publishedCatalog=False, route="quarantine")
    emit("completed", out)
else:
    sys.stderr.write(f"unknown service: {service}\n")
    sys.exit(1)
