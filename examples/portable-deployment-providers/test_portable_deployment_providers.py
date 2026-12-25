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
        self.assertNotIn('get("payload") or {}', lambda_py)
        self.assertNotIn("input ?? {}", temporal_ts)
        fixtures = json.loads((proj / "fixtures.json").read_text(encoding="utf-8"))
        self.assertGreaterEqual(len(fixtures), 3)

    def test_lambda_wasm_adapter_preserves_falsy_json_payloads_and_packaged_binary_discovery(self) -> None:
        import importlib.util
        import os
        import tempfile
        from unittest import mock

        adapter_path = (
            HERE
            / "04-wasm-handler-portability-onboarding"
            / "adapters"
            / "aws-lambda"
            / "handler.py"
        )
        spec = importlib.util.spec_from_file_location("wasm_lambda_adapter_mod", adapter_path)
        assert spec is not None and spec.loader is not None
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)

        # 1. Envelope extraction must preserve falsy valid JSON values (`False`, `0`, `""`, `[]`, `None`) verbatim
        for falsy in (False, 0, "", [], None):
            envelope = {
                "requestId": "req-falsy-check",
                "service": "onboarding.provision_workspace",
                "phase": "provision_workspace",
                "payload": falsy,
            }
            self.assertIs(type(mod._extract_payload(envelope)), type(falsy))
            self.assertEqual(mod._extract_payload(envelope), falsy)
            self.assertIs(type(mod._extract_payload(falsy)), type(falsy))
            self.assertEqual(mod._extract_payload(falsy), falsy)

            captured_stdin = []

            def fake_run(cmd, *, input=None, **kwargs):
                captured_stdin.append((cmd, input))

                class _Proc:
                    returncode = 0
                    stdout = json.dumps({"ok": True, "outcome": "completed", "payload": falsy})
                    stderr = ""

                return _Proc()

            with mock.patch.object(mod.subprocess, "run", side_effect=fake_run):
                returned = mod.provision_workspace_handler(envelope, None)
            self.assertIs(type(returned), type(falsy))
            self.assertEqual(returned, falsy)
            self.assertEqual(json.loads(captured_stdin[0][1]), falsy)

        # 2. Packaged self-contained `bin/rippflow-wasm-host` discovery works in a clean PATH-less environment
        with tempfile.TemporaryDirectory() as tmp:
            tmp_dir = Path(tmp)
            bin_dir = tmp_dir / "bin"
            bin_dir.mkdir(parents=True, exist_ok=True)
            fake_bin = bin_dir / ("rippflow-wasm-host.exe" if os.name == "nt" else "rippflow-wasm-host")
            fake_bin.write_bytes(b"#!/bin/sh\nexit 0\n")
            fake_bin.chmod(0o755)

            fake_wasm_dir = tmp_dir / "wasm"
            fake_wasm_dir.mkdir(parents=True, exist_ok=True)
            fake_wasm = fake_wasm_dir / "local_parity_handlers.wasm"
            fake_wasm.write_bytes(b"\x00asm\x01\x00\x00\x00")

            copied_handler = tmp_dir / "handler.py"
            copied_handler.write_text(adapter_path.read_text(encoding="utf-8"), encoding="utf-8")
            spec2 = importlib.util.spec_from_file_location("clean_pkg_mod", copied_handler)
            assert spec2 is not None and spec2.loader is not None
            mod2 = importlib.util.module_from_spec(spec2)
            spec2.loader.exec_module(mod2)

            with mock.patch.dict(os.environ, {"PATH": ""}, clear=True):
                self.assertEqual(Path(mod2._resolve_wasm_host_bin()), fake_bin)
                self.assertEqual(Path(mod2._resolve_wasm_path()), fake_wasm)


if __name__ == "__main__":
    unittest.main()
