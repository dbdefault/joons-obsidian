"""Local CLI contracts. No running Obsidian instance or credentials required."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
EXE = ROOT / "target" / "release" / ("joons-obsidian.exe" if os.name == "nt" else "joons-obsidian")


class SearchContracts(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.cwd = Path(directory.name)
        self.env = {"PATH": str(self.cwd)}
        if os.name == "nt":
            self.env["SystemRoot"] = os.environ["SystemRoot"]

    def cli(self, *args):
        return subprocess.run([EXE, *args], cwd=self.cwd, env=self.env, capture_output=True,
                              encoding="utf-8", timeout=60)

    def test_missing_cli(self):
        result = self.cli("search-cli", "example")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not installed or not on PATH", result.stderr)

    def test_rest_origin_checked_before_key(self):
        for origin in ("https://example.invalid", "https://localhost.example.invalid",
                       "https://127.0.0.1@other.invalid", "https://localhost:1234/path",
                       "https://localhost:0", "https://localhost:99999"):
            with self.subTest(origin=origin):
                self.env["JOONS_OBSIDIAN_REST_URL"] = origin
                result = self.cli("search-rest", "example")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("loopback", result.stderr)
        for origin in ("https://127.0.0.1:27124", "http://localhost:27123", "https://[::1]:27124"):
            self.env["JOONS_OBSIDIAN_REST_URL"] = origin
            self.assertIn("REST_KEY is not set", self.cli("search-rest", "example").stderr)

    @unittest.skipUnless(os.name == "nt", "Windows console launcher")
    def test_windows_cli_output(self):
        shutil.copyfile(sys.executable, self.cwd / "Obsidian.com")
        self.env.update(PYTHONHOME=sys.base_prefix, PYTHONUTF8="1",
                        PATH=os.pathsep.join([str(self.cwd), sys.base_prefix]))
        (self.cwd / "search").write_text("import sys; print(sys.argv[1]); print('note.md:2')",
                                         encoding="utf-8")
        result = self.cli("search-cli", "two words")
        self.assertEqual(result.returncode, 0, result.stderr)
        data = json.loads(result.stdout)
        self.assertEqual(data["exit_code"], 0, data["stderr"])
        self.assertEqual(data["stdout"].splitlines(), ["query=two words", "note.md:2"])



    def test_omnisearch_origin_checked(self):
        for origin in ("http://example.invalid:51361", "http://127.0.0.1@evil.invalid", "http://localhost:0"):
            with self.subTest(origin=origin):
                self.env["JOONS_OMNISEARCH_URL"] = origin
                result = self.cli("search-omnisearch", "example")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("loopback", result.stderr)


if __name__ == "__main__":
    unittest.main()
