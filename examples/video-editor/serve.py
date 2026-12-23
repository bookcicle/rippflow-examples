import sys, json, re, fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from handlers.editor import P, read, write, conflicts, digest


import subprocess, uuid, os
from handlers.blur import plan


def render_status(o):
    marker = o / "renders/latest.json"
    if not marker.exists():
        return {"status": "Idle"}
    p = read(marker)
    d = marker.parent / p["job"]
    report = d / "rippflow.json"
    if report.exists() and report.stat().st_size:
        try:
            v = read(report)
        except ValueError:
            v = {}
        if v.get("status") == "completed" and (d / "verified.json").exists():
            return dict(
                status="Rendered • inspect before sharing",
                folder=str(d.resolve()),
                job=p["job"],
            )
        if v:
            return dict(status="Failed • inspect render log", folder=str(d.resolve()))
    try:
        os.kill(p["pid"], 0)
    except ProcessLookupError:
        return dict(
            status="Interrupted • retry after checking the log", folder=str(d.resolve())
        )
    return dict(status=read(d / "progress.json")["status"], busy=True, job=p["job"])


def launch(o, data):
    if render_status(o).get("busy"):
        raise ValueError("Already running")
    job = plan(o, data["revision"], data["version"])
    ids = sorted(
        {
            r[-1]
            for group in ("masks", "cuts")
            for rows in job[group].values()
            for r in rows
        }
    )
    if data["ids"] != ids:
        raise ValueError("Selection changed")
    p = dict(
        job=uuid.uuid4().hex,
        project=o.parent.name,
        revision=data["revision"],
        version=data["version"],
        snapshot=digest(job),
    )
    d = o / "renders" / p["job"]
    d.mkdir(parents=True, exist_ok=False)
    write(d / "request.json", p)
    write(d / "progress.json", dict(status="Checking approved edits"))
    with (d / "rippflow.json").open("xb") as out, (d / "launcher.log").open(
        "xb"
    ) as err:
        proc = subprocess.Popen(
            [
                "rippflow",
                "run",
                "--project",
                "blur.yaml",
                "--input",
                str(d / "request.json"),
                "--timeout-seconds",
                "7500",
                "--json",
            ],
            stdin=subprocess.DEVNULL,
            stdout=out,
            stderr=err,
            start_new_session=True,
        )
    import threading

    threading.Thread(target=proc.wait, daemon=True).start()
    write(d.parent / "latest.json", dict(p, pid=proc.pid))
    return render_status(o)


def save(o, state):
    d = o / "edits"
    old = read(d / "decisions.json")
    if state["revision"] != old["revision"] or state["version"] != old["version"]:
        raise ValueError("Stale review")
    if state["profile"] not in ["light", "balanced", "concise"]:
        raise ValueError()
    manifest = read(o / "manifest.json")
    sources = {s["id"]: s for s in manifest["sources"]}
    items = {e["id"]: e for e in read(d / "proposed-edits.json")}
    if digest(list(items.values())) != old["revision"]:
        raise ValueError()
    for k, c in state["changes"].items():
        e = items[k]
        if (
            set(c) != {"start", "end", "comment", "status"}
            or c["status"] not in ["pending", "approved", "rejected"]
            or type(c["comment"]) != str
            or len(c["comment"]) > 5000
        ):
            raise ValueError()
        if not (
            type(c["start"]) == type(c["end"]) == int
            and 0 <= c["start"] < c["end"] <= sources[e["source"]]["duration"]
        ):
            raise ValueError()
        if (
            e["action"] == "BLUR"
            and c["status"] == "approved"
            and not (
                e["start"] <= c["start"] < c["end"] <= e["end"]
                and e["parameters"].get("boxes")
            )
        ):
            raise ValueError("Missing or incomplete mask")
        e.update(c)
        e["savedMs"] = e["end"] - e["start"] if e["action"] in ("CUT", "TRIM") else 0
    approved = [e for e in items.values() if e["status"] == "approved"]
    conflicts(approved)
    if any(e["conflicts"] for e in approved):
        raise ValueError("Resolve overlapping approvals")
    raw = read(o / "transcript/transcript.raw.json")
    for e in approved:
        if e["action"] in ("CUT", "TRIM") and any(
            w["start"] < t < w["end"]
            for r in raw
            if r["source"] == e["source"]
            for w in r["words"]
            for t in (e["start"], e["end"])
        ):
            raise ValueError("Boundary splits a word")
        s = sources[e["source"]]
        e.update(
            sha256=s["sha256"],
            projectStart=s["offset"] + e["start"],
            projectEnd=s["offset"] + e["end"],
            unit="ms",
        )
    state["version"] += 1
    write(d / "decisions.json", state)
    write(d / "approved-edits.json", approved)
    return state


