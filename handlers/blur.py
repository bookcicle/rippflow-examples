"""Local-only approval gate and rendering phases. No path or FFmpeg expressions from HTTP."""

import hashlib, json, os, re, subprocess, sys
from pathlib import Path as P

if __package__:
    from .youtube import publish
    from .editor import read, write, digest
else:
    from youtube import publish
    from editor import read, write, digest


def plan(o, revision, version, auto=False):
    d = o / "edits"
    state = read(d / "decisions.json")
    proposals = read(d / "proposed-edits.json")
    if (
        not (o / "READY").exists()
        or digest(proposals) != revision
        or state["revision"] != revision
        or state["version"] != version
    ):
        raise ValueError("Review changed. Reload first.")
    sources = {s["id"]: s for s in read(o / "manifest.json")["sources"]}
    masks = {}
    restores = {}
    cuts = {}
    words = None
    if auto:
        balanced = set(read(d / "balanced.json")["ids"])
        approved_cuts = any(
            e["action"] in ("CUT", "TRIM")
            and state["changes"].get(e["id"], {}).get("status") == "approved"
            for e in proposals
        )
    reviewed = {}
    local = o.parent / "regions.local.json"
    if auto and local.exists():
        notes = read(local)
        if notes["revision"] != revision:
            raise ValueError("Recheck privacy regions for changed proposals")
        reviewed = notes["regions"]
    for e in proposals:
        choice = state["changes"].get(e["id"], {})
        if auto:
            if e["action"] == "BLUR" or e.get("priority") == "P0":
                if choice.get("status") == "rejected":
                    continue
                sid = e["source"]
                a, b = e["start"], e["end"]
                if not 0 <= a < b <= sources[sid]["duration"]:
                    raise ValueError("Invalid privacy interval")
                if e["action"] != "BLUR" or not e["parameters"].get("boxes"):
                    note = reviewed.get(e["id"], {})
                    if note.get("falsePositive") is True:
                        continue
                    boxes = note.get("boxes")
                    if not boxes:
                        raise ValueError(
                            f"Review privacy flag {e['id']} before export: no localized mask"
                        )
                    for row in boxes:
                        i, j, x, y, w, h = row
                        v = sources[sid]["video"]
                        if (
                            not all(type(n) is int for n in row)
                            or not 0 <= i < j <= sources[sid]["duration"]
                            or min(x, y) < 0
                            or min(w, h) < 16
                            or any(n % 2 for n in row[2:])
                            or x + w > v["width"]
                            or y + h > v["height"]
                            or w * h >= v["width"] * v["height"]
                        ):
                            raise ValueError("Invalid reviewed region")
                        masks.setdefault(sid, []).append([*row, e["id"]])
                    continue
                choice = dict(start=a, end=b, status="approved")
            elif (
                not approved_cuts
                and e["id"] in balanced
                and choice.get("status", "pending") == "pending"
            ):
                choice = dict(start=e["start"], end=e["end"], status="approved")
        if (
            e["action"] not in ("BLUR", "CUT", "TRIM")
            or choice.get("status") != "approved"
        ):
            continue
        s = sources[e["source"]]
        a, b = choice["start"], choice["end"]
        if type(a) != int or type(b) != int or not 0 <= a < b <= s["duration"]:
            raise ValueError("Invalid edit bounds")
        if e["action"] in ("CUT", "TRIM"):
            if words is None:
                words = read(o / "transcript/transcript.raw.json")
            if any(
                w["start"] < t < w["end"]
                for r in words
                if r["source"] == s["id"]
                for w in r["words"]
                for t in (a, b)
            ):
                raise ValueError("Cut crosses word")
            cuts.setdefault(s["id"], []).append([a, b, e["id"]])
            continue
        if not (0 <= e["start"] <= a < b <= e["end"] <= s["duration"]):
            raise ValueError(
                "Keep the approved time inside its reviewed mask coverage."
            )
        boxes = e["parameters"].get("boxes", [])
        if not boxes:
            raise ValueError("Missing mask geometry.")
        end = a
        for row in sorted(boxes):
            if len(row) != 6 or any(type(n) != int for n in row):
                raise ValueError("Invalid mask.")
            i, j, x, y, w, h = row
            if (
                not e["start"] <= i < j <= e["end"]
                or min(x, y) < 0
                or min(w, h) < 16
                or x + w > s["video"]["width"]
                or y + h > s["video"]["height"]
                or any(z % 2 for z in [x, y, w, h])
            ):
                raise ValueError("Mask outside frame or not aligned to even pixels.")
            i, j = max(i, a), min(j, b)
            if i >= j:
                continue
            if i > end:
                raise ValueError("Gap in mask coverage.")
            end = max(end, j)
            ref = e["parameters"].get("restoreMs")
            if ref is not None and e["parameters"].get("notification"):
                if (
                    type(ref) is not int
                    or not 0 <= ref < i
                    or y != 0
                    or w > s["video"]["width"] // 2
                    or h > s["video"]["height"] // 4
                ):
                    raise ValueError("Invalid notification reference")
                if len(restores) < 8:
                    restores[e["id"]] = ref
            masks.setdefault(s["id"], []).append([i, j, x, y, w, h, e["id"]])
        if end != b:
            raise ValueError("Incomplete mask coverage.")
    if not auto and not masks and not cuts:
        raise ValueError("No approved edits")
    for sid, spans in cuts.items():
        spans.sort()
        if (
            any(x[1] > y[0] for x, y in zip(spans, spans[1:]))
            or sum(b - a for a, b, _ in spans) >= sources[sid]["duration"]
        ):
            raise ValueError("Overlapping cuts or empty output")
    return dict(
        revision=revision,
        version=version,
        project=o.parent.name,
        masks=masks,
        **({"restores": restores} if restores else {}),
        cuts=cuts,
        sources=[s for k, s in sources.items() if auto or k in masks or k in cuts],
    )


