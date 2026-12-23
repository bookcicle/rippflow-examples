"""Generate description text on the edited timeline without copying private speech."""

import json
import re

# Trusted titles only. Never copy OCR, a file name or transcript into public text.
TOPICS = [
    ("retry an operation|rework after", "Retries, rework and recovery"),
    ("custom palette|customize .*visually|customize .*however", "Customizing Studio"),
    ("set up .*local agents|setting up .*agents", "Connecting local agents"),
    ("first open up the desktop app|first open studio", "Studio onboarding"),
    ("welcome tab|welcome screen|welcome to .*studio", "The Studio welcome screen"),
    ("your modern terminal|open .*terminal", "Using the terminal"),
    ("go to named tabs|create a named tab|call named tabs", "Named tabs"),
    ("special category for .*agents", "Running agents in the terminal"),
    ("called agent tabs", "Agent tabs"),
    ("command groups|group commands|multiple commands", "Grouping commands"),
    ("secrets drawer|next one is secrets|secrets vault", "Managing secrets"),
    (
        "back to .*workflow video editor|video editing workflow|workflow visualized from .*video editor",
        "The video editing workflow",
    ),
    (
        "topology of the workflow|visualize the workflow|this is .*visualize and",
        "Visualizing the workflow",
    ),
    ("how to link your device|linking your devices", "Preview of device linking"),
    ("shared cloud|wasm component", "Shared Cloud and WASM"),
    ("let.s get started|start the demo", "Getting started"),
    ("to recap|let.s recap|to wrap up", "Recap"),
]


def stamp(seconds):
    h, rest = divmod(seconds, 3600)
    return (f"{h:02d}:" if h else "") + f"{rest//60:02d}:{rest%60:02d}"


def chapters(rows, scenes, cuts, duration):
    def edited(t):
        if any(a <= t < b for a, b, _ in cuts):
            return None
        return (t - sum(b - a for a, b, _ in cuts if b <= t)) // 1000

    marks = {0: "Introduction"}
    transitions = [edited(t) for t in scenes]
    seen = set()
    for row in sorted(rows, key=lambda r: r["start"]):
        t = edited(row["start"])
        if t is None or t < 10 or t + 10 > duration or t - max(marks) < 10:
            continue
        for pattern, title in TOPICS:
            if title not in seen and re.search(pattern, row["text"], re.I):
                nearby = [
                    k
                    for k in transitions
                    if k is not None
                    and abs(k - t) <= 5
                    and k - max(marks) >= 10
                    and k + 10 <= duration
                ]
                marks[min(nearby, key=lambda k: abs(k - t)) if nearby else t] = title
                seen.add(title)
                break
    # Prefer named topics over nearby layout changes. Avoid rapid camera switches.
    count = 0
    for raw in sorted(scenes):
        t = edited(raw)
        if t is None or t + 10 > duration or any(abs(t - k) < 10 for k in marks):
            continue
        if duration >= 90 and any(abs(t - k) < 30 for k in marks):
            continue
        count += 1
        marks[t] = f"Scene {count+1}"
    if len(marks) < 3:
        return ""
    return "".join(f"{stamp(t)} {marks[t]}\n" for t in sorted(marks))


def from_review(output, source, cuts, duration):
    transcript = output / "transcript/transcript.corrected.json"
    visual = output / "analysis/visual-analysis.json"
    rows = json.loads(transcript.read_text()) if transcript.exists() else []
    analysis = json.loads(visual.read_text()) if visual.exists() else {}
    return chapters(
        [r for r in rows if r["source"] == source],
        analysis.get(source, {}).get("sceneStarts", []),
        cuts,
        duration,
    )
