#!/usr/bin/env python3
"""Deterministic + replay-aware order scoring handler for Rippflow dpv=3 workflows."""
import hashlib
import json
import sys


def handle(ctx: dict) -> dict:
    phase = ctx.get("phase", "")
    payload = ctx.get("payload") or {}
    rctx = ctx.get("replayContext") or {}
    anchor_ts = rctx.get("anchorTimestampMs", 0)

    if phase == "normalize_order":
        amount_cents = int(payload.get("amountCents", 10000))
        currency = str(payload.get("currency", "EUR")).upper()
        return {
            "outcome": "completed",
            "payload": {
                "orderId": str(payload.get("orderId", "ord-001")),
                "amountCents": amount_cents,
                "currency": currency,
                "anchorTimestampMs": anchor_ts,
            },
        }

    if phase == "score_risk":
        amount_cents = int(payload.get("amountCents", 10000))
        # Strictly pure function of payload + deterministic anchor timestamp (never wall clock / random)
        seed_input = f"{payload.get('orderId', 'ord-001')}:{amount_cents}:{anchor_ts}".encode()
        digest = hashlib.sha256(seed_input).hexdigest()
        risk_score = int(digest[:4], 16) % 100
        return {
            "outcome": "completed",
            "payload": {
                "riskScore": risk_score,
                "approved": risk_score < 95,
            },
        }

    if phase == "fetch_fx_rate":
        # Recorded nondeterministic read: engine persists receipt keyed by authoritative RF-ID-V2 op ID
        currency = str(payload.get("currency", "EUR")).upper()
        rates = {"USD": 1.0, "EUR": 1.08, "GBP": 1.27}
        return {
            "outcome": "completed",
            "payload": {
                "currency": currency,
                "usdRate": rates.get(currency, 1.0),
            },
        }

    if phase == "charge_customer":
        # Derive external payment idempotency key from authoritative RF-ID-V2 logicalOperationId
        logical_op_id = rctx.get("logicalOperationId") or ctx.get("requestId", "local")
        idempotency_key = f"rf-idem-v2:{logical_op_id}:1"
        return {
            "outcome": "completed",
            "payload": {
                "charged": True,
                "idempotencyKey": idempotency_key,
                "replayGeneration": rctx.get("replayGeneration", 0),
                "joinInput": payload,
            },
        }

    raise ValueError(f"Unsupported phase: {phase}")


def main() -> None:
    ctx = json.load(sys.stdin)
    sys.stdout.write(json.dumps(handle(ctx)) + "\n")


if __name__ == "__main__":
    main()
