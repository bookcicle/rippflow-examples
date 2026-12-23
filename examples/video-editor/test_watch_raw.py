import json
from pathlib import Path
from unittest import TestCase
from unittest.mock import patch
from tempfile import TemporaryDirectory
import watch_raw as w


class Watch(TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.raw = self.root / "Raw"
        self.raw.mkdir()
        (self.raw / "old.mp4").write_bytes(b"old")
        (self.root / "baseline.json").write_text(json.dumps(w.scan(self.raw)))
        self.records = w.load(self.root)
        self.calls = []
        self.exit = 0
        for key, fn in [
            ("duration", lambda p: 60 if p.stat().st_size else None),
            ("fingerprint", lambda p: p.read_bytes().hex()),
        ]:
            m = patch.object(w, key, fn)
            m.start()
            self.addCleanup(m.stop)

    def poll(self, t):
        def launch(path, log):
            self.calls.append(path.name)
            return self.exit

        w.tick(self.raw, self.root, self.records, t, launch)

    def test_existing_and_busy(self):
        (self.raw / "hidden.mp4").symlink_to(self.raw / "old.mp4")
        (self.raw / ".temp.mov").write_bytes(b"temp")
        (self.raw / "junk.txt").write_text("no")
        with (self.raw / "new take.MOV").open("wb") as f:
            f.write(b"demo")
            f.flush()
            self.poll(100)
            self.poll(140)
            self.assertFalse(self.calls)
            f.write(b"more")
        self.poll(150)
        self.poll(179)
        self.assertFalse(self.calls)
        self.poll(181)
        self.records = w.load(self.root)
        self.poll(240)
        self.assertEqual(self.calls, ["new take.MOV"])

    def test_pair_and_late_remux(self):
        (self.raw / "a.mkv").write_bytes(b"a")
        self.poll(100)
        (self.raw / "a.mp4").write_bytes(b"a")
        self.poll(120)
        self.poll(140)
        self.assertFalse(self.calls)
        self.poll(160)
        (self.raw / "b.mkv").write_bytes(b"b")
        self.poll(170)
        self.poll(201)
        (self.raw / "b.mp4").write_bytes(b"b")
        self.poll(205)
        self.poll(240)
        self.assertEqual(self.calls, ["a.mp4", "b.mkv"])

    def test_different_streams_and_replace(self):
        (self.raw / "a.mkv").write_bytes(b"a")
        (self.raw / "a.mp4").write_bytes(b"b")
        self.poll(100)
        self.poll(140)
        self.assertEqual(len(self.calls), 1)
        self.poll(160)
        self.assertEqual(set(self.calls), {"a.mkv", "a.mp4"})
        (self.raw / "old.mp4").write_bytes(b"replacement")
        self.poll(180)
        self.poll(220)
        self.assertEqual(self.calls[-1], "old.mp4")

    def test_retry_limit(self):
        self.exit = 1
        (self.raw / "a.mp4").write_bytes(b"demo")
        self.poll(100)
        self.poll(140)
        self.poll(150)
        self.assertEqual(len(self.calls), 1)
        self.poll(self.records["a.mp4"]["next"] + 1)
        self.poll(2**36)
        self.assertEqual(len(self.calls), 2)
        self.assertEqual(w.load(self.root)["a.mp4"]["status"], "failed")
