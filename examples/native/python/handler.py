#!/usr/bin/env python3
"""Minimal Rippflow Native Handler reference (Python 3, stdlib only)."""

import json
import sys


def main() -> int:
    raw = sys.stdin.read().strip()
    if not raw:
        print("invalid RunnerContext JSON on stdin", file=sys.stderr)
        return 2
    ctx = json.loads(raw)
    payload = ctx.get("input") if isinstance(ctx, dict) else {}
    if not isinstance(payload, dict):
        payload = {}
    phase = str(ctx.get("phase") or "score") if isinstance(ctx, dict) else "score"
    order_id = str(payload.get("orderId") or "unknown")

    if payload.get("forceError") is True:
        print("simulated native python handler failure", file=sys.stderr)
        return 1

    if payload.get("requireRework") is True:
        outcome = {
            "status": "rework",
            "reason": "native_python_rework_requested",
            "output": {
                "runtime": "python-native",
                "phase": phase,
                "orderId": order_id,
                "accepted": False,
            },
        }
    else:
        outcome = {
            "status": "completed",
            "output": {
                "runtime": "python-native",
                "phase": phase,
                "orderId": order_id,
                "accepted": True,
            },
        }

    print(json.dumps(outcome))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
