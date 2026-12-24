import hashlib
import json
import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent


class GeneratedDeploymentProjectTests(unittest.TestCase):
    def test_asl_definition_is_valid_standard_graph(self):
        asl = json.loads((ROOT / "workflow.asl.json").read_text(encoding="utf-8"))
        self.assertIn("StartAt", asl)
        self.assertIn("States", asl)
        self.assertIn(asl["StartAt"], asl["States"])

    def test_lockfile_digests_and_zero_rippflow_runtime_dependency(self):
        lock = json.loads((ROOT / "rippflow.lock").read_text(encoding="utf-8"))
        self.assertEqual(lock["workflowName"], "image-classification-routing")
        template = (ROOT / "template.yaml").read_text(encoding="utf-8")
        self.assertIn("AWS::StepFunctions::StateMachine", template)
        self.assertIn("StateMachineType: STANDARD", template)
        self.assertNotIn("StateMachineType: EXPRESS", template)
        for forbidden in ("rippflow.com", "CellStarterFunction", "CellOrchestratorFunction"):
            self.assertNotIn(forbidden, template)
        expected_asl_sha = lock["files"]["workflow.asl.json"]["generatedSha256"]
        actual_asl_sha = hashlib.sha256((ROOT / "workflow.asl.json").read_bytes()).hexdigest()
        self.assertEqual(expected_asl_sha, actual_asl_sha)


if __name__ == "__main__":
    unittest.main()
