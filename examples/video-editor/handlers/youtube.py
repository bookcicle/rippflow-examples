"""Local publishing drafts. Only fixed editorial phrases reach public copy."""

import re
import subprocess
import sys

if __package__:
    from .thumbnail import render
    from .chapters import TOPICS, from_review
    from .editor import read, write
else:
    from thumbnail import render
    from chapters import TOPICS, from_review
    from editor import read, write


def join(items):
    if len(items) < 3:
        return " and ".join(items)
    return ", ".join(items[:-1]) + ", and " + items[-1]


def draft(rows, cuts, chapters):
    # Use kept speech even when the clip is too short for YouTube chapters.
    speech = " ".join(
        r["text"]
        for r in rows
        if not any(a < r["end"] and b > r["start"] for a, b, _ in cuts)
    )
    topics = [label for pattern, label in TOPICS if re.search(pattern, speech, re.I)]
    video = "The video editing workflow" in topics
    retries = "Retries, rework and recovery" in topics
    agents = "Connecting local agents" in topics
    cloud = "Shared Cloud and WASM" in topics
    if video and agents:
        title = "Rippflow Studio Tour | Local AI Agents and My Video Editing Workflow"
    elif video:
        title = "How I Automate Video Editing with Rippflow Studio"
    elif retries:
        title = "How Rippflow Handles Retries and Rework in LLM Workflows"
    elif cloud:
        title = "Rippflow Shared Cloud: Running Workflows with WASM"
    else:
        focus = [t for t in topics if t not in ("Getting started", "Recap")]
        title = "Rippflow Studio" + (
            ": " + join(focus[:2]) if focus else " | A Developer Walkthrough"
        )

    paragraphs = []
    if retries:
        paragraphs.append(
            "What happens when an LLM gets one step wrong halfway through a long workflow? I explain how Rippflow handles retries, sends work back for revision, and picks up after a failure."
        )
    tasks = [
        phrase
        for topic, phrase in [
            ("Customizing Studio", "customize the workspace"),
            ("Connecting local agents", "connect local AI agents"),
            ("Using the terminal", "work in the terminal"),
            ("Named tabs", "save named tabs"),
            ("Grouping commands", "group commands I run together"),
            ("Managing secrets", "manage secrets"),
        ]
        if topic in topics
    ]
    if tasks:
        paragraphs.append("In Rippflow Studio, I show how I " + join(tasks) + ".")
    if video:
        body = "For a real example, I take you through the workflow I use to edit my own videos."
        if re.search("trim", speech, re.I) and re.search("human review", speech, re.I):
            body += " It trims pauses and gives me a chance to review the result before publishing."
        if "Visualizing the workflow" in topics:
            body += " You can follow each step in the workflow graph."
        paragraphs.append(body)
    elif "Visualizing the workflow" in topics:
        paragraphs.append(
            "I open the workflow graph to show how the steps fit together."
        )
    if cloud:
        paragraphs.append(
            "I explain where WASM fits into Rippflow Shared Cloud."
            if not re.search("native python", speech, re.I)
            else "I also explain why I can use native Python locally and where WASM fits into Rippflow Shared Cloud."
        )
    if "Preview of device linking" in topics:
        paragraphs.append("I give a quick preview of device linking, too.")
    if not paragraphs:
        paragraphs.append("Join me for a developer walkthrough of Rippflow Studio.")
        if topics:
            paragraphs.append(
                "In this video I cover " + join([t.lower() for t in topics]) + "."
            )
    paragraphs.append(
        "What would you like to automate with Rippflow? Let me know in the comments."
    )
    if chapters:
        block = "Chapters\n" + chapters.rstrip()
        # Keep whole timestamps, even for unusually long screen recordings.
        if len(block) > 3800:
            lines = chapters.splitlines()
            step = (len(block) + 3499) // 3500
            block = "Chapters\n" + "\n".join(lines[::step])
        paragraphs.append(block)
    return title, "\n\n".join(paragraphs) + "\n"


def publish(output, folder, sid, cuts, duration):
    text = from_review(output, sid, cuts, duration)
    path = output / "transcript/transcript.corrected.json"
    rows = [r for r in read(path) if r["source"] == sid] if path.exists() else []
    title, description = draft(rows, cuts, text)
    if text:
        write(folder / (sid + ".chapters.txt"), text)
    write(folder / (sid + ".title.txt"), title)
    write(folder / (sid + ".description.txt"), description)
    try:
        render(title, folder / (sid + ".thumbnail.jpg"))
    except (OSError, subprocess.SubprocessError) as error:
        print(
            f"Thumbnail unavailable for {sid} ({type(error).__name__}). Check ImageMagick RSVG support.",
            file=sys.stderr,
        )
