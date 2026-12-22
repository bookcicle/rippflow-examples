from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from PIL import Image
from handlers.thumbnail import THEMES, artwork, render
from handlers.youtube import publish


class Thumbnail(unittest.TestCase):
    def test_trusted_copy(self):
        for topic, *_ in THEMES:
            svg = artwork(topic + " <private@example.com>")
            self.assertNotIn("private@", svg)
            self.assertNotIn("<!--headline-->", svg)
        self.assertIn("Automated", artwork("Video editing with agents"))

    def test_output(self):
        with TemporaryDirectory() as d:
            target = Path(d) / "test.jpg"
            render("Video Editing", target)
            with Image.open(target) as im:
                self.assertEqual(im.size, (3840, 2160))
                self.assertEqual(im.format, "JPEG")
                im.verify()
            self.assertLess(target.stat().st_size, 2000000)

    def test_unavailable(self):
        with TemporaryDirectory() as d, patch(
            "handlers.youtube.render", side_effect=FileNotFoundError
        ):
            folder = Path(d)
            publish(folder, folder, "s1", [], 60)
            self.assertTrue((folder / "s1.title.txt").exists())
            self.assertFalse((folder / "s1.thumbnail.jpg").exists())
