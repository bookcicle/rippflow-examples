"""Public distribution checks. Report locations, never the matched data."""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import unittest

import yaml


ROOT = Path(__file__).resolve().parents[1]
SUITE = ROOT / "examples/local-parity-reference"
GUEST = SUITE / "dist/local_parity_handlers.wasm"
EVIDENCE = SUITE / "verification-evidence-integration.json"
FORBIDDEN = re.compile(
    rb"/(?:Users|home|private|var/folders|tmp)/|[A-Z]:[\\/]+Users[\\/]"
    rb"|(?<![a-f0-9])[a-f0-9]{40}(?![a-f0-9])"
    rb"|(?:revision|commit|gitSha)\W+[a-f0-9]{7,39}\b"
    rb"|(?:cli|core|git)[_-]?(?:revision|commit|sha|binarysha256)\b"
    rb"|(?:github\.com[/:]|git@)[^\s]+/[^\s]+"
    rb"|rippflow-(?:core|cli|docs|controller|orchestrator|starter|runner)\b",
    re.I,
)


def check_content(data, *, wasm=False):
    if wasm:
        # Rust's public standard library locations contain a compiler revision.
        data = re.sub(rb"/rustc/[a-f0-9]{40}/library/", b"/library/", data)
    data = data.replace(b'registry+https://github.com/rust-lang/crates.io-index"', b'"')
    if FORBIDDEN.search(data):
        raise ValueError("workstation path or source identifier")


def check_evidence(data, current_digest=None):
    if set(data) != {"schemaVersion", "wasmArtifactSha256", "realWasmRuns", "syntheticScenarios"}:
        raise ValueError("unexpected evidence fields")
    digest = data["wasmArtifactSha256"]
    if not re.fullmatch("[0-9a-f]{64}", digest) or current_digest and digest != current_digest:
        raise ValueError("guest digest mismatch")
    # Also inspect decoded JSON so escaped strings cannot conceal local paths.
    check_content(json.dumps(data).encode().replace(b"\\\\", b"\\"))
    if re.findall(r"(?<![a-f0-9])[a-f0-9]{64}(?![a-f0-9])", json.dumps(data), re.I) != [digest]:
        raise ValueError("only the guest fingerprint may be published")


class PublicExamples(unittest.TestCase):
    def test_tracked_suite(self):
        names = subprocess.check_output(
            ["git", "ls-files", "-z", "--", str(SUITE.relative_to(ROOT))], cwd=ROOT
        ).decode().rstrip("\0").split("\0")
        self.assertIn(str(EVIDENCE.relative_to(ROOT)), names)
        for name in names:
            path = ROOT / name
            with self.subTest(path=name):
                self.assertFalse(path.is_symlink())
                check_content(path.read_bytes(), wasm=path.suffix == ".wasm")

    def test_guest_integrity(self):
        guest = GUEST.read_bytes()
        self.assertTrue(guest.startswith(b"\0asm\r\0\1\0"))
        digest = hashlib.sha256(guest).hexdigest()
        manifests = list(SUITE.glob("0*/handlers.json"))
        self.assertEqual(len(manifests), 7)
        for path in manifests:
            handlers = json.loads(path.read_bytes())["handlers"]
            self.assertTrue(handlers)
            for handler in handlers.values():
                self.assertEqual((path.parent / handler["wasm"]).resolve(), GUEST)
                self.assertEqual(handler["wasmSha256"], digest)
        scale = yaml.safe_load((SUITE / "07-production-scale-simulation/workflow.yaml").read_bytes())
        pins = [phase["handlerSha256"] for phase in scale["phases"].values() if "handlerSha256" in phase]
        self.assertEqual(pins, [digest, digest])
        for path in SUITE.glob("verification-evidence*.json"):
            with self.subTest(path=path.name):
                # Earlier measurements describe earlier guest builds.
                check_evidence(json.loads(path.read_bytes()), digest if path == EVIDENCE else None)

    def test_rejects_embedded_paths_and_identifiers(self):
        for marker in (b"/" + b"home/example/src", b"X:" + br"\Users\example\src",
                       b"a" * 40, b"revision " + b"b" * 8, b"github." + b"com/org/repo"):
            with self.assertRaises(ValueError):
                check_content(b"\0asm\0" + marker + b"\0", wasm=True)

    def test_rejects_extra_fingerprints_and_stale_guest(self):
        data = json.loads(EVIDENCE.read_bytes())
        with self.assertRaises(ValueError):
            check_evidence(data, "0" * 64)
        with self.assertRaises(ValueError):
            check_evidence(dict(data, revision="test"))
        data["realWasmRuns"]["extra"] = "b" * 64
        with self.assertRaises(ValueError):
            check_evidence(data)


if __name__ == "__main__":
    unittest.main()
