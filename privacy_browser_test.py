"""Run after fixtures.sh and the Rippflow speech case. Never modify real decisions."""

from pathlib import Path
import tempfile, subprocess, sys, shutil, hashlib, numpy as np
from playwright.sync_api import sync_playwright, expect
from handlers import editor as e

with tempfile.TemporaryDirectory(dir="runs") as temp:
    root = Path(temp)
    o = root / "output"
    shutil.copytree("runs/fixture/output", o)
    e.O = o
    e.M = e.read(o / "manifest.json")
    e.C = e.read("config.json")
    src = e.M["sources"][0]
    original = (root / "checker.mkv").resolve()
    subprocess.run(
        [
            "ffmpeg",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=640x360:rate=10:duration=12",
            "-i",
            src["path"],
            "-map",
            "0:v:0",
            "-map",
            "1:a",
            "-c:v",
            "libx264",
            "-c:a",
            "copy",
            str(original),
        ],
        check=True,
    )
    src["path"] = str(original)
    src["sha256"] = hashlib.sha256(original.read_bytes()).hexdigest()
    e.write(o / "manifest.json", e.M)
    notes = [
        dict(
            source=src["id"],
            sha256=src["sha256"],
            start=100,
            end=2000,
            priority=level,
            reason=f"Check {region}",
            region=region,
            boxes=[[100, 2000, 0 if region == "sidebar" else 320, 0, 240, 240]],
        )
        for region, level in [("sidebar", "P0"), ("header", "P1")]
    ]
    with_cuts = "--cuts" in sys.argv
    if with_cuts:
        e.write(
            root / "cuts.local.json",
            [
                dict(
                    source="s1",
                    sha256=src["sha256"],
                    start=6000,
                    end=7000,
                    reason="Remove one silent second",
                )
            ],
        )
        for note in notes:
            note["start"] = 8100
            note["end"] = 10000
            note["boxes"][0][:2] = [8100, 10000]
    e.write(root / "privacy.local.json", notes)
    e.consolidate()
    e.ready()
    server = subprocess.Popen([sys.executable, "serve.py", root.name, "18769"])
    try:
        with sync_playwright() as pw:
            b = pw.chromium.launch(channel="chrome", headless=True)
            page = b.new_page()
            url = "http://127.0.0.1:18769"
            page.goto(url + "/#privacy")
            expect(page.locator("article")).to_have_count(2)
            expect(page.locator("#renderApproved")).to_be_disabled()
            page.locator("article > button").first.click()
            page.locator("video").evaluate(
                "(v)=>{v.pause();v.currentTime=9}"
                if with_cuts
                else "(v)=>{v.pause();v.currentTime=1}"
            )
            page.wait_for_timeout(400)
            assert page.locator("#mask").evaluate(
                "(c)=>c.getContext('2d').getImageData(0,0,c.width,c.height).data.some(x=>x>0)"
            )
            for i in range(2):
                card = page.locator("article").nth(i)
                card.get_by_text("Approve", exact=True).click()
                expect(card.locator("h2")).to_contain_text("approved")
            page.reload()
            expect(page.locator("article h2", has_text="approved")).to_have_count(2)
            assert len(page.request.get(url + "/approved-edits.json").json()) == 2
            if with_cuts:
                page.locator("#cuts").check()
                expect(page.locator("article")).to_have_count(1)
                page.get_by_text("Preview join", exact=True).click()
                page.get_by_text("Approve", exact=True).click()
                expect(page.locator("article h2")).to_contain_text("approved")
            page.once("dialog", lambda dialog: dialog.accept())
            page.locator("#renderApproved").click()
            try:
                expect(page.locator("#renderState")).to_contain_text(
                    "Rendered", timeout=20000
                )
            except Exception:
                for f in (o / "renders").glob("*/*"):
                    if f.suffix in [".log", ".json"]:
                        print(f, f.read_text()[:750])
                raise
            folder = next((o / "renders").glob("*/verified.json")).parent
            report = e.read(folder / "rippflow.json")
            print(report["requestId"], report["status"], report["invocations"])
            assert report["invocations"] == 3

            def frame(path, t):
                return (
                    np.frombuffer(
                        subprocess.check_output(
                            [
                                "ffmpeg",
                                "-v",
                                "error",
                                "-ss",
                                str(t),
                                "-i",
                                str(path),
                                "-frames:v",
                                "1",
                                "-pix_fmt",
                                "gray",
                                "-f",
                                "rawvideo",
                                "-",
                            ]
                        ),
                        dtype=np.uint8,
                    )
                    .reshape(360, 640)
                    .astype(float)
                )

            dst = folder / ("s1-edited.mkv" if with_cuts else "s1-blurred.mkv")
            diff = abs(
                frame(original, 9 if with_cuts else 1)
                - frame(dst, 8 if with_cuts else 1)
            )
            print(
                "Inside, outside, after",
                diff[:240, :240].mean(),
                diff[250:].mean(),
                abs(frame(original, 3) - frame(dst, 3)).mean(),
            )
            assert (
                diff[:240, :240].mean() > 5
                and diff[:240, 320:560].mean() > 5
                and diff[250:].mean() < 3
                and abs(frame(original, 3) - frame(dst, 3)).mean() < 3
            )
            assert hashlib.sha256(original.read_bytes()).hexdigest() == src["sha256"]
            if with_cuts:
                assert abs(frame(original, 11) - frame(dst, 10)).mean() < 3
                for track in [0, 1]:
                    pcm = subprocess.check_output(
                        [
                            "ffmpeg",
                            "-v",
                            "error",
                            "-i",
                            str(dst),
                            "-map",
                            f"0:a:{track}",
                            "-ac",
                            "1",
                            "-ar",
                            "48000",
                            "-f",
                            "s16le",
                            "-",
                        ]
                    )
                    assert abs(len(pcm) / 96000 - 11) < 0.1
            b.close()
    finally:
        server.terminate()
        server.wait()
print("Privacy filter and simultaneous blur approvals passed")
