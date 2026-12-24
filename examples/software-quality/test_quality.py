"""Integration with real Git, Docker and scripted model/GitHub responses."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch
from quality import HERE, Pipeline, STAGES, check_diff, run, repository
from run import execute

MODE = os.getenv("MODE", "local")
ENGINE = os.getenv("ENGINE", "rippflow")

TEST = """import unittest
from shop import refund

class Refund(unittest.TestCase):
    def test_full(self):
        self.assertEqual(refund(30, 30), 0, 'full refund must clear the balance')
"""
GITHUB = """#!/usr/bin/env python3
import sys,json,os,subprocess
from pathlib import Path
root=Path(os.environ['FAKE_ROOT'])
args=sys.argv[1:]
payload=json.load(sys.stdin) if '--input' in args else {}
with (root/'events').open('a') as log: print(json.dumps([args,payload]),file=log)
if args[:2]==['pr','ready']: sys.exit(0)
assert args[0]=='api'
issue=root/'issue'
if '--slurp' in args:
    row=json.loads(issue.read_text()) if issue.exists() else None
    include=row and ('labels=' not in args[-1] or row['labels'])
    print(json.dumps([[{'pull_request':{},'number':1}],[row] if include else []]))
elif 'DELETE' in args:
    assert args[-1].endswith('/issues/42/labels/rippflow%3Arepair')
    issue.write_text(json.dumps(dict(json.loads(issue.read_text()),labels=[])))
elif args[1].endswith('/issues'):
    row=dict(payload,number=42,state='open',html_url='https://github.com/example/shop/issues/42',
             labels=[dict(name=l) for l in payload.get('labels',[])])
    issue.write_text(json.dumps(row))
    print(issue.read_text())
elif args[1].endswith('/issues/42'): print(issue.read_text())
elif '?' in args[1]: print('[]')
elif args[1].endswith('/pulls'):
    assert payload['draft'] and payload['base']=='main'
    (root/'branch').write_text(payload['head'])
    print(json.dumps({'number':17,'html_url':'https://github.com/example/shop/pull/17'}))
elif args[1].endswith('/17'):
    head=subprocess.check_output(['git','-C',str(root/'remote.git'),'rev-parse',(root/'branch').read_text()],text=True).strip()
    base=subprocess.check_output(['git','-C',str(root/'remote.git'),'rev-parse','main'],text=True).strip()
    print(json.dumps({'head':{'sha':head},'base':{'sha':base},'draft':True}))
