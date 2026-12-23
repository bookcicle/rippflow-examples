import unittest, tempfile
from pathlib import Path
from handlers.editor import write, digest
from handlers.blur import plan


class Cuts(unittest.TestCase):
    def test_selection(self):
        with tempfile.TemporaryDirectory() as d:
            o = Path(d) / "output"
            write(o / "READY", "ok")
            write(o / "manifest.json", dict(sources=[dict(id="s1", duration=3000)]))
            write(
                o / "transcript/transcript.raw.json",
                [dict(source="s1", words=[dict(start=300, end=400)])],
            )
            proposals = [
                dict(id=k, source="s1", action=op)
                for k, op in [("a", "CUT"), ("b", "TRIM"), ("c", "KEEP")]
            ]
            write(o / "edits/proposed-edits.json", proposals)
            rev = digest(proposals)

            def selected(a, b, status):
                changes = dict(
                    a=dict(start=a, end=b, status="approved"),
                    b=dict(start=1500, end=2000, status=status),
                    c=dict(status="approved"),
                )
                write(
                    o / "edits/decisions.json",
                    dict(revision=rev, version=1, changes=changes),
                )
                return plan(o, rev, 1)["cuts"]["s1"]

            self.assertEqual(
                selected(0, 300, "approved"), [[0, 300, "a"], [1500, 2000, "b"]]
            )
            self.assertEqual(selected(0, 300, "rejected"), [[0, 300, "a"]])
            for a, b in [(0, 350), (0, 1600), (0, 3001), (0, 3000)]:
                with self.assertRaises(ValueError):
                    selected(a, b, "approved")
