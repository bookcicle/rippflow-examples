import tempfile
import unittest
from pathlib import Path
from handlers.editor import digest, write, read
from handlers.blur import plan, graph


class Export(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.o = Path(tmp.name) / "output"
        write(self.o / "READY", "ready")
        write(
            self.o / "manifest.json",
            dict(
                sources=[
                    dict(id="s1", duration=5000, video=dict(width=200, height=100))
                ]
            ),
        )
        write(self.o / "transcript/transcript.raw.json", [])
        proposals = [
            dict(id="a", source="s1", action="TRIM", start=0, end=500),
            dict(id="b", source="s1", action="CUT", start=800, end=900),
            dict(
                id="c",
                source="s1",
                action="BLUR",
                parameters=dict(boxes=[[1000, 2000, 20, 20, 60, 24]]),
                priority="P0",
                start=1000,
                end=2000,
            ),
            dict(
                id="d",
                source="s1",
                action="BLUR",
                start=3000,
                end=4000,
                parameters=dict(boxes=[[3000, 4000, 2, 2, 50, 50]]),
            ),
        ]
        self.rev = digest(proposals)
        write(self.o / "edits/proposed-edits.json", proposals)
        write(self.o / "edits/balanced.json", dict(ids=["a"]))
        self.file = self.o / "edits/decisions.json"
        write(self.file, dict(revision=self.rev, version=0, changes={}))

    def test_auto(self):
        result = plan(self.o, self.rev, 0, auto=True)
        self.assertEqual(result["cuts"]["s1"], [[0, 500, "a"]])
        filters = graph(result["masks"]["s1"])
        self.assertNotIn("drawbox", filters)
        self.assertIn("crop=60:24:20:20", filters)
        self.assertIn("boxblur", filters)
        self.assertEqual(read(self.file)["changes"], {})
        with self.assertRaises(ValueError):
            plan(self.o, self.rev, 0)

    def test_review(self):
        state = read(self.file)
        state["changes"] = {"a": dict(status="rejected")}
        write(self.file, state)
        self.assertFalse(plan(self.o, self.rev, 0, auto=True)["cuts"])
        state["changes"] = {"b": dict(status="approved", start=820, end=900)}
        write(self.file, state)
        self.assertEqual(
            plan(self.o, self.rev, 0, auto=True)["cuts"]["s1"], [[820, 900, "b"]]
        )
        with self.assertRaises(ValueError):
            plan(self.o, self.rev, 1, auto=True)

    def test_unlocated(self):
        path = self.o / "edits/proposed-edits.json"
        proposals = read(path)
        proposals[2].update(action="MANUAL_REVIEW", parameters={})
        write(path, proposals)
        rev = digest(proposals)
        write(self.file, dict(revision=rev, version=0, changes={}))
        with self.assertRaisesRegex(ValueError, "no localized mask"):
            plan(self.o, rev, 0, auto=True)
        with self.assertRaises(ValueError):
            graph([[0, 500, 0, 0, 0, 0, "c"]])

    def test_coordinates(self):
        from handlers.editor import located_events

        def word(x, text, line="1"):
            return ["5", "1", "1", "1", line, "1", str(x), "30", "20", "8", "95", text]

        source = dict(video=dict(width=800, height=400))
        rows = [word(25, "name"), word(45, "@"), word(65, "example.org")]
        events = located_events(100, 300, rows, (400, 200), source)
        self.assertEqual(
            events[0]["parameters"]["boxes"], [[100, 300, 40, 50, 140, 36]]
        )
        self.assertNotIn("example.org", str(events))
        rows[-1][4] = "2"
        self.assertFalse(located_events(100, 300, rows, (400, 200), source))
