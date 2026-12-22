import unittest
from tempfile import TemporaryDirectory
from pathlib import Path
from handlers.chapters import chapters, from_review, stamp
from handlers.editor import write, digest
from handlers.delivery import deliver


class Chapters(unittest.TestCase):
    def test_boundaries(self):
        self.assertEqual(
            chapters([], [10000, 20000], [], 30),
            "00:00 Introduction\n00:10 Scene 2\n00:20 Scene 3\n",
        )
        self.assertFalse(chapters([], [10000, 20000], [], 29.99))
        self.assertFalse(chapters([], [10000, 13000, 16000], [], 45))
        self.assertEqual(stamp(3723), "01:02:03")

    def test_source_and_cuts(self):
        with TemporaryDirectory() as d:
            o = Path(d)
            write(
                o / "transcript/transcript.corrected.json",
                [
                    dict(source="s2", start=11000, text="welcome tab"),
                    dict(source="s1", start=20000, text="secrets drawer"),
                    dict(source="s1", start=22000, text="named tabs"),
                    dict(
                        source="s1", start=43000, text="welcome tab private@example.com"
                    ),
                ],
            )
            write(
                o / "analysis/visual-analysis.json",
                {"s1": {"sceneStarts": [22000, 43000, 46000]}},
            )
            self.assertEqual(
                from_review(o, "s1", [[20000, 22000, "x"], [30000, 31000, "y"]], 60),
                "00:00 Introduction\n00:20 Scene 2\n00:40 The Studio welcome screen\n",
            )
            self.assertFalse(from_review(o, "s2", [], 60))

    def test_delivery(self):
        with TemporaryDirectory() as d:
            f = Path(d)
            job = dict(sources=[dict(id="s1", path="/raw/demo.mp4")])
            write(f / "verified.json", job)
            write(f / "request.json", dict(auto=True, snapshot=digest(job)))
            write(f / "rippflow.json", dict(status="completed"))
            write(f / "s1-edited.mp4", "mock")
            write(f / "s1.chapters.txt", "test")
            write(f / "demo-edited.chapters.txt", "original")
            (dest,) = deliver(f, f)
            self.assertEqual(dest.name, "demo-edited-2.mp4")
            self.assertEqual(dest.with_suffix(".chapters.txt").read_text(), "test")
            self.assertEqual((f / "demo-edited.chapters.txt").read_text(), "original")