else: print('{}')
"""


class Models(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers["content-length"])))
        detail = json.loads(req["messages"][1]["content"])
        task = detail["task"]
        assert req["model"] == ("review-model" if task == "review" else "author-model")
        self.server.calls.append(task)
        if task == "scope":
            obj = {"sources": ["shop.py"]}
        elif task == "investigate":
            obj = dict(
                test=TEST,
                finding="full refund leaves the wrong balance",
                risk="Incorrect totals",
                failure="full refund must clear the balance",
            )
        elif task == "patch":
            version = self.server.calls.count("patch")
            expressions = [
                "balance + (-amount)",
                "balance - amount",
                "-amount + balance",
                "-(amount - balance)",
            ]
            obj = dict(
                files={
                    "shop.py": "def refund(balance, amount):\n    return "
                    + expressions[version - 1]
                    + "\n"
                }
            )
        else:
            assert "test_refund.py" in detail["patch"]
            obj = dict(
                decision=(
                    "reject"
                    if self.server.calls.count("review") <= self.server.reject
                    else "approve"
                ),
                reason="Independent review",
            )
        self.send_response(200)
        self.end_headers()
        self.wfile.write(
            json.dumps(
                {"choices": [{"message": {"content": json.dumps(obj)}}]}
            ).encode()
        )


class Fixture(unittest.TestCase):
    def setUp(self):
        td = tempfile.TemporaryDirectory()
        self.addCleanup(td.cleanup)
        root = self.root = Path(td.name).resolve()
        self.job = json.loads((HERE / "job.example.json").read_text())
        self.job["publish"] = True
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Models)
        self.server.calls = []
        self.server.reject = 0
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        url = "http://127.0.0.1:" + str(self.server.server_port)
        env = dict(
            PATH=str(root) + ":" + os.environ["PATH"],
            QUALITY_REPOS="example/shop",
            GIT_CONFIG_GLOBAL=str(root / "config"),
            GIT_CONFIG_NOSYSTEM="1",
            FAKE_ROOT=str(root),
            AUTHOR_URL=url,
            REVIEW_URL=url,
            AUTHOR_KEY="",
            REVIEW_KEY="",
        )
        context = patch.dict(os.environ, env)
        context.start()
        self.addCleanup(context.stop)
        (root / "gh").write_text(GITHUB)
        (root / "gh").chmod(0o755)
        run("git", "config", "--global", "user.name", "Fixture")
        run("git", "config", "--global", "user.email", "fixture@example.invalid")
        run("git", "init", "-b", "main", str(root / "app"))
        app = root / "app"
        (app / "shop.py").write_text(
            "def refund(balance, amount):\n    return balance + amount\n"
        )
        (app / "test_baseline.py").write_text(
            "import unittest, shop\nclass Baseline(unittest.TestCase):\n    def test_zero(self): self.assertEqual(shop.refund(10,0),10)\n"
        )
        (app / "CODEOWNERS").write_text("* @team/core\nshop.py @alice\n")
        run("git", "-C", str(app), "add", ".")
        run("git", "-C", str(app), "commit", "-m", "fixture")
        run("git", "clone", "--bare", str(app), str(root / "remote.git"))
        run(
            "git",
            "config",
            "--global",
            f"url.{(root/'remote.git').as_uri()}.insteadOf",
            self.job["url"] + ".git",
        )

    def test_cloud_requires_wasm(self):
        with self.assertRaisesRegex(ValueError, "Cloud requires WASM"):
            execute(self.job, "cloud", "worker")
        with patch("wasm_host.CLOUD", self.root):
            with self.assertRaisesRegex(ValueError, "Build the WASM"):
                execute(self.job, "cloud", "rippflow")
        self.assertFalse((self.root / "events").exists())

    def test_pipeline(self):
        self.job.pop("sources")
        self.server.reject = 1
        report = execute(self.job, MODE, ENGINE)
        self.assertEqual(report["status"], "ready")
        self.assertEqual(report["attempt"], 1)
        self.assertEqual(
            self.server.calls,
            ["scope", "investigate", "patch", "review", "patch", "review"],
        )
        self.assertEqual(
            [x[1] for x in report["runs"]], [0, 1, 1, 1] + [0, 0, 0, 1, 0, 0] * 2
        )
        events = (self.root / "events").read_text()
        self.assertIn("@alice", events)
        self.assertIn("@team/core", events)
        self.assertEqual(events.count('"ready"'), 1)
        self.assertNotIn('"merge"', events)
        self.assertIn("Independent review", events)

        self.server.calls.clear()
        with self.assertRaisesRegex(ValueError, "Existing repair branch"):
            execute(self.job, "local", "worker")
        self.assertEqual(self.server.calls, [])

    def test_discover_and_repair(self):
        result = execute(dict(self.job, discover=True), MODE, ENGINE)
        self.assertEqual(result["status"], "ready")
        self.assertEqual(result["issueNumber"], 42)
        log = (self.root / "events").read_text()
        self.assertLess(log.index("Proposed regression test"), log.index("Refs #42"))
        self.assertNotIn("rippflow:repair", log)

    def test_queue(self):
        job = dict(self.job, discover=True, issueOnly=True)
        result = execute(job, MODE, ENGINE)
        self.assertEqual(result["status"], "filed")
        self.assertEqual([r[1] for r in result["runs"]], [0, 1, 1, 1])
        self.assertEqual(execute(job, MODE, ENGINE)["status"], "duplicate")
        self.assertNotIn("patch", self.server.calls)
        intake = dict(self.job, poll=True, humanReviewer="alice")
        report = execute(intake, MODE, ENGINE)
        self.assertEqual(report["status"], "ready")
        self.assertEqual(report["issueNumber"], 42)
        self.assertEqual(execute(intake, MODE, ENGINE)["status"], "idle")
        self.assertEqual(
            execute(dict(self.job, issueNumber=42, requireLabel=True), MODE, ENGINE)[
                "status"
            ],
            "idle",
        )
        log = (self.root / "events").read_text()
        self.assertIn("Refs #42", log)
        self.assertIn("/pulls/17/requested_reviewers", log)
        self.assertIn("/issues/42/comments", log)

    def test_unconfirmed_issue(self):
        (self.root / "issue").write_text(
            json.dumps(dict(state="open", title="Already fixed", labels=[]))
        )
        with patch.object(Pipeline, "ask", return_value=dict(confirmed=False)):
            self.assertEqual(
                execute(dict(self.job, issueNumber=42), "local", "worker")["status"],
                "unconfirmed",
            )
        self.assertIn("Could not reproduce", (self.root / "events").read_text())
        self.assertFalse((self.root / "branch").exists())

    def test_oversized_patch(self):
        p = Pipeline(self.root, self.job)
        p.step("inspect_repo")
        p.step("reproduce")
        with patch.object(
            Pipeline, "ask", return_value={"files": {"shop.py": "pass\n" * 101}}
        ):
            with self.assertRaisesRegex(ValueError, "Cumulative diff"):
                p.step("repair")
        self.assertFalse((self.root / "branch").exists())
        self.assertEqual(self.server.calls, ["investigate"])

    def test_dry_run(self):
        self.job.update(publish=False, discover=True)
        out = self.root / "verified.patch"
        report = execute(self.job, MODE, ENGINE, out)
        self.assertEqual(report["status"], "verified")
        self.assertFalse((self.root / "events").exists())
        run("git", "-C", str(self.root / "app"), "apply", "--check", str(out))

    def test_exhaustion(self):
        self.job.pop("sources")
        self.server.reject = 10
        result = execute(self.job, MODE, ENGINE)
        self.assertEqual(result["status"], "escalated")
        self.assertEqual(result["attempt"], 3)
        self.assertEqual(self.server.calls.count("review"), 4)
        self.assertNotIn('"ready"', (self.root / "events").read_text())

    def test_unproven(self):
        with patch.object(
            Pipeline,
            "ask",
            return_value=dict(
                test=TEST.replace("30, 30", "0, 0"),
                failure="full refund must clear the balance",
                risk="risk",
                finding="finding",
            ),
        ):
            p = Pipeline(self.root, self.job)
            p.step("inspect_repo")
            with self.assertRaisesRegex(ValueError, "not reproduced"):
                p.step("reproduce")
            self.assertEqual(
                execute(dict(self.job, discover=True), "local", "worker")["status"],
                "unconfirmed",
            )
            self.assertFalse((self.root / "issue").exists())
            self.assertNotIn("/comments", (self.root / "events").read_text())

    def test_limits(self):
        for stats in [
            "101\t0\ta\n1\t0\tt",
            "100\t0\ta\n101\t0\tt",
            "1\t0\tother",
            "-\t-\ta",
        ]:
            with self.assertRaises(ValueError):
                check_diff(stats, ["a"], ["t"])
        for url in [
            "file:///tmp/x",
            "https://github.com/foo/..",
            "https://github.com/org/x?bad",
        ]:
            with self.assertRaises(ValueError):
                repository(url)
        with self.assertRaises(ValueError):
            Pipeline(self.root, dict(self.job, reviewer=self.job["author"]))


if __name__ == "__main__":
    unittest.main()
