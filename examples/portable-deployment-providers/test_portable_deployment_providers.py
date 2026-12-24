import json
import subprocess
import sys
import unittest
from pathlib import Path

try:
    import yaml
except ImportError:
    yaml = None

HERE = Path(__file__).resolve().parent


class PortableDeploymentProvidersExampleSuite(unittest.TestCase):
    def test_all_yaml_and_json_files_are_strictly_valid_and_credential_free(self) -> None:
        forbidden = ("AKIA", "ASIA", "AWS_SECRET_ACCESS_KEY=", "TEMPORAL_API_KEY=", "RIPPFLOW_ACCESS_TOKEN=")
        for path in sorted(HERE.rglob("*")):
            if (
                not path.is_file()
                or "__pycache__" in path.parts
                or path.suffix in (".pyc", ".wasm")
                or path.name == "test_portable_deployment_providers.py"
            ):
                continue
            raw = path.read_text(encoding="utf-8")
            for marker in forbidden:
                self.assertNotIn(marker, raw, f"secret marker {marker} found in {path}")
            if path.suffix == ".json":
                parsed = json.loads(raw)
                self.assertIsInstance(parsed, (dict, list))
            elif path.suffix in (".yaml", ".yml") and yaml is not None:
                parsed = yaml.safe_load(raw)
                self.assertIsInstance(parsed, dict)

    def test_cross_provider_customer_onboarding_handler_pipeline(self) -> None:
        proj = HERE / "01-cross-provider-customer-onboarding"
        handler = proj / "handlers" / "onboarding_handler.py"
        payload = json.loads((proj / "input.json").read_text(encoding="utf-8"))

        for svc in ("onboarding.validate", "onboarding.provision", "onboarding.welcome_email"):
            proc = subprocess.run(
                [sys.executable, str(handler)],
                input=json.dumps({"service": svc, "payload": payload}),
                text=True,
                capture_output=True,
                check=True,
            )
            envelope = json.loads(proc.stdout)
            self.assertEqual(envelope["outcome"], "completed")
            payload = envelope["payload"]

        self.assertTrue(payload["validated"])
        self.assertEqual(payload["tenantNamespace"], "tenant-cust-onboarding-2026")
        self.assertTrue(payload["welcomeDispatched"])
        self.assertEqual(payload["onboardingStatus"], "ACTIVE")

        # Invalid input fails closed
        bad = subprocess.run(
            [sys.executable, str(handler)],
            input=json.dumps({"service": "onboarding.validate", "payload": {"customerId": "", "email": "bad"}}),
            text=True,
            capture_output=True,
        )
        self.assertNotEqual(bad.returncode, 0)
        self.assertIn("VALIDATION_ERROR", bad.stderr)

    def test_native_temporal_mode_b_project_preserves_aligned_task_queue_and_query(self) -> None:
        proj = HERE / "02-native-temporal-typescript-order"
        pkg = json.loads((proj / "package.json").read_text(encoding="utf-8"))
        self.assertEqual(pkg["dependencies"]["@temporalio/workflow"], "1.28.0")
        wf_ts = (proj / "src" / "workflows.ts").read_text(encoding="utf-8")
        worker_ts = (proj / "src" / "worker.ts").read_text(encoding="utf-8")
        client_ts = (proj / "src" / "client.ts").read_text(encoding="utf-8")
        self.assertIn("export async function processNativeOrderWorkflow", wf_ts)
        self.assertIn("defineQuery", wf_ts)
        self.assertIn("native-order-fulfillment-queue", worker_ts)
        self.assertIn("native-order-fulfillment-queue", client_ts)

    def test_fail_closed_global_pacing_fixture_declares_distributed_pacing(self) -> None:
        wf_raw = (HERE / "03-fail-closed-global-pacing" / "workflow.yaml").read_text(encoding="utf-8")
        self.assertIn("pacing:", wf_raw)
        self.assertIn("requestsPerSecond: 25", wf_raw)

    def test_wasm_handler_portability_onboarding_reuses_pinned_wasi_component(self) -> None:
        import hashlib

        proj = HERE / "04-wasm-handler-portability-onboarding"
        handlers = json.loads((proj / "handlers.json").read_text(encoding="utf-8"))["handlers"]
        self.assertEqual(len(handlers), 4)
        for svc, spec in handlers.items():
            wasm_file = (proj / spec["wasm"]).resolve()
            self.assertTrue(wasm_file.is_file(), f"missing WASM component for {svc}: {wasm_file}")
            digest = hashlib.sha256(wasm_file.read_bytes()).hexdigest()
            self.assertEqual(digest, spec["wasmSha256"])

        lambda_py = (proj / "adapters" / "aws-lambda" / "handler.py").read_text(encoding="utf-8")
        temporal_ts = (proj / "adapters" / "temporal" / "wasm_onboarding_activities.ts").read_text(encoding="utf-8")
        self.assertIn("@rippflow-handler-classification: ADAPTED_HANDLER_EXECUTED", lambda_py)
        self.assertIn("@rippflow-handler-classification: ADAPTED_HANDLER_EXECUTED", temporal_ts)
        fixtures = json.loads((proj / "fixtures.json").read_text(encoding="utf-8"))
        self.assertGreaterEqual(len(fixtures), 2)


if __name__ == "__main__":
    unittest.main()
