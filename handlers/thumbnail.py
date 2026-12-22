"""Render a trusted, topic-based SVG template locally. No footage or raw text."""

import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

# Order matters for walkthroughs with multiple subjects.
THEMES = [
    ("video editing", "Video", "Editing", "Automated", "▶"),
    ("retries", "When AI", "Needs a", "Retry", "↻"),
    ("cloud", "Shared", "Cloud", "with WASM", "☁"),
    ("agents", "Connect", "Local AI", "Agents", ">_"),
    ("secret", "Manage", "Your", "Secrets", "✱"),
    ("terminal", "Inside", "the Studio", "Terminal", ">_"),
    ("workflow", "See Your", "Workflow", "in Action", "↗"),
    ("", "Inside", "Rippflow", "Studio", ">_"),
]


def artwork(title):
    _, first, second, last, icon = next(t for t in THEMES if t[0] in title.lower())
    lines = []
    for i, line in enumerate((first, second, last)):
        size = min(149, int(1010 / max(len(line), 1)))
        color = "#7fffd4" if i == 2 else "#f5f8ff"
        lines.append(
            f'<text x="66" y="{274+i*144}" font-size="{size}" fill="{color}" font-weight="900" letter-spacing="-5">{line}</text>'
        )
    badge = (
        '<path d="M-34 -58 Q-34 -69 -23 -63 L65 -8 Q77 0 65 8 L-23 63 Q-34 69 -34 58Z" fill="#102037"/>'
        if icon == "▶"
        else f'<text x="0" y="34" text-anchor="middle" font-family="DejaVu Sans" font-size="108" font-weight="bold" fill="#102037">{icon}</text>'
    )
    template = Path(__file__).with_name("thumbnail.svg").read_text()
    return template.replace("<!--headline-->", "".join(lines)).replace(
        "<!--icon-->", badge
    )


def render(title, dest):
    with TemporaryDirectory(dir=dest.parent) as tmp:
        target = Path(tmp) / "thumbnail.jpg"
        subprocess.run(
            [
                "magick",
                "RSVG:-",
                "-strip",
                "-sampling-factor",
                "4:4:4",
                "-quality",
                "90",
                str(target),
            ],
            input=artwork(title).encode(),
            check=True,
            timeout=45,
        )
        target.replace(dest)
