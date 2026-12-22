import json, unittest, subprocess, tempfile, shutil, hashlib
from unittest.mock import patch
from pathlib import Path as P
from handlers import editor as e
from serve import save


class Tests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.o = P(self.temp.name)
        e.O = self.o
        e.C = e.read("config.json")
        e.hits = 0

    def test_manual_selection(self):
        with patch.object(P, "glob", side_effect=AssertionError):
            for job in [{}, {"file": " "}, {"files": []}, {"files": [{}]},
                        {"files": ["a.mov", ""]}, {"file": "a.mov", "files": ["b.mov"]}]:
                with self.subTest(job=job), self.assertRaises(ValueError):
                    e.selected_files(job)
        files = ["b.mov", {"path": "a.mkv", "track": 1}]
        self.assertEqual(e.selected_files({"files": files}), files)
        self.assertEqual(e.selected_files({"file": "a.mov"}), ["a.mov"])

    def test_repeated(self):
        r = dict(source="s1", text="Build the pipeline.")
        self.assertEqual(e.repeat([r, r]), [r])

    def test_invalid_model(self):
        for note in [
            None,
            dict(id="s1-0", start=-1, action="CUT", reason="x", priority="P1"),
            dict(id="s1-99", action="CUT", reason="x", priority="P1"),
        ]:
            with self.assertRaises((ValueError, TypeError)):
                e.validate(dict(assessment="", notes=[note]), {"s1-0"})

    def test_overlap(self):
        items = [
            dict(id=str(n), source="s1", start=n, end=n + 10, action="CUT")
            for n in [0, 4, 8]
        ]
        e.conflicts(items)
        self.assertEqual(e.saved(items), 18)
        self.assertEqual(len(items[0]["conflicts"]), 2)

    def test_offline(self):
        e.C.update(provider="other")
        with self.assertRaises(ValueError):
            e.infer("x")
        e.C.update(provider="ollama", maxUSD=-1)
        with self.assertRaises(ValueError):
            e.infer("x")

    def test_failure_retry(self):
        shutil.copytree("runs/fixture/output", self.o, dirs_exist_ok=True)
        e.C["llm"] = "unavailable-fixture-model"
        with patch.object(e, "infer", side_effect=TimeoutError) as fn:
            e.review("delivery")
            self.assertEqual(fn.call_count, 2)
            self.assertIn("rules", e.read(self.o / "reviews/delivery.json")["mode"])

    def test_approval(self):
        shutil.copytree("runs/fixture/output", self.o, dirs_exist_ok=True)
        d = self.o / "edits"
        s = e.read(d / "decisions.json")
        item = e.read(d / "proposed-edits.json")[0]
        s["changes"] = {
            item["id"]: dict(start=0, end=1000, status="approved", comment="ok")
        }
        save(self.o, s)
        self.assertEqual(e.read(d / "approved-edits.json")[0]["comment"], "ok")
        s["changes"][item["id"]]["end"] = 10000000
        with self.assertRaises(ValueError):
            save(self.o, s)

    def test_anomalies(self):
        f = self.o / "clip.wav"
        subprocess.run(
            [
                "ffmpeg",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "aevalsrc=2*sin(440*2*PI*t):d=1",
                "-af",
                "apad=pad_dur=3",
                str(f),
            ],
            check=True,
        )
        a = e.sound(dict(path=str(f), track=0, duration=4000))
        self.assertEqual(
            {x["reason"] for x in a["events"]}
            >= {"Extended pause", "Possible clipping"},
            True,
        )

    def test_multifile_resume(self):
        src = P("fixtures/intro test.mkv")
        original = hashlib.sha256(src.read_bytes()).digest()
        project = "multi-test"
        o = P("runs") / project / "output"
        p = self.o / "job.json"
        e.write(
            p,
            dict(
                project=project,
                provider="rules",
                files=[str(src), dict(path=str(src), track=1)],
            ),
        )

        def run():
            result = json.loads(
                subprocess.check_output(
                    [
                        "rippflow",
                        "run",
                        "--project",
                        "rippflow.yaml",
                        "--input",
                        str(p),
                        "--timeout-seconds",
                        "120",
                        "--json",
                    ]
                )
            )
            self.assertEqual(result["invocations"], 10)

        run()
        m = e.read(o / "manifest.json")
        self.assertEqual(m["sources"][1]["offset"], m["sources"][0]["duration"])
        rows = e.read(o / "transcript/transcript.raw.json")
        self.assertTrue(rows[0]["words"])
        self.assertEqual({r["source"] for r in rows}, {"s1"})
        (o / "READY").unlink()
        (o / "transcript/transcript.raw.json").unlink()
        run()
        self.assertEqual(e.read(o / "metrics/transcribe.json")["cacheHits"], 2)
        self.assertEqual(e.read(o / "transcript/transcript.raw.json"), rows)
        self.assertEqual(hashlib.sha256(src.read_bytes()).digest(), original)


if __name__ == "__main__":
    unittest.main()
