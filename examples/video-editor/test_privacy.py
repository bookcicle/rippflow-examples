import json
import unittest
from handlers import editor as e


class PrivacyTests(unittest.TestCase):
    def test_icon_noise_and_labels(self):
        for text in [
            "@",
            "a@",
            "@bundle",
            "@dev",
            "Settings @ 0/2",
            "secret token",
            "Private customer internal",
            "password: ******",
            "token=redacted",
            "API key: hidden",
            "v1.2.3.4",
            "user@host",
            "customer ID",
            "key @\nexample.com",
        ]:
            with self.subTest(text=text):
                self.assertEqual(e.privacy_categories(text), [])

    def test_labels_without_values(self):
        examples = [
            ("presenter+demo@example.org", "email address"),
            ("demo.user @ example . org", "email address"),
            ("api_key: synthetic-test-fixture", "credential-like value"),
            ("client_secret=synthetic-fixture", "credential-like value"),
            ("customer_id: example-0123", "customer identifier"),
            ("02:00:00:00:00:01", "device address"),
            ("demo.internal", "infrastructure identifier"),
            ("192.168.10.12", "infrastructure identifier"),
        ]
        for text, label in examples:
            with self.subTest(label=label):
                events = e.privacy_events(100, 300, text)
                self.assertEqual(len(events), 1)
                self.assertEqual(events[0]["priority"], "P0")
                self.assertIn(label, events[0]["reason"])
                self.assertNotIn(text, json.dumps(events))

    def test_multiple_regions(self):
        rows = [
            dict(id=str(i), action=op, source="s1", start=0, end=500)
            for i, op in enumerate(["BLUR", "BLUR", "CUT"])
        ]
        e.conflicts(rows)
        # Masks are applied before time removal, so a cut can intersect them.
        self.assertTrue(all(not row["conflicts"] for row in rows))
        rows[2]["action"] = "KEEP"
        e.conflicts(rows)
        self.assertEqual(rows[0]["conflicts"], ["2"])
        self.assertEqual(rows[2]["conflicts"], ["0", "1"])

    def test_confirmed_sample_only(self):
        note = dict(
            priority="P0", start=100, end=200, source="s1", confirms="email address"
        )
        events = [
            (
                "visual",
                dict(source=src, start=t, reason="Potential private data • " + label),
            )
            for src, t, label in [
                ("s1", 101, "email address"),
                ("s2", 101, "email address"),
                ("s1", 200, "email address"),
                ("s1", 110, "device address"),
            ]
        ]
        self.assertEqual(e.link_manual_evidence(events, note), 1)
        self.assertEqual(
            [x.get("merged", False) for _, x in events], [True, False, False, False]
        )

    def test_blur_gate(self):
        import tempfile
        from pathlib import Path
        from handlers.blur import plan

        with tempfile.TemporaryDirectory() as d:
            o = Path(d) / "output"
            e.write(o / "READY", "ok")
            e.write(
                o / "manifest.json",
                {
                    "sources": [
                        dict(id="s1", duration=1000, video=dict(width=320, height=200))
                    ]
                },
            )
            items = [
                dict(
                    id="a",
                    source="s1",
                    action="BLUR",
                    start=0,
                    end=500,
                    parameters=dict(boxes=[[0, 500, 0, 0, 160, 100]]),
                )
            ]

            def update(status):
                rev = e.digest(items)
                e.write(o / "edits/proposed-edits.json", items)
                e.write(
                    o / "edits/decisions.json",
                    dict(
                        version=3,
                        revision=rev,
                        changes=dict(a=dict(start=0, end=500, status=status)),
                    ),
                )
                return rev

            for status in ("pending", "rejected"):
                with self.assertRaises(ValueError):
                    plan(o, update(status), 3)
            rev = update("approved")
            with self.assertRaises(ValueError):
                plan(o, rev, 2)
            self.assertEqual(len(plan(o, rev, 3)["masks"]["s1"]), 1)
            for boxes in [
                [],
                [[100, 500, 0, 0, 100, 100]],
                [[0, 500, 0, 0, 322, 100]],
                [[0, 500, 0, 0, "160", 100]],
            ]:
                items[0]["parameters"]["boxes"] = boxes
                with self.assertRaises(ValueError):
                    plan(o, update("approved"), 3)