def checked(p):
    if not re.fullmatch(r"[a-zA-Z0-9_-]+", p["project"]) or not re.fullmatch(
        r"[0-9a-f]{32}", p["job"]
    ):
        raise ValueError()
    o = P("runs") / p["project"] / "output"
    folder = o / "renders" / p["job"]
    if read(folder / "request.json") != p:
        raise ValueError("Unknown render request")
    snapshot = plan(o, p["revision"], p["version"], p.get("auto") is True)
    if digest(snapshot) != p["snapshot"]:
        raise ValueError("Approval changed")
    return folder, snapshot


def graph(rows, references=None):
    filters = ["[0:v:0]format=yuv420p[v0]"]
    for k, (a, b, x, y, w, h, uid) in enumerate(rows):
        if min(w, h) < 16:
            raise ValueError("A localized mask is required")
        if references and uid in references:
            stream = references[uid]
            filters.extend(
                [
                    f"[{stream}:v:0]trim=end_frame=1,setpts=PTS-STARTPTS,format=yuv420p,crop={w}:{h}:{x}:{y}[mask{k}]",
                    f"[v{k}][mask{k}]overlay=x={x}:y={y}:eof_action=repeat:enable='gte(t,{a/1000})*lt(t,{b/1000})'[v{k+1}]",
                ]
            )
            continue
        radius = min(36, min(w, h) // 2 - 1)
        filters.extend(
            [
                f"[v{k}]split=2[base{k}][copy{k}]",
                f"[copy{k}]crop={w}:{h}:{x}:{y},boxblur={radius}:3:{radius//2}:3:enable='gte(t,{a/1000})*lt(t,{b/1000})'[mask{k}]",
                f"[base{k}][mask{k}]overlay=x={x}:y={y}:enable='gte(t,{a/1000})*lt(t,{b/1000})'[v{k+1}]",
            ]
        )
    return ";".join(filters)


def encoding(rows, cuts, tracks, references=None):
    # Process masks on the original timeline. Remove the same half-open ranges
    # from every stream and shift PTS only after compositing.
    filters = graph(rows, references)
    video = f"[v{len(rows)}]"
    if not cuts:
        return [filters, "-map", video, "-map", "0:a", "-c:a", "copy"]
    keep = (
        "not(" + "+".join(f"gte(t,{a/1000})*lt(t,{b/1000})" for a, b, _ in cuts) + ")"
    )
    shift = "+".join(f"{(b-a)/1000}*gte(T,{b/1000})" for a, b, _ in cuts)
    filters += f";{video}select='{keep}',setpts='round((T-({shift}))/TB)'[outv]"
    maps = ["-map", "[outv]"]
    for i in range(tracks):
        # Align the narration stream offset, then select 1 ms audio blocks.
        filters += f";[0:a:{i}]aresample=48000:async=1:first_pts=0,asetnsamples=n=48:p=0,aselect='{keep}',asetpts=N/SR/TB[outa{i}]"
        maps += ["-map", f"[outa{i}]"]
    return [filters, *maps, "-c:a", "flac"]


def phase(stage, p):
    folder, job = checked(p)
    auto = p.get("auto") is True
    suffix = ".partial.mp4" if auto else ".partial.mkv"
    for s in job["sources"]:
        src = P(s["path"])
        rows = job["masks"].get(s["id"], [])
        cuts = job["cuts"].get(s["id"], [])
        target = s["duration"] - sum(b - a for a, b, _ in cuts)
        tmp = folder / (s["id"] + suffix)
        dst = folder / (
            s["id"] + ("-edited.mkv" if s["id"] in job["cuts"] else "-blurred.mkv")
        )
        if stage == "approval":
            with src.open("rb") as f:
                if hashlib.file_digest(f, "sha256").hexdigest() != s["sha256"]:
                    raise ValueError("Source changed")
            info = json.loads(
                subprocess.check_output(
                    [
                        "ffprobe",
                        "-v",
                        "error",
                        "-select_streams",
                        "v:0",
                        "-show_entries",
                        "stream_side_data=rotation",
                        "-of",
                        "json",
                        str(src),
                    ]
                )
            )
            if any(
                d.get("rotation", 0)
                for d in info["streams"][0].get("side_data_list", [])
            ):
                raise ValueError("Rotated source needs remapped coordinates")
        elif stage == "blur":
            # Restore first, then apply privacy masks so an overlay cannot undo redaction.
            refs = job.get("restores", {})
            rows = sorted(rows, key=lambda row: row[-1] not in refs)
            inputs = []
            streams = {}
            for *_, uid in rows:
                if uid in refs and uid not in streams:
                    streams[uid] = len(streams) + 1
                    inputs.extend(
                        [
                            "-protocol_whitelist",
                            "file",
                            "-threads",
                            "1",
                            "-ss",
                            f"{refs[uid]/1000:.3f}",
                            "-t",
                            "0.1",
                            "-i",
                            str(src),
                        ]
                    )
            write(folder / "progress.json", dict(status="Rendering " + s["id"]))
            with (folder / "ffmpeg.log").open("ab") as log:
                subprocess.run(
                    [
                        "ffmpeg",
                        "-nostdin",
                        "-v",
                        "error",
                        "-n",
                        "-protocol_whitelist",
                        "file",
                        "-i",
                        str(src),
                        *inputs,
                        "-filter_complex_threads",
                        "4",
                        "-filter_complex",
                        *encoding(rows, cuts, len(s["audio"]), streams),
                        *(
                            ["-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]
                            if auto
                            else []
                        ),
                        "-map_metadata",
                        "-1",
                        "-map_chapters",
                        "-1",
                        "-c:v",
                        "libx264",
                        "-preset",
                        "veryfast",
                        "-crf",
                        "17",
                        "-threads",
                        "6",
                        "-fps_mode",
                        "passthrough",
                        str(tmp),
                    ],
                    check=True,
                    timeout=6500,
                    stderr=log,
                )
        elif stage == "verify":
            meta = json.loads(
                subprocess.check_output(
                    [
                        "ffprobe",
                        "-v",
                        "error",
                        "-show_entries",
                        "format=duration:stream=codec_type,width,height",
                        "-of",
                        "json",
                        tmp,
                    ]
                )
            )
            video = next(x for x in meta["streams"] if x["codec_type"] == "video")
            if (
                abs(float(meta["format"]["duration"]) * 1000 - target) > 250
                or sum(x["codec_type"] == "audio" for x in meta["streams"])
                != len(s["audio"])
                or any(video[k] != s["video"][k] for k in ("width", "height"))
            ):
                raise ValueError("Output verification failed")
            if auto:
                sid = s["id"]
                publish(
                    folder.parent.parent,
                    folder,
                    sid,
                    job["cuts"].get(sid, []),
                    float(meta["format"]["duration"]),
                )
        else:
            raise ValueError(stage)
    if stage == "verify":
        checked(p)
        for s in job["sources"]:
            src = folder / (s["id"] + suffix)
            dst = folder / (
                s["id"] + ("-edited.mkv" if s["id"] in job["cuts"] else "-blurred.mkv")
            )
            if auto:
                dst = folder / (s["id"] + "-edited.mp4")
            os.link(src, dst)
            src.unlink()
        write(folder / "verified.json", job)
    print(json.dumps({"outcome": "completed", "payload": p}))


if __name__ == "__main__":
    ctx = json.load(sys.stdin)
    phase(ctx["service"].split(".")[-1], ctx["payload"])
