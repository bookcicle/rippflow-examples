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
if service == "pii-redactor":
    emit("completed", dict(payload, piiRedacted=True, sanitizedPrompt=payload.get("prompt", "")))
elif service == "bedrock-inference-lambda":
    emit("completed", dict(payload, summary="Enterprise renewal includes 99.95% SLA and annual true-up.", model="claude-3-5-haiku"))
elif service == "safety-verifier":
    emit("completed", dict(payload, safetyPassed=True, status="READY_FOR_CUSTOMER"))
else:
    sys.stderr.write(f"unknown service: {service}\n")
    sys.exit(1)
