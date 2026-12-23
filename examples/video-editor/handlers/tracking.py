"""Refine OCR hits on source presentation times without retaining private pixels."""

from collections import defaultdict
import numpy as np


def overlay_change(before, after):
    """A camera disappearing into a plain app background can be small globally."""
    h, w = after.shape
    for y in (0, h - h // 4):
        for x in (0, w - w // 5):
            region = np.s_[y : y + h // 4, x : x + w // 5]
            a, b = before[region], after[region]
            if abs(a.std() - b.std()) > 24 and np.abs(a - b).mean() > 26:
                return True
    return False


def layout_change(before, after):
    # Local text blocks change much less of a frame than an OBS scene.
    changed = (np.abs(after - before) > 22).reshape(6, 15, 8, 20).mean(axis=(1, 3))
    return changed.max() > 0.18 and (changed > 0.06).sum() >= 2


def match(a, b):
    # Compare glyph contrast rather than the dominant, often flat, background.
    a = a.astype(np.float32)
    b = b.astype(np.float32)
    a -= a.mean()
    b -= b.mean()
    power = float((a * a).sum()) * float((b * b).sum())
    return power > 0 and float((a * b).sum()) >= 0.55 * power**0.5


def bounds(samples, index, duration):
    ref = samples[index][1]
    lo = hi = index
    while lo and match(ref, samples[lo - 1][1]):
        lo -= 1
    while hi + 1 < len(samples) and match(ref, samples[hi + 1][1]):
        hi += 1
    # Cover the frame before and after the last known match, including VFR gaps.
    return max(0, samples[max(0, lo - 1)][0] - 150), min(
        duration, samples[min(len(samples) - 1, hi + 1)][0] + 200
    )


def track(source, events, interval, threads):
    import av

    groups = defaultdict(list)
    result = []
    for e in events:
        boxes = e["parameters"].get("boxes", [])
        if (
            e["action"] != "BLUR"
            or len(boxes) != 1
            or e["parameters"].get("notification")
        ):
            result.append(e)
            continue
        _, _, x, y, w, h = boxes[0]
        groups[(e["reason"], x, y, w, h)].append(e)
    if not groups:
        return events
    origin = round(float(source["start"]) * 1000)
    duration = source["duration"]
    with av.open(source["path"], options={"protocol_whitelist": "file"}) as media:
        stream = media.streams.video[0]
        stream.cctx.thread_count = threads
        for (_, x, y, w, h), hits in groups.items():
            spans = []
            for e in sorted(hits, key=lambda item: item["start"]):
                t = e["start"]
                start = max(0, t - interval - 500)
                stop = min(duration, t + interval + 500)
                media.seek((origin + start) * 1000, stream=None)
                samples = []
                index = None
                for frame in media.decode(stream):
                    now = round(frame.time * 1000) - origin
                    if now < start:
                        continue
                    if now > stop:
                        break
                    if (
                        samples
                        and now - samples[-1][0] < 100
                        and (index is not None or now < t)
                    ):
                        continue
                    # Decode only luma for common 8-bit screen recordings.
                    if frame.format.name in ("yuv420p", "yuv444p", "yuv422p", "nv12"):
                        plane = frame.planes[0]
                        pixels = np.frombuffer(
                            plane, np.uint8, count=plane.line_size * frame.height
                        ).reshape(frame.height, plane.line_size)
                    else:
                        pixels = frame.to_ndarray(format="gray")
                    if index is None and now >= t:
                        index = len(samples)
                    samples.append((now, pixels[y : y + h, x : x + w].copy()))
                if index is None:
                    raise ValueError("Could not verify OCR anchor on source timeline")
                a, b = bounds(samples, index, duration)
                if spans and a <= spans[-1][1]:
                    spans[-1][0] = min(spans[-1][0], a)
                    spans[-1][1] = max(spans[-1][1], b)
                else:
                    spans.append([a, b])
            for a, b in spans:
                result.append(
                    dict(
                        hits[0],
                        start=a,
                        end=b,
                        parameters=dict(
                            hits[0]["parameters"],
                            boxes=[[a, b, x, y, w, h]],
                            tracked=True,
                        ),
                    )
                )
    return remove_contained(result)


def remove_contained(events):
    """Drop only rectangles fully covered in both time and space by the same label."""
    kept = []
    active = []

    def rank(e):
        boxes = e["parameters"].get("boxes", [])
        area = boxes[0][4] * boxes[0][5] if boxes else 0
        return (e["start"], -e["end"], -area)

    for e in sorted(events, key=rank):
        if not e["parameters"].get("tracked"):
            kept.append(e)
            continue
        a, b, x, y, w, h = e["parameters"]["boxes"][0]
        active = [r for r in active if r[0] > a]
        if any(
            end >= b
            and left <= x
            and top <= y
            and right >= x + w
            and bottom >= y + h
            and label == e["reason"]
            for end, left, top, right, bottom, label in active
        ):
            continue
        active.append((b, x, y, x + w, y + h, e["reason"]))
        kept.append(e)
    return kept
