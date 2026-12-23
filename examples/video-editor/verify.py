"""Audit completed project artifacts without printing private content."""

from handlers.editor import read, P, roles, saved, digest
import sys, hashlib, collections

o = P("runs") / sys.argv[1] / "output"
m = read(o / "manifest.json")
durations = {s["id"]: s["duration"] for s in m["sources"]}
offset = 0
for s in m["sources"]:
    assert s["offset"] == offset
    with open(s["path"], "rb") as src:
        assert hashlib.file_digest(src, "sha256").hexdigest() == s["sha256"]
    offset += s["duration"]
    assert (o / "review" / (s["id"] + ".mp4")).stat().st_size > 0
    assert list((o / "review/thumbnails").glob(s["id"] + "-*.jpg"))
assert offset == m["duration"]
for f in [
    "READY",
    "review/index.html",
    "executive-summary.md",
    "transcript/subtitles.srt",
    "transcript/subtitles.vtt",
    "transcript/transcript.md",
    *[f"analysis/{k}-report.md" for k in ["audio", "visual"]],
    *[
        f"publishing/{k}.md"
        for k in ["chapters", "youtube-description", "proposed-titles", "social-clips"]
    ],
    *[f"reviews/{k}.md" for k in roles],
]:
    assert (o / f).is_file(), f
raw = read(o / "transcript/transcript.raw.json")
corrected = read(o / "transcript/transcript.corrected.json")
assert len(raw) == len(corrected)
for r, c in zip(raw, corrected):
    assert dict(r, text=c["text"]) == c
    assert 0 <= r["start"] < r["end"] <= durations[r["source"]]
    for w in r["words"]:
        assert 0 <= w["start"] <= w["end"] <= durations[r["source"]]
edits = read(o / "edits/proposed-edits.json")
assert len(edits) == len({e["id"] for e in edits})
for e in edits:
    assert 0 <= e["start"] < e["end"] <= durations[e["source"]]
    assert 0 <= e["confidence"] <= 1 and e["priority"] in ["P0", "P1", "P2", "P3"]
    if e["action"] in ["CUT", "TRIM"]:
        assert not any(
            w["start"] < b < w["end"]
            for r in raw
            if r["source"] == e["source"]
            for w in r["words"]
            for b in [e["start"], e["end"]]
        )
for k in ["light", "balanced", "concise"]:
    p = read(o / f"edits/{k}.json")
    assert p["duration"] == offset - saved([e for e in edits if e["id"] in p["ids"]])
    print(k, p["duration"])
assert read(o / "edits/decisions.json")["revision"] == digest(edits)
assert all(e["status"] == "approved" for e in read(o / "edits/approved-edits.json"))
report = read(o / "run-report.json")
assert len(report["stages"]) == 10 and report["status"] == "review-ready"
print(
    len(raw),
    "segments",
    sum(len(r["words"]) for r in raw),
    "words",
    len(edits),
    "proposals",
    dict(collections.Counter(e["priority"] for e in edits)),
)
print({k: v["mode"] for k, v in report["reviews"].items()})
if len(sys.argv) > 2:
    result = read(sys.argv[2])
    assert result["status"] == "completed" and result["invocations"] == 10
    resumed = [
        e["phase"] for e in result["events"] if e["event"] == "async_tool_resumed"
    ]
    assert set(resumed) == set(roles + ["transcribe", "visual", "audio"])
    print(result["requestId"], len(resumed), "async resumptions")
