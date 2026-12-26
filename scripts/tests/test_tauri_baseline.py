import hashlib
import json
from pathlib import Path
import tempfile
import unittest

from scripts import tauri_baseline as baseline


class BaselineTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.rows = json.loads(baseline.CONFIG.read_text())
        cls.blobs = baseline.tree()
        cls.index = baseline.scan(cls.blobs)
        cls.tests = {t["id"] for t in cls.index["tests"]}

    def test_references(self):
        self.assertEqual(baseline.validate(self.rows, self.blobs, self.tests), [])
        self.assertIn("OLD-17a75a54736b2859", self.tests)
        self.assertEqual(len(self.index["known"]), 59)
        self.assertTrue(any("chat_invocations_saved" in p["code"] for p in self.index["persist"]))

    def test_bad_records_include_id(self):
        for field in baseline.FIELDS[1:]:
            row = self.rows[0].copy()
            del row[field]
            errors = baseline.validate([row], self.blobs, self.tests)
            self.assertIn(f"{row['id']}: missing {field}", errors)

    def test_replay(self):
        delta = baseline.impact(self.rows, baseline.changes("v3.18.1", "v3.19.1"))
        ui = "apps/zgx/ui/"
        self.assertIn("BOT-03", delta[ui + "screens/bots/issues_tab.luau"]["scenarios"])
        self.assertIn("QUOTE-01", delta[ui + "ds/quote.luau"]["scenarios"])
        self.assertIn("MOVE-SIDE", delta[ui + "ds/motion.luau"]["scenarios"])
        self.assertEqual(delta[ui + "screens/chat/bot_tickets.luau"]["change"], "D")

    def test_blockers(self):
        row = self.rows[0]
        key = row["id"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            report = {key: {}}
            for platform in baseline.PLATFORMS:
                record = {"base": baseline.PIN, "result": "pass"}
                for side in ("old", "new"):
                    path = root / (platform + side)
                    path.write_bytes(b"test")
                    record[side] = {"path": path.name, "sha256": hashlib.sha256(b"test").hexdigest()}
                report[key][platform] = record
            self.assertFalse(baseline.blockers([row], {}, report, root))
            delta = baseline.impact([row], {row["sources"][0]: "M", "untracked.rs": "A"})
            errors = baseline.blockers([row], delta, report, root)
            self.assertIn(f"{key}: changed {row['sources'][0]}", errors)
            self.assertIn("UNMAPPED: changed untracked.rs", errors)
            del report[key]["Linux"]
            (root / "Windowsold").write_bytes(b"modified")
            errors = baseline.blockers([row], {}, report, root)
            self.assertIn(f"{key}/Linux: missing verified pair", errors)
            self.assertIn(f"{key}/Windows: invalid old", errors)

    def test_separate_data_and_templates(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "pair"
            baseline.isolate(root, self.blobs)
            env = json.loads((root / "env.json").read_text())
            for name in ("NIA_DATA_DIR", "NIA_IPC_PORT"):
                self.assertNotEqual(env["old"][name], env["new"][name])
            sample = "data/templates/nia-v2/ds/sidebar.luau"
            old, new = [root / side / sample for side in ("old", "new")]
            self.assertEqual(old.read_bytes(), new.read_bytes())
            new.write_bytes(b"changed")
            self.assertNotEqual(old.read_bytes(), new.read_bytes())
            with self.assertRaises(FileExistsError):
                baseline.isolate(root, self.blobs)
