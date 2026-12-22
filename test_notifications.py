import unittest
from pathlib import Path
import tempfile
import numpy as np
from handlers.notifications import card, Notices
from handlers.editor import event
from handlers.tracking import track
from handlers.blur import graph


class NotificationTests(unittest.TestCase):
    def frame(self):
        a = np.full((360, 640), 24, np.uint8)
        a[:48, 220:420] = 95
        a[5:13:2, 240:360] = 210
        a[28:38:2, 245:399] = 215
        return a

    def test_local_card(self):
        a = self.frame()
        x, y, w, h = card(a[:120])
        self.assertLess(x, 220)
        self.assertGreater(x + w, 420)
        self.assertLess(h, 80)
        a[:48, 220:420] = 95
        self.assertIsNone(card(a[:120]))
        a[:48, :] = 120
        self.assertIsNone(card(a[:120]))

    def test_stable_and_moving(self):
        import av

        with tempfile.TemporaryDirectory() as d:
            for changed in (False, True):
                path = Path(d) / f"{changed}.mp4"
                with av.open(str(path), "w") as out:
                    st = out.add_stream("libx264", rate=10)
                    st.cctx.width, st.cctx.height, st.cctx.pix_fmt = 640, 360, "yuv420p"
                    for i in range(70):
                        a = (
                            self.frame()
                            if 20 <= i < 45
                            else np.full(
                                (360, 640), 100 if changed and i >= 45 else 24, np.uint8
                            )
                        )
                        for packet in st.encode(
                            av.VideoFrame.from_ndarray(a, format="gray")
                        ):
                            out.mux(packet)
                    for packet in st.encode():
                        out.mux(packet)
                n = Notices()
                with av.open(str(path)) as m:
                    for i, f in enumerate(m.decode(video=0)):
                        if not i % 4:
                            n.observe(i * 100, f)
                s = dict(path=str(path), start="0", duration=7000)
                (hit,) = n.events(s, event)
                self.assertEqual(hit["priority"], "P0")
                self.assertLess(hit["start"], 2000)
                self.assertGreater(hit["end"], 4500)
                self.assertEqual("restoreMs" in hit["parameters"], not changed)
                self.assertEqual(track(s, [hit], 12000, 2), [hit])
                filters = graph(
                    [[*hit["parameters"]["boxes"][0], "toast"]],
                    {} if changed else {"toast": 1},
                )
                self.assertIn("boxblur" if changed else "trim=end_frame=1", filters)
