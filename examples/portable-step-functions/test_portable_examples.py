"""Automated verification of portable and native ASL Step Functions examples (offline, zero AWS credentials)."""
import json
from pathlib import Path
import subprocess
import unittest
import yaml

HERE = Path(__file__).resolve().parent

COMPATIBLE_DIRS = [
    "01-customer-onboarding",
    "02-document-processing",
    "03-image-classification-routing",
    "04-parallel-data-processing",
    "05-retry-failure-compensation",
    "06-conditional-approval-routing",
    "07-lambda-ai-processing",
]


class PortableStepFunctionsExamplesTest(unittest.TestCase):
    def test_compatible_examples_artifacts_and_local_handlers(self):
        for slug in COMPATIBLE_DIRS:
            ex = HERE / slug
            with self.subTest(example=slug):
                wf = yaml.safe_load((ex / "workflow.yaml").read_text())
                self.assertIn("phases", wf)
                asl = json.loads((ex / "expected/workflow.asl.json").read_text())
                self.assertIn("StartAt", asl)
                self.assertIn("States", asl)
                dep_asl = json.loads((ex / "deployment/workflow.asl.json").read_text())
                self.assertEqual(asl, dep_asl)
                cfn_text = (ex / "deployment/template.yaml").read_text()
                self.assertIn("AWS::StepFunctions::StateMachine", cfn_text)
                self.assertIn("StateMachineType: STANDARD", cfn_text)
                self.assertNotIn("EXPRESS", cfn_text)
                # Must also parse cleanly under standard PyYAML safe_load
                yaml.safe_load(cfn_text)
                lock = json.loads((ex / "deployment/rippflow.lock").read_text())
                self.assertEqual(lock["providerId"], "step-functions")
                compat = json.loads((ex / "compatibility.json").read_text())
                self.assertTrue(compat["compatibleForDeployment"])
                inp = json.loads((ex / "input.json").read_text())
                first_service = next(iter(wf["phases"].values()))["service"]
                proc = subprocess.run(
                    ["python3", str(ex / "handler.py")],
                    input=json.dumps({"service": first_service, "payload": inp}),
                    text=True,
                    capture_output=True,
                    check=True,
                )
                out = json.loads(proc.stdout)
                self.assertIn("outcome", out)
                self.assertIn("payload", out)

    def test_incompatible_pacing_example_blocks_step_functions(self):
        inc = HERE / "08-incompatible-global-pacing"
        wf = yaml.safe_load((inc / "workflow.yaml").read_text())
        self.assertIn("pacing", wf["controls"])
        rep = json.loads((inc / "expected-incompatibility.json").read_text())
        self.assertFalse(rep["ok"])
        self.assertEqual(rep["error"]["code"], "UNSUPPORTED_CAPABILITY")
        self.assertEqual(rep["error"]["exitCode"], 22)
        self.assertFalse((inc / "deployment").exists())

    def test_native_asl_example_preserves_provider_specific_constructs_without_workflow_yaml(self):
        nat = HERE / "09-native-asl-progressive-portability"
        self.assertFalse((nat / "workflow.yaml").exists())
        src_asl = json.loads((nat / "customer-order-flow.asl.json").read_text())
        exp_asl = json.loads((nat / "deployment/workflow.asl.json").read_text())
        self.assertEqual(src_asl, exp_asl)
        rep = json.loads((nat / "progressive-portability.json").read_text())
        self.assertEqual(rep["readiness"]["nativeDeployment"], "READY")
        self.assertEqual(rep["readiness"]["crossProviderPortability"], "PROVIDER_SPECIFIC")
        yaml.safe_load((nat / "deployment/template.yaml").read_text())


if __name__ == "__main__":
    unittest.main()
