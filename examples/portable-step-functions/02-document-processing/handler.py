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
if service == "ocr-extractor":
    out = dict(payload, extractedWords=1280, detectedLanguage="en")
    emit("completed", out)
elif service == "schema-validator":
    out = dict(payload, schemaValid=True, documentClass="invoice")
    emit("completed", out)
elif service == "entity-indexer":
    out = dict(payload, indexedEntities=6, status="INDEXED")
    emit("completed", out)
else:
    sys.stderr.write(f"unknown service: {service}\n")
    sys.exit(1)
