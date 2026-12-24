#!/usr/bin/env python3
"""Portable customer onboarding business logic shared unchanged across native Rippflow, Step Functions, and Temporal."""

import json
import sys


def run() -> int:
    envelope = json.loads(sys.stdin.read() or "{}")
    service = envelope.get("service", "")
    payload = envelope.get("payload") or {}

    if service == "onboarding.validate":
        email = str(payload.get("email", "")).strip()
        customer_id = str(payload.get("customerId", "")).strip()
        if not customer_id or "@" not in email:
            sys.stderr.write("VALIDATION_ERROR: customerId and valid email are required\n")
            return 1
        out = {
            "customerId": customer_id,
            "email": email.lower(),
            "planTier": payload.get("planTier", "standard"),
            "region": payload.get("region", "us-east-1"),
            "validated": True,
        }
        print(json.dumps({"outcome": "completed", "payload": out}))
        return 0

    if service == "onboarding.provision":
        out = {
            **payload,
            "tenantNamespace": f"tenant-{payload['customerId']}",
            "provisioned": True,
        }
        print(json.dumps({"outcome": "completed", "payload": out}))
        return 0

    if service == "onboarding.welcome_email":
        out = {
            **payload,
            "welcomeDispatched": True,
            "onboardingStatus": "ACTIVE",
        }
        print(json.dumps({"outcome": "completed", "payload": out}))
        return 0

    sys.stderr.write(f"unknown service: {service}\n")
    return 2


if __name__ == "__main__":
    raise SystemExit(run())
