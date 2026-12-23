"""Local trigger only. process-video owns both Rippflow executions."""

from pathlib import Path
import fcntl
import json
import math
import os
import stat
import subprocess
import time

ROOT = Path(__file__).resolve().parent
RAW = Path.home() / "Videos/Rippflow/Raw"
STATE = Path.home() / ".local/state/rippflow-video-editor"
SETTLE = 30
POLL = 10
EXTENSIONS = {".mp4", ".mov", ".mkv"}


def signature(path):
    try:
        s = path.lstat()
    except FileNotFoundError:
        return None
    if stat.S_ISREG(s.st_mode):
        return [s.st_dev, s.st_ino, s.st_size, s.st_mtime_ns]


def scan(raw):
    return {
        p.name: s
        for p in raw.iterdir()
        if not p.name.startswith(".")
        and p.suffix.lower() in EXTENSIONS
        and (s := signature(p)) is not None
    }


def busy(path):
    # A paused recording can have a stable size for minutes.
    result = subprocess.run(
        ["lsof", "-nP", "-Fa", "--", str(path)],
        capture_output=True,
        text=True,
        timeout=15,
    )
    return result.returncode not in (0, 1) or any(
        flag in ("aw", "au", "a ") for flag in result.stdout.splitlines()
    )


def duration(path):
    result = subprocess.run(
        [
            "ffprobe",
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-show_entries",
            "stream=codec_type:format=duration",
            "-of",
            "json",
            str(path),
        ],
        capture_output=True,
        text=True,
        timeout=30,
    )
    if result.returncode:
        return None
    try:
        data = json.loads(result.stdout)
        value = float(data["format"]["duration"])
        if (
            value > 0
            and math.isfinite(value)
            and any(s["codec_type"] == "video" for s in data["streams"])
        ):
            return value
    except (ValueError, TypeError, KeyError):
        pass
    return None


def fingerprint(path):
    result = subprocess.run(
        [
            "ffmpeg",
            "-nostdin",
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-i",
            str(path),
            "-map",
            "0:v:0",
            "-map",
            "0:a?",
            "-c",
            "copy",
            "-f",
            "streamhash",
            "-",
        ],
        capture_output=True,
        text=True,
        timeout=600,
    )
    if result.returncode == 0 and result.stdout.strip():
        return result.stdout.strip()


def save(state, records):
    temp = state / "queue.tmp"
    with temp.open("w") as f:
        json.dump(records, f, indent=2)
        f.flush()
        os.fsync(f.fileno())
    temp.replace(state / "queue.json")


def load(state):
    if (state / "queue.json").exists():
        return json.loads((state / "queue.json").read_text())
    return {
        name: dict(sig=s, status="existing")
        for name, s in json.loads((state / "baseline.json").read_text()).items()
    }


def run(path, log):
    with log.open("ab") as out:
        return subprocess.run(
            [str(ROOT / "process-video"), str(path)],
            cwd=ROOT,
            stdout=out,
            stderr=subprocess.STDOUT,
        ).returncode


def tick(raw, state, records, now, launch=run):
    files = scan(raw)
    dirty = False
    for name, sig in files.items():
        if records.get(name, {}).get("sig") != sig:
            records[name] = dict(sig=sig, since=now, status="waiting")
            dirty = True
    for name in list(records):
        if name not in files:
            del records[name]
            dirty = True
    if dirty:
        save(state, records)
    ordered = sorted(files, key=lambda n: (files[n][3], n))
    for name in ordered:
        item = records[name]
        if item["status"] not in ("waiting", "running", "retry"):
            continue
        path = raw / name
        pair = [name]
        if path.suffix.lower() in (".mkv", ".mp4"):
            pair += [
                n
                for n in files
                if Path(n).stem == path.stem
                and Path(n).suffix.lower() in (".mp4", ".mkv")
                and Path(n).suffix.lower() != path.suffix.lower()
            ]
        if any(now - records[n].get("since", 0) < SETTLE for n in pair):
            continue
        if now < item.get("next", 0):
            continue
        if any(busy(raw / n) or signature(raw / n) != files[n] for n in pair):
            continue
        lengths = {n: duration(raw / n) for n in pair}
        if not lengths[name]:
            item["next"] = now + 60
            continue
        same = [n for n in pair if lengths[n] and abs(lengths[name] - lengths[n]) < 0.5]
        if len(same) > 1:
            for n in same:
                if not records[n].get("hash"):
                    records[n]["hash"] = fingerprint(raw / n)
            same = [
                n
                for n in same
                if n == name
                or (item.get("hash") and item["hash"] == records[n]["hash"])
            ]
        prior = next(
            (n for n in same if records[n]["status"] in ("done", "existing")), None
        )
        if prior:
            item.update(status="paired", other=prior)
            save(state, records)
            continue
        eligible = [n for n in same if records[n]["status"] not in ("failed", "paired")]
        chosen = min(
            eligible,
            key=lambda n: (
                records[n]["status"] != "running",
                Path(n).suffix.lower() != ".mp4",
            ),
        )
        if chosen != name:
            continue
        if any(signature(raw / n) != files[n] or busy(raw / n) for n in same):
            continue
        if item["status"] == "running":
            # A shutdown may have happened after delivery and before the queue update.
            log = state / item["log"]
            if log.exists() and any(
                line.startswith("Watch /") and Path(line[6:]).is_file()
                for line in log.read_text(errors="replace").splitlines()
            ):
                item.update(status="done")
                save(state, records)
                continue
        item.update(
            status="running",
            log=f"run-{time.time_ns()}.log",
            attempts=item.get("attempts", 0) + 1,
        )
        for n in same:
            if n != name:
                records[n].update(status="paired", other=name)
        save(state, records)
        print("Starting", repr(name), item["log"], flush=True)
        code = launch(path, state / item["log"])
        if code == 0:
            item.update(status="done")
        elif item["attempts"] < 2:
            item.update(status="retry", next=time.time() + 120)
        else:
            item.update(status="failed")
        print(item["status"], repr(name), "exit", code, flush=True)
        save(state, records)
        return


def main():
    os.umask(0o077)
    with (STATE / "watch.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        records = load(STATE)
        save(STATE, records)
        print("Watching", RAW, flush=True)
        while True:
            try:
                tick(RAW, STATE, records, time.time())
            except (OSError, subprocess.TimeoutExpired) as exc:
                print("Scan failed", str(exc), flush=True)
            time.sleep(POLL)


if __name__ == "__main__":
    main()
