#!/usr/bin/env python3
"""scripts/gitcode-release.sh 的测试：拿一个假的 GitCode API 跑一遍。

跑法：python3 -m unittest discover -s scripts/tests -p 'test_gitcode_*.py'
"""
import hashlib
import http.server
import json
import os
import pathlib
import shutil
import subprocess
import tempfile
import threading
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "gitcode-release.sh"

API = "/api/v5"


class FakeGitCode(http.server.BaseHTTPRequestHandler):
    """够用就好的 GitCode：建 release、要上传地址、收附件。"""

    state = None  # 由 setUpClass 填

    def log_message(self, *_args):
        pass

    def _json(self, code, payload):
        body = json.dumps(payload).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path, _, query = self.path.partition("?")
        params = dict(p.split("=", 1) for p in query.split("&") if "=" in p)
        if params.get("access_token") == "bad":
            return self._json(401, {"error_message": "401 Unauthorized"})
        if path.startswith("/put/"):
            name = path[len("/put/"):]
            data = self.state["files"].get(name)
            if data is None:
                return self._json(404, {"error_message": "not found"})
            body = data
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            return self.wfile.write(body)
        if path.endswith("/upload_url"):
            name = params.get("file_name", "")
            return self._json(200, {
                "url": f"{self.state['base']}/put/{name}",
                "headers": {"Content-Type": "application/octet-stream"},
            })
        if path.endswith("/tags"):
            return self._json(200, [{"name": t} for t in self.state["tags"]])
        if "/releases/tags/" in path:
            tag = path.rsplit("/", 1)[1]
            release = self.state["releases"].get(tag)
            if release is None:
                return self._json(404, {"error_message": "404 Release Not Found"})
            return self._json(200, release)
        return self._json(404, {"error_message": "unknown route"})

    def do_POST(self):
        path = self.path.partition("?")[0]
        length = int(self.headers.get("Content-Length", 0))
        payload = json.loads(self.rfile.read(length) or b"{}")
        if path.endswith("/releases"):
            tag = payload["tag_name"]
            self.state["releases"][tag] = {
                "tag_name": tag,
                "name": payload.get("name", tag),
                "body": payload.get("body", ""),
                "target_commitish": payload.get("target_commitish", ""),
                "prerelease": False,
                "release_status": payload.get("release_status", "latest"),
                "assets": [],
            }
            return self._json(201, self.state["releases"][tag])
        return self._json(404, {"error_message": "unknown route"})

    def do_PUT(self):
        path = self.path.partition("?")[0]
        if not path.startswith("/put/"):
            return self._json(404, {"error_message": "unknown route"})
        name = path[len("/put/"):]
        length = int(self.headers.get("Content-Length", 0))
        data = self.rfile.read(length)
        self.state["files"][name] = data
        for release in self.state["releases"].values():
            if release["tag_name"] == self.state["tag"]:
                release["assets"] = [
                    {
                        "name": n,
                        "size": len(d),
                        "digest": "sha256:" + hashlib.sha256(d).hexdigest(),
                    }
                    for n, d in sorted(self.state["files"].items())
                ]
        self.send_response(200)
        self.send_header("Content-Length", "0")
        self.end_headers()


@unittest.skipUnless(SCRIPT.exists(), "scripts/gitcode-release.sh isn't in this checkout")
class GitCodeReleaseTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = pathlib.Path(tempfile.mkdtemp(prefix="gitcode-release-test-"))
        cls.state = {"releases": {}, "files": {}, "tag": "v1.2.3", "base": "",
                     "tags": ["v1.2.3"]}
        handler = type("Handler", (FakeGitCode,), {"state": cls.state})
        cls.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        cls.state["base"] = f"http://127.0.0.1:{cls.server.server_address[1]}"
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def setUp(self):
        self.state["releases"] = {}
        self.state["files"] = {}
        self.state["tags"] = ["v1.2.3"]
        self.assets = self.tmp / "assets"
        self.assets.mkdir(exist_ok=True)
        (self.assets / "nia-1.2.3-macos-arm64.dmg").write_bytes(b"dmg-bytes")
        (self.assets / "latest.txt").write_text("1.2.3")

    def run_script(self, *args, token="tok", tag="v1.2.3"):
        env = dict(os.environ)
        env.update(
            GITCODE_API_BASE=f"{self.state['base']}/api/v5",
            GITCODE_REPO="2401_85238660/Nia",
            GITCODE_TOKEN=token,
        )
        return subprocess.run(
            ["bash", str(SCRIPT), "--tag", tag, "--dir", str(self.assets), *args],
            capture_output=True, text=True, encoding="utf-8", errors="replace", env=env,
        )

    def test_creates_release_and_uploads_every_file(self):
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        release = self.state["releases"]["v1.2.3"]
        names = sorted(a["name"] for a in release["assets"])
        self.assertEqual(names, ["latest.txt", "nia-1.2.3-macos-arm64.dmg"])
        for asset in release["assets"]:
            self.assertEqual(asset["size"], len(self.state["files"][asset["name"]]))
        self.assertIn("created the GitCode release", result.stdout)

    def test_rerun_skips_what_is_already_there(self):
        self.assertEqual(self.run_script().returncode, 0)
        again = self.run_script()
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertIn("已在 GitCode 上，跳过", again.stdout)
        self.assertEqual(len(self.state["releases"]["v1.2.3"]["assets"]), 2)

    def test_without_a_token_it_skips_quietly(self):
        result = self.run_script(token="")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("skipping the GitCode mirror", result.stdout)
        self.assertEqual(self.state["releases"], {})

    def test_a_missing_tag_is_created_on_the_commit(self):
        self.state["tags"] = []
        result = self.run_script("--commit", "abc123")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.state["releases"]["v1.2.3"]["target_commitish"], "abc123")

    def test_a_refused_token_is_an_error(self):
        result = self.run_script(token="bad")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("refused the token", result.stderr)

    def test_a_tag_the_mirror_lacks_is_an_error(self):
        result = self.run_script(tag="v9.9.9")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("has no tag v9.9.9", result.stderr)


if __name__ == "__main__":
    unittest.main()