class Handler(BaseHTTPRequestHandler):
    def send(self, data, kind="application/json", status=200):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-Content-Type-Options", "nosniff")
        self.send_header(
            "Content-Security-Policy",
            "default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; frame-ancestors 'none'",
        )
        self.end_headers()
        self.wfile.write(data)

    def allowed(self):
        return self.headers.get("Host") == host and (O / "READY").exists()

    def do_POST(self):
        if (
            not self.allowed()
            or self.path not in ("/save", "/render")
            or self.headers.get("Origin") != "http://" + host
            or self.headers.get("Content-Type") != "application/json"
        ):
            return self.send_error(403)
        try:
            n = int(self.headers["Content-Length"])
            if not 0 < n <= 4000000:
                raise ValueError()
            with (O / ".lock").open("a") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                data = json.loads(self.rfile.read(n))
                if self.path == "/render":
                    state = launch(O, data)
                else:
                    if render_status(O).get("busy"):
                        raise ValueError()
                    state = save(O, data)
            self.send(json.dumps(state).encode())
        except (ValueError, TypeError, KeyError, AttributeError):
            self.send_error(409)

    def do_GET(self):
        if not self.allowed():
            return self.send_error(403)
        if self.path == "/favicon.ico":
            return self.send(b"", "image/x-icon", 204)
        if self.path == "/":
            return self.send(
                (O / "review/index.html").read_bytes(), "text/html; charset=utf-8"
            )
        if self.path == "/render":
            return self.send(json.dumps(render_status(O)).encode())
        if self.path == "/data":
            v = {
                k: read(O / p)
                for k, p in dict(
                    m="manifest.json",
                    rows="transcript/transcript.raw.json",
                    items="edits/proposed-edits.json",
                    state="edits/decisions.json",
                    light="edits/light.json",
                    balanced="edits/balanced.json",
                    concise="edits/concise.json",
                ).items()
            }
            v["summary"] = (O / "executive-summary.md").read_text()
            return self.send(json.dumps(v).encode())
        if self.path == "/approved-edits.json":
            return self.send((O / "edits/approved-edits.json").read_bytes())
        if not re.fullmatch("/s[0-9]+.mp4".replace(".", r"\."), self.path):
            return self.send_error(404)
        p = O / "review" / self.path[1:]
        if not p.is_file():
            return self.send_error(404)
        size = p.stat().st_size
        a = 0
        b = size - 1
        r = re.fullmatch(r"bytes=(\d+)-(\d*)", self.headers.get("Range", ""))
        if r:
            a = int(r[1])
            b = min(b, int(r[2] or b))
            if a > b:
                return self.send_error(416)
        self.send_response(206 if r else 200)
        if r:
            self.send_header("Content-Range", f"bytes {a}-{b}/{size}")
        self.send_header("Content-Type", "video/mp4")
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(b - a + 1))
        self.end_headers()
        with p.open("rb") as f:
            f.seek(a)
            try:
                while a <= b:
                    chunk = f.read(min(262144, b - a + 1))
                    if not chunk:
                        break
                    self.wfile.write(chunk)
                    a += len(chunk)
            except (ConnectionError, BrokenPipeError):
                pass


if __name__ == "__main__":
    project = sys.argv[1]
    if not re.fullmatch("[a-zA-Z0-9_-]+", project):
        sys.exit("Invalid project")
    O = P("runs") / project / "output"
    if not (O / "READY").exists():
        sys.exit("Review is not ready")
    port = int(sys.argv[2]) if len(sys.argv) > 2 else 8765
    host = f"127.0.0.1:{port}"
    print("http://" + host, flush=True)
    ThreadingHTTPServer(("127.0.0.1", port), Handler).serve_forever()
