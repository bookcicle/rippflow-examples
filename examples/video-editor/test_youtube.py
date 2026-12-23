import unittest
from tempfile import TemporaryDirectory
from pathlib import Path
from handlers.youtube import draft, publish
from handlers.editor import write, digest
from handlers.delivery import deliver


class YouTube(unittest.TestCase):
    def test_isolation(self):
        with TemporaryDirectory() as d:
            root = Path(d)
            write(
                root / "transcript/transcript.corrected.json",
                [
                    dict(
                        source="s1",
                        start=0,
                        end=5000,
                        text="video editing workflow private@example.com",
                    ),
                    dict(source="s1", start=11000, end=12500, text="secrets drawer"),
                    dict(source="s2", start=14000, end=16000, text="shared cloud"),
                ],
            )
            publish(root, root, "s1", [[11000, 13000, "x"]], 17)
            title = (root / "s1.title.txt").read_text()
            desc = (root / "s1.description.txt").read_text()
            self.assertIn("Video Editing", title)
            self.assertIn("edit my own videos", desc)
            for x in ["secrets", "Shared Cloud", "private@example.com", "Chapters"]:
                self.assertNotIn(x, title + desc)
            self.assertFalse((root / "s1.chapters.txt").exists())

    def test_timestamps(self):
        block = "00:00 Introduction\n00:11 Named tabs\n00:24 Managing secrets\n"
        title, desc = draft([], [], block)
        self.assertTrue(desc.endswith(block))
        self.assertLessEqual(len(title), 100)
        huge = "".join(f"{i:02d}:00 Scene {i}\n" for i in range(600))
        _, desc = draft([], [], huge)
        self.assertLessEqual(len(desc), 5000)
        self.assertIn("00:00 Introduction", draft([], [], block)[1])
        self.assertTrue(
            all(
                line in huge.splitlines()
                for line in desc.split("Chapters\n")[1].splitlines()
            )
        )

    def test_matching_suffix(self):
        with TemporaryDirectory() as d:
            f = Path(d)
            job = dict(sources=[dict(id="s1", path="/raw/demo.mp4")])
            write(f / "verified.json", job)
            write(f / "request.json", dict(auto=True, snapshot=digest(job)))
            write(f / "rippflow.json", dict(status="completed"))
            write(f / "s1-edited.mp4", "mock")
            write(f / "demo-edited.title.txt", "prior")
            publish(f, f, "s1", [], 10)
            (dest,) = deliver(f, f)
            self.assertEqual(dest.name, "demo-edited-2.mp4")
            for ext in (".title.txt", ".description.txt", ".thumbnail.jpg"):
                self.assertEqual(
                    dest.with_suffix(ext).read_bytes(), (f / ("s1" + ext)).read_bytes()
                )
            self.assertEqual((f / "demo-edited.title.txt").read_text(), "prior")
