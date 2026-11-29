import json
from pathlib import Path
import subprocess
import sys
import unittest
import yaml

ROOT = Path(__file__).resolve().parent


class ReplayableOrderScoringTests(unittest.TestCase):
    def test_json_and_yaml_workflows_match_and_declare_dpv3_contracts(self):
        wf_json = json.loads((ROOT / "workflow.json").read_text())
        wf_yaml = yaml.safe_load((ROOT / "workflow.yaml").read_text())
        self.assertEqual(wf_json, wf_yaml)
        self.assertEqual(wf_json["durability"]["mode"], "replayable")
        replay = wf_json["durability"]["replay"]
        self.assertTrue(replay["requireExplicitHandlerSafety"])
        self.assertEqual(replay["joinPayloadContract"], "deterministic_canonical_v1")
        self.assertEqual(replay["checkpointPolicy"]["mode"], "adaptive_cost")
        for phase_name, phase in wf_json["phases"].items():
            self.assertIn("replaySafety", phase, f"{phase_name} must declare replaySafety")
            if phase["replaySafety"] == "deterministic_replay_safe":
                self.assertNotIn("role", phase)
                self.assertNotIn("isolationBoundary", phase)

    def test_pure_handler_is_deterministic_and_idempotency_key_survives_replay(self):
        base_ctx = {
            "tenantId": "acme",
            "requestId": "req-1",
            "correlationId": "req-1",
            "phase": "score_risk",
            "service": "order_handler",
            "payload": {"orderId": "ord-42", "amountCents": 25000},
            "replayContext": {
                "durabilityMode": "replayable",
                "replayGeneration": 0,
                "anchorStep": "normalize_order",
                "anchorTimestampMs": 1793000000000,
                "logicalOperationId": "rfidv2_score_1",
                "isReplay": False,
            },
        }
        r0 = subprocess.run(
            [sys.executable, str(ROOT / "handler.py")],
            input=json.dumps(base_ctx),
            text=True,
            capture_output=True,
            check=True,
        )
        replay_ctx = json.loads(json.dumps(base_ctx))
        replay_ctx["replayContext"]["replayGeneration"] = 3
        replay_ctx["replayContext"]["isReplay"] = True
        r3 = subprocess.run(
            [sys.executable, str(ROOT / "handler.py")],
            input=json.dumps(replay_ctx),
            text=True,
            capture_output=True,
            check=True,
        )
        self.assertEqual(json.loads(r0.stdout), json.loads(r3.stdout))

        charge_ctx = {
            "tenantId": "acme",
            "requestId": "req-1",
            "correlationId": "req-1",
            "phase": "charge_customer",
            "service": "order_handler",
            "payload": {"score_risk": {"riskScore": 12}, "fetch_fx_rate": {"usdRate": 1.08}},
            "replayContext": {
                "durabilityMode": "replayable",
                "replayGeneration": 2,
                "anchorStep": "normalize_order",
                "anchorTimestampMs": 1793000000000,
                "logicalOperationId": "rfidv2_charge_1",
                "isReplay": True,
            },
        }
        rc = subprocess.run(
            [sys.executable, str(ROOT / "handler.py")],
            input=json.dumps(charge_ctx),
            text=True,
            capture_output=True,
            check=True,
        )
        out = json.loads(rc.stdout)
        self.assertEqual(out["outcome"], "completed")
        self.assertEqual(out["payload"]["idempotencyKey"], "rf-idem-v2:rfidv2_charge_1:1")


if __name__ == "__main__":
    unittest.main()
