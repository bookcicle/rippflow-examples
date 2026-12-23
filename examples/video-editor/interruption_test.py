"""Terminate only our own fixture CLI, then recover with a fresh Rippflow run."""

import json, subprocess, time, uuid, sys
from pathlib import Path
from handlers.editor import read, write

name = "interrupt-" + uuid.uuid4().hex[:8]
out = Path("runs") / name / "output"
src = Path("fixtures") / (name + ".mkv")
# Unique container metadata forces a cold cache.
subprocess.run(
    [
        "ffmpeg",
        "-v",
        "error",
        "-i",
        "fixtures/intro test.mkv",
        "-map",
        "0",
        "-c",
        "copy",
        "-metadata",
        "title=" + name,
        str(src),
    ],
    check=True,
)
job = Path("fixtures") / (name + ".json")
write(job, dict(project=name, file=str(src), provider="rules"))
cmd = [
    "rippflow",
    "run",
    "--project",
    "rippflow.yaml",
    "--input",
    str(job),
    "--timeout-seconds",
    "90",
    "--json",
]
with subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as p:
    for _ in range(500):
        if (out / "transcribe.lock").exists():
            break
        time.sleep(0.01)
    assert p.poll() is None
    p.terminate()
    p.wait(timeout=10)
assert not (out / "READY").exists()
for _ in range(500):
    if (out / "metrics/transcribe.json").exists():
        break
    time.sleep(0.02)
res = json.loads(subprocess.check_output(cmd))
assert res["status"] == "completed" and (out / "READY").is_file()
assert read(out / "metrics/transcribe.json")["cacheHits"] == 1
print("Interrupted and recovered", res["requestId"])
