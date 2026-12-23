import unittest
from pathlib import Path
import tempfile
import numpy as np
from handlers import editor
from handlers.tracking import overlay_change, layout_change, track
from handlers.chapters import chapters


class Tracking(unittest.TestCase):
    def test_fully_contained_only(self):
        from handlers.tracking import remove_contained

        def mask(a, b, x, w):
            return editor.event(
                a,
                b,
                "private",
                0.8,
                "BLUR",
                "P0",
                boxes=[[a, b, x, 10, w, 32]],
                tracked=True,
            )

        outer = mask(0, 2000, 100, 200)
        later = mask(500, 2100, 102, 190)
        shifted = mask(200, 1500, 120, 190)
        self.assertEqual(
            remove_contained(
                [
                    mask(0, 2000, 110, 180),
                    mask(300, 1200, 100, 198),
                    outer,
                    later,
                    shifted,
                ]
            ),
            [outer, shifted, later],
        )

    def test_corner(self):
        before = np.zeros((90, 160), float)
        after = before.copy()
        after[:24, :36:2] = 180
        self.assertTrue(overlay_change(after, before))
        self.assertTrue(layout_change(after, before))
        self.assertFalse(overlay_change(before, before))
        self.assertFalse(layout_change(before, before))
        rows = [
            dict(start=211080, text="first open up the desktop app"),
            dict(start=314200, text="welcome to Rippflow Studio"),
        ]
        self.assertEqual(
            chapters(rows, [207450], [[220000, 222400, "x"]], 400),
            "00:00 Introduction\n03:27 Studio onboarding\n05:11 The Studio welcome screen\n",
        )

    def test_shell_noise(self):
        def hit(conf, tail):
            words = [
                [
                    "5",
                    "1",
                    "1",
                    "1",
                    "1",
                    str(i),
                    str(i * 60 + 20),
                    "10",
                    "56",
                    "12",
                    str(conf),
                    v,
                ]
                for i, v in enumerate(["2@", "NOTES.md", tail])
            ]
            return editor.located_events(
                0, 1000, words, (640, 360), dict(video=dict(width=640, height=360))
            )[0]

        self.assertEqual(hit(29, "<<TXT")["priority"], "P2")
        self.assertEqual(hit(90, "<<TXT")["priority"], "P0")
        self.assertEqual(hit(29, "hello")["priority"], "P0")

    def test_relocation(self):
        import av

        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "demo.mp4"
            with av.open(str(path), "w") as out:
                st = out.add_stream("libx264", rate=20)
                st.cctx.width, st.cctx.height, st.cctx.pix_fmt = 320, 180, "yuv420p"
                for i in range(120):
                    arr = np.zeros((180, 320), np.uint8)
                    if 15 <= i < 45 or 60 <= i < 78:
                        arr[20:40, 30:110:4] = 255
                    if 78 <= i < 97:
                        arr[90:110, 150:230:4] = 255
                    for packet in st.encode(
                        av.VideoFrame.from_ndarray(arr, format="gray")
                    ):
                        out.mux(packet)
                for packet in st.encode():
                    out.mux(packet)
            hits = [
                editor.event(
                    t,
                    6000,
                    "private",
                    0.8,
                    "BLUR",
                    "P0",
                    boxes=[[t, 6000, x, y, 80, 20]],
                )
                for t, x, y in [(1500, 30, 20), (3400, 30, 20), (4200, 150, 90)]
            ]
            out = track(dict(path=str(path), start="0", duration=6000), hits, 3000, 2)
            self.assertEqual(len(out), 3)
            for e, (a, b, x) in zip(
                out, [(750, 2250, 30), (3000, 3900, 30), (3900, 4850, 150)]
            ):
                self.assertLessEqual(e["start"], a)
                self.assertGreaterEqual(e["end"], b)
                self.assertEqual(e["parameters"]["boxes"][0][2], x)
            self.assertLess(out[0]["end"], out[1]["start"])
