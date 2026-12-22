"""Find transient top-center desktop cards without logging any notification text."""

import numpy as np


def header(frame):
    h = min(frame.height, max(120, frame.height // 5))
    if frame.format.name in ("yuv420p", "yuv444p", "yuv422p", "nv12"):
        p = frame.planes[0]
        return np.frombuffer(p, np.uint8, count=p.line_size * h).reshape(
            h, p.line_size
        )[:, : frame.width]
    return frame.to_ndarray(format="gray")[:h]


def card(a):
    # A dropdown toast has two tall, symmetric edges and a wide bottom edge.
    h, w = a.shape
    if w < 320 or h < 48:
        return None
    left = w // 4
    strip = a[:, left : 3 * w // 4].astype(np.int16)
    dy = np.abs(np.diff(strip, axis=0)) > 14
    for y in np.flatnonzero(dy.sum(1) >= max(54, w * 0.055)):
        b = int(y) + 1
        if b < 24 or b > h - 6:
            continue
        band = strip[:b]
        edges = (
            np.flatnonzero((np.abs(np.diff(band, axis=1)) > 14).sum(0) >= b * 0.53) + 1
        )
        for l in edges[edges < w * 0.21]:
            for r in edges[edges > w * 0.29]:
                x1, x2 = int(l) + left, int(r) + left
                width = x2 - x1
                if abs(x1 + x2 - w) > 0.045 * w or not 1.65 * b <= width <= 8 * b:
                    continue
                if dy[y, l:r].mean() < 0.70:
                    continue
                body = band[:, l:r]
                base = np.median(body)
                if (abs(body - base) < 9).mean() < 0.55:
                    continue
                # Both a header and message must be present on the flat surface.
                if any(
                    (abs(part - base) > 24).mean() < 0.012
                    for part in (body[: b // 2], body[b // 2 :])
                ):
                    continue
                pad = max(10, b // 5)
                x = max(0, (x1 - pad) // 2 * 2)
                return (
                    x,
                    0,
                    min(w // 2 * 2, (x2 + pad + 1) // 2 * 2) - x,
                    min(h // 2 * 2, (b + pad + 1) // 2 * 2),
                )
    return None


def stable(a, b):
    diff = np.abs(a.astype(np.int16) - b)
    return diff.mean() < 2 and (diff > 12).mean() < 0.005


class Notices:
    def __init__(self):
        self.runs = []

    def observe(self, t, frame):
        rect = card(header(frame))
        if not rect:
            return
        x, y, w, h = rect
        if self.runs and t - self.runs[-1][1] <= 950:
            row = self.runs[-1]
            row[1] = t
            row[2] = min(row[2], x)
            row[3] = max(row[3], x + w)
            row[4] = max(row[4], h)
        else:
            self.runs.append([t, t, x, x + w, h])

    def events(self, source, event):
        import av

        if not self.runs:
            return []
        origin = round(float(source["start"]) * 1000)
        duration = source["duration"]
        result = []
        with av.open(source["path"], options={"protocol_whitelist": "file"}) as m:
            stream = m.streams.video[0]

            def sample(t):
                m.seek((origin + t) * 1000)
                for frame in m.decode(stream):
                    if round(frame.time * 1000) >= origin + t:
                        return header(frame).copy()
                return None

            for first, last, x, right, h in self.runs:
                if last - first > 60000:
                    continue  # persistent toolbar
                a, b = max(0, first - 900), min(duration, last + 950)
                box = [a, b, x, 0, right - x, h]
                params = dict(boxes=[box], notification=True)
                if a >= 450 and b + 450 < duration:
                    pre, post, inside = sample(a - 450), sample(b + 450), sample(first)
                    if pre is not None and post is not None and inside is not None:
                        crop = np.s_[:h, x:right]
                        if stable(pre[crop], inside[crop]) and stable(
                            post[crop], inside[crop]
                        ):
                            continue
                        if (
                            card(pre) is None
                            and card(post) is None
                            and stable(pre[crop], post[crop])
                        ):
                            params["restoreMs"] = a - 450
                result.append(
                    event(a, b, "Desktop notification", 0.95, "BLUR", "P0", **params)
                )
        return result
