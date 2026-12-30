"""Local CLI contracts. No running Obsidian instance or credentials required."""
import hashlib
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


class NoteMcpContracts(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.vault = Path(directory.name)
        config = self.vault / "ripgrep.conf"
        config.write_text("--max-depth=0\n", encoding="utf-8")
        aliases = {
            "Docs": str(self.vault),
            "문서": str(self.vault / "not-created"),
            "bad/root": str(self.vault),
            "relative": "private-relative",
        }
        self.base_env = {**os.environ, "JOONS_CONTRACT_PROBE": "0",
                         "JOONS_OBSIDIAN_VAULTS": json.dumps(aliases),
                         "RIPGREP_CONFIG_PATH": str(config)}
        self.base_env.pop("JOONS_OBSIDIAN_DEFAULT_VAULT", None)
        self.start_server()

    def start_server(self, default=None):
        env = dict(self.base_env)
        if default is not None:
            env["JOONS_OBSIDIAN_DEFAULT_VAULT"] = str(default)
        self.server = subprocess.Popen(
            [EXE, "serve"], cwd=self.vault, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            text=True, encoding="utf-8", env=env)
        self.addCleanup(self.close_server, self.server)
        self.request_id = 0
        self.request("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                    "clientInfo": {"name": "test", "version": "1"}})
        self.send({"method": "notifications/initialized"})

    @staticmethod
    def close_server(server):
        server.stdin.close()
        try:
            server.wait(timeout=10)
        finally:
            if server.poll() is None:
                server.kill()
                server.wait()
            server.stdout.close()

    def send(self, message):
        self.server.stdin.write(json.dumps({"jsonrpc": "2.0", **message}) + "\n")
        self.server.stdin.flush()

    def request(self, method, params):
        self.request_id += 1
        self.send({"id": self.request_id, "method": method, "params": params})
        return json.loads(self.server.stdout.readline())

    def call(self, name, **arguments):
        return self.request("tools/call", {"name": name, "arguments": {
            "vault": str(self.vault), **arguments}})

    def test_nul_search_text_is_rejected_before_launch_or_http(self):
        for name, field, extra in [
            ("notes.search_rg", "pattern", {"vault": "Docs"}),
            ("notes.search_cli", "query", {"limit": "1"}),
            ("notes.search_omnisearch", "query", {}),
            ("notes.search_rest", "query", {}),
        ]:
            with self.subTest(name=name):
                args = {field: "JOONS\0x", **extra}
                reply = self.request("tools/call", {"name": name, "arguments": args})
                error = reply["error"]
                self.assertEqual(error["code"], -32602)
                self.assertEqual(error["data"], {"error_code": "INVALID_ARGUMENTS", "field": field})
                self.assertNotIn("JOONS", error["message"])
        folder = self.call("notes.search_rg", pattern="test", folder="JOONS\0x")
        self.assertEqual(folder["error"]["data"]["error_code"], "INVALID_PATH")

    def test_folder_error_instead_of_windows_access_denied(self):
        (self.vault / "work").mkdir()
        for folder in (".", "work"):
            with self.subTest(folder=folder):
                error = self.call("notes.read", path=folder)["error"]
                self.assertEqual(error["data"]["error_code"], "INVALID_ARGUMENT")
                self.assertIn("is a directory", error["message"])
                self.assertIn("notes.list", error["message"])

    @unittest.skipUnless(os.name == "nt", "Windows path aliases")
    def test_windows_device_and_stream_paths_are_rejected_before_io(self):
        (self.vault / "work").mkdir()
        (self.vault / "a.md").write_bytes(b"private marker")
        for tool, params in [
            ("notes.read", {"path": "a.md::$DATA"}),
            ("notes.read", {"path": "a.md::$data"}),
            ("notes.read", {"path": "a.md:stream"}),
            ("notes.read", {"path": "a.md."}),
            ("notes.read", {"path": "a.md "}),
            ("notes.read", {"path": "a*.md"}),
            ("notes.read", {"path": "NUL.txt"}),
            ("notes.list", {"path": "work."}),
            ("wiki.sources", {"path": "work "}),
            ("notes.search_rg", {"folder": "work.", "pattern": "x"}),
        ]:
            with self.subTest(tool=tool, params=params):
                result = self.call(tool, **params)
                self.assertNotIn("private marker", json.dumps(result))
                self.assertEqual(result["error"]["data"]["error_code"], "INVALID_PATH")
        self.assertIn("result", self.call("notes.list", path="."))

    def test_cli_rejects_invalid_paths_before_running_a_program(self):
        self.base_env["PATH"] = str(self.vault)
        self.start_server()
        for path in ["", "  ", "../outside", "/outside", "sub/../file", "a\x00b"]:
            with self.subTest(path=path):
                result = self.call("notes.search_cli", vault="Docs", path=path, query="needle")
                self.assertEqual(result["error"]["data"]["error_code"], "INVALID_PATH")

    def test_links_check_registered_prefixes_only_after_local_lookup(self):
        (self.vault / "local.md").write_bytes(b"[[Docs/local]] [[Other/a.md#title|link]] "
                                            b"[[Other/b]] [[Other/missing]] [[Unknown/a]] "
                                            b"[[Other/../local]] [[Other/a]] [[Other/attachment.pdf]]")
        (self.vault / "Other").mkdir()
        (self.vault / "Other" / "b.md").write_bytes(b"ok")
        with tempfile.TemporaryDirectory() as folder:
            outside = Path(folder)
            (outside / "a.md").write_bytes(b"private marker")
            (outside / "attachment.pdf").write_bytes(b"not a note")
            self.base_env["JOONS_OBSIDIAN_VAULTS"] = json.dumps(
                {"Docs": str(self.vault), "Other": folder})
            self.start_server()
            result = self.call("notes.links", vault="Docs")["result"]["structuredContent"]
            self.assertEqual(sorted(result["broken_targets"]),
                             ["Other/../local", "Other/attachment.pdf", "Other/missing", "Unknown/a"])
            self.assertEqual(result["broken_count"], 4)
            self.assertNotIn("private marker", json.dumps(result))
            self.assertNotIn(outside.name, json.dumps(result))
            self.assertEqual(self.call("notes.links", vault="Docs", limit="1", offset="3")
                             ["result"]["structuredContent"]["broken_targets"], ["Unknown/a"])

    def test_source_default_never_becomes_a_wiki_or_plugin_destination(self):
        def call(name, **args):
            return self.request("tools/call", {"name": name, "arguments": args})

        def schema():
            return {t["name"]: t["inputSchema"] for t in
                    self.request("tools/list", {})["result"]["tools"]}

        source = self.vault / "ordinary source"
        source.mkdir()
        (source / "a.md").write_bytes(b"source")
        (self.vault / "a.md").write_bytes(b"explicit")
        original = schema()
        self.assertEqual(call("notes.read", path="a.md")["error"]["code"], -32602)
        self.start_server(source)
        active = schema()
        changed = {k for k in original if original[k] != active[k]}
        self.assertEqual(changed, {"notes.read", "notes.list", "notes.links", "notes.search_rg",
                                   "notes.write", "notes.standardize", "wiki.sources"})
        for name in changed:
            self.assertNotIn("vault", active[name]["required"])
        self.assertIn("vault", active["wiki.write"]["required"])
        self.assertNotIn(source.name, json.dumps(active))
        self.assertEqual(call("notes.read", path="a.md")["result"]["structuredContent"]["content"],
                         "source")
        self.assertEqual(call("notes.read", vault="Docs", path="a.md")
                         ["result"]["structuredContent"]["content"], "explicit")
        for bad in [None, "", False, "unregistered", "../"]:
            self.assertIn("error", call("notes.read", vault=bad, path="a.md"))
        for name in ["notes.guide", "notes.vaults"]:
            result = call(name)
            self.assertIn("result", result)
            self.assertNotIn(source.name, json.dumps(result))
            self.assertIn("error", call(name, vault=str(source)))
        for args in [{}, {"vault": "Docs"}, {"vault": None}]:
            blocked = call("wiki.write", path="wrong.md", content="blocked", **args)
            self.assertEqual(blocked["error"]["code"], -32602)
        self.assertFalse((source / "wrong.md").exists())
        self.assertFalse((self.vault / "wrong.md").exists())
        self.assertIn("result", call("notes.write", path="new/a.md", content="ok", mode="create"))
        self.assertEqual((source / "new" / "a.md").read_bytes(), b"ok")
        self.assertFalse((self.vault / "new").exists())

    def test_missing_or_invalid_default_never_uses_the_working_directory(self):
        (self.vault / "a.md").write_bytes(b"hidden")
        for default in ["Docs", self.vault / "absent"]:
            self.start_server(default)
            ans = self.request("tools/call", {"name": "notes.read", "arguments": {"path": "a.md"}})
            self.assertIn("error", ans)
            self.assertNotIn("hidden", json.dumps(ans))
            self.assertIn("result", self.call("notes.read", path="a.md"))
        self.assertFalse((self.vault / "absent").exists())

    def test_unapproved_absolute_vault_is_rejected_before_file_access(self):
        with tempfile.TemporaryDirectory() as outside:
            note = Path(outside) / "sample.md"
            note.write_bytes(b"fixture")
            for name, args in [
                ("notes.read", {"path": note.name}),
                ("notes.list", {}),
                ("notes.links", {}),
                ("notes.search_rg", {"pattern": "fixture"}),
                ("notes.standardize", {"path": note.name}),
                ("notes.write", {"path": "new.md", "mode": "create", "content": "test"}),
                ("wiki.sources", {"path": "."}),
            ]:
                with self.subTest(name=name):
                    response = self.call(name, vault=outside, **args)
                    self.assertIn("error", response)
                    self.assertEqual(response["error"]["data"]["error_code"], "VAULT_NOT_FOUND")
                    self.assertNotIn(outside, response["error"]["message"])
            self.assertEqual(list(Path(outside).iterdir()), [note])

    def test_registered_names_are_read_only_and_usable_on_the_same_host(self):
        catalog = self.request("tools/list", {})["result"]["tools"]
        tools = {t["name"]: t for t in catalog}
        self.assertIn("notes.vaults", tools.keys())
        tool = tools["notes.vaults"]
        self.assertTrue(tool["annotations"]["readOnlyHint"])
        self.assertFalse(tool["annotations"]["destructiveHint"])
        self.assertEqual(list(tool["inputSchema"]["properties"]), ["offset"])

        def page(**args):
            return self.request("tools/call", {"name": "notes.vaults", "arguments": args})

        response = page()
        data = response["result"]["structuredContent"]
        self.assertEqual(data, {
            "names": ["Docs", "문서"], "total": 2, "offset": "0",
            "truncated": False, "next_offset": None, "access_checked": False,
        })
        self.assertNotIn(self.vault.name, json.dumps(response))
        self.assertNotIn("private-relative", json.dumps(response))
        self.assertFalse((self.vault / "not-created").exists())
        self.assertEqual(page(offset="1")["result"]["structuredContent"]["names"], ["문서"])
        self.assertEqual(page(offset=1)["result"]["structuredContent"]["names"], ["문서"])
        for args in [{"vault": "Docs"}, {"path": "."}, {"offset": "-1"},
                     {"offset": "3"}, {"offset": None}]:
            error = page(**args)["error"]
            self.assertEqual(error["code"], -32602)
        for args in [{"offset": "-1"}, {"offset": "3"}, {"offset": "abc"}]:
            error = page(**args)["error"]
            self.assertEqual(error["data"]["error_code"], "INVALID_ARGUMENT")
            self.assertIn("INVALID_ARGUMENT", error["message"])
            self.assertIn("allowed", error["data"])
        (self.vault / "readme.md").write_bytes(b"local")
        for name in ("Docs", "./Docs", ".\\Docs"):
            result = self.call("notes.read", vault=name, path="readme.md")["result"]
            self.assertEqual(result["structuredContent"]["content"], "local")
        error = self.call("notes.read", vault="docs", path="readme.md")["error"]
        self.assertEqual(error["data"]["error_code"], "VAULT_NOT_FOUND")
        self.assertIn("notes.vaults", error["message"])
        self.assertNotIn(self.vault.name, json.dumps(error))
        error = self.call("wiki.write", vault="Docs", path="new.md", content="no")["error"]
        self.assertEqual(error["data"]["error_code"], "WIKI_ROOT_REQUIRED")
        self.assertFalse((self.vault / "new.md").exists())

    def test_versioned_note_receipts_and_repeated_appends(self):
        def token(raw):
            return "sha256:" + hashlib.sha256(raw).hexdigest()

        name = "별표.md"
        path = self.vault / name
        start = "# Title\r\n가🌏\n"
        suffix = "다음\n"
        first = token(start.encode())
        latest = token((start + suffix).encode())
        schema = next(t for t in self.request("tools/list", {})["result"]["tools"]
                      if t["name"] == "notes.write")
        fields = schema["inputSchema"]
        self.assertIn("expected_version", fields["properties"])
        self.assertNotIn("expected_version", fields["required"])
        self.assertFalse(schema["annotations"]["readOnlyHint"])
        receipt = self.call("notes.write", vault="Docs", path=name, content=start,
                            mode="create")["result"]["structuredContent"]
        self.assertIs(receipt["written_bytes_verified"], True)
        self.assertEqual(receipt["version_token"], first)
        read = self.call("notes.read", vault="Docs", path=name)["result"]["structuredContent"]
        self.assertEqual(read["version_token"], first)
        self.assertEqual(read["sha256"], first[7:])
        for attempt in range(2):
            reply = self.call("notes.write", vault="Docs", path=name, mode="append",
                              content=suffix, expected_version=first)
            if attempt == 0:
                data = reply["result"]["structuredContent"]
                self.assertEqual(data["version_token"], latest)
                self.assertIs(data["written_bytes_verified"], True)
            else:
                self.assertEqual(reply["error"]["code"], -32602)
                self.assertEqual(reply["error"]["data"]["error_code"], "VERSION_MISMATCH")
                self.assertNotIn(first, reply["error"]["message"])
            self.assertEqual(path.read_bytes(), (start + suffix).encode())

    def test_guard_precedes_creation_and_detects_same_size_edits(self):
        path = self.vault / "a.md"
        path.write_bytes(b"EDIT")
        token = "sha256:" + hashlib.sha256(b"edit").hexdigest()
        failed = self.call("notes.write", path="new/never.md", mode="create",
                           content="blocked", expected_version=token)
        self.assertEqual(failed["error"]["code"], -32602)
        self.assertFalse((self.vault / "new").exists())
        for value in ("", "not-a-token", None, True, token.upper(), token + "\n", token):
            with self.subTest(invalid=value):
                result = self.call("notes.write", path=path.name, mode="append",
                                   content="never", expected_version=value)["error"]
                self.assertEqual(result["code"], -32602)
                if value == token:
                    self.assertEqual(result["data"]["error_code"], "VERSION_MISMATCH")
                self.assertEqual(path.read_bytes(), b"EDIT")
        path.write_bytes(b"a\xff")
        read = self.call("notes.read", path=path.name)["result"]["structuredContent"]
        self.assertTrue(read["encoding_lossy"])
        self.assertEqual(read["sha256"], hashlib.sha256(path.read_bytes()).hexdigest())
        path.write_bytes(b"a" * (1024 * 1024 + 1))
        preview = self.call("notes.read", path=path.name)["result"]["structuredContent"]
        self.assertTrue(preview["truncated"])
        self.assertNotIn("sha256", preview)
        self.assertNotIn("version_token", preview)

    def test_unknown_fields_do_not_change_or_widen_a_request(self):
        note = self.vault / "sample.md"
        note.write_bytes(b"before")
        for tool, args in [
            ("notes.write", dict(path=note.name, mode="append", content="after",
                                 expected_version="stale")),
            ("notes.list", dict(pat="missing")),
            ("notes.search_rg", dict(pattern="before", folde="missing")),
            ("notes.read", dict(path=note.name, mod="info")),
        ]:
            with self.subTest(tool=tool):
                result = self.call(tool, **args)
                self.assertEqual(result.get("error", {}).get("code"), -32602)
                self.assertEqual(note.read_bytes(), b"before")
        error = self.call("notes.read", path=note.name, mode="info")["error"]
        self.assertIn("files.read", error["message"])

    def test_search_preview_warns_only_when_decoding_replaced_bytes(self):
        path = self.vault / "preview.md"
        for raw, lossy in [(b"needle-\xff\n", True), ("needle-�\n".encode(), False)]:
            with self.subTest(lossy=lossy):
                path.write_bytes(raw)
                result = self.call("notes.search_rg", pattern="needle", vault="Docs")["result"]
                self.assertFalse(result.get("isError"))
                page = result["structuredContent"]
                self.assertIn("needle-�", page["stdout"])
                self.assertIs(page.get("encoding_lossy", False), lossy)
                self.assertIs(bool(page.get("warning")), lossy)
                self.assertEqual(json.loads(result["content"][0]["text"]), page)
                self.assertEqual(page["matches"][0]["relative_path"], path.name)
                self.assertFalse(page["truncated"])
                self.assertEqual(path.read_bytes(), raw)

    def test_list_path_and_search_offset(self):
        (self.vault / "sub").mkdir()
        (self.vault / "sub/a.md").write_text("needle", encoding="utf-8")
        for name, key, base, valid in [
            ("notes.list", "path", {}, "sub"),
            ("notes.search_rg", "offset", {"pattern": "needle"}, "0"),
        ]:
            with self.subTest(name=name):
                for extra in [{}, {key: valid}]:
                    result = self.call(name, **base, **extra)["result"]["structuredContent"]
                    self.assertIn("a.md", result["stdout"])
                for invalid in [1, None]:
                    with self.subTest(value=invalid):
                        reply = self.call(name, **base, **{key: invalid})
                        self.assertEqual(reply.get("error", {}).get("code"), -32602, reply)

    def test_cursors_are_unsigned_decimal_strings(self):
        (self.vault / "a.md").write_text("needle", encoding="utf-8")
        for name, base in [
            ("notes.search_rg", {"pattern": "needle"}),
            ("wiki.sources", {"path": ""}),
        ]:
            self.assertIn("result", self.call(name, **base, offset="0"))
            for cursor in ["+0", "-0", "", " 0", 0, None]:
                with self.subTest(name=name, cursor=cursor):
                    reply = self.call(name, **base, offset=cursor)
                    self.assertEqual(reply.get("error", {}).get("code"), -32602)

    def test_read_tools_advertise_required_paths(self):
        tools = {t["name"]: t for t in self.request("tools/list", {})["result"]["tools"]}
        for name in ["notes.read", "wiki.sources"]:
            with self.subTest(name=name):
                self.assertEqual(tools[name]["inputSchema"]["required"], ["vault", "path"])

    def test_links_reports_unreadable_note(self):
        clean = self.call("notes.links")["result"]["structuredContent"]
        self.assertEqual(clean["broken_targets"], [])
        (self.vault / "invalid.md").write_bytes(bytes([0xff]))
        reply = self.call("notes.links")
        self.assertIn("invalid.md", reply.get("error", {}).get("message", ""), reply)

    def test_invalid_search_and_page_inputs_are_rejected_with_allowed_values(self):
        listed = self.call("notes.list")["result"]["structuredContent"]
        self.assertEqual(listed["vault"], str(self.vault))
        for args in [
            {"query": "JOONS", "format": "bogus"},
            {"query": "JOONS", "limit": "bogus"},
            {"query": "JOONS", "limit": "-1"},
            {"query": "JOONS", "limit": "0"},
            {"query": ""},
        ]:
            with self.subTest(cli=args):
                error = self.request("tools/call", {"name": "notes.search_cli", "arguments": args})["error"]
                self.assertEqual(error["code"], -32602)
                self.assertEqual(error["data"]["error_code"], "INVALID_ARGUMENT")
        for name in ["notes.search_rest", "notes.search_omnisearch"]:
            error = self.request("tools/call", {"name": name, "arguments": {"query": ""}})["error"]
            self.assertEqual(error["data"]["error_code"], "INVALID_ARGUMENT")
            error = self.request("tools/call", {"name": name, "arguments": {"query": "x", "limit": "nope"}})["error"]
            self.assertEqual(error["data"]["error_code"], "INVALID_ARGUMENT")
        topic = self.request("tools/call", {"name": "notes.guide", "arguments": {"topic": "zzqqinvalidtopic"}})["error"]
        self.assertEqual(topic["data"]["error_code"], "INVALID_ARGUMENT")
        self.assertIn("markdown", topic["data"]["allowed"])
        self.assertIn("allowed topics", topic["message"])
        wiki = self.call("wiki.sources", path="", offset="999999")["error"]
        self.assertEqual(wiki["data"]["error_code"], "INVALID_ARGUMENT")
        self.assertIn("total", wiki["message"])
        for cursor in ["abc", "-1"]:
            error = self.call("wiki.sources", path="", offset=cursor)["error"]
            self.assertEqual(error["data"]["error_code"], "INVALID_ARGUMENT")
            self.assertIn("unsigned decimal", error["message"])

    def test_links_pages_broken_targets_and_marks_truncation(self):
        for i in range(5):
            (self.vault / f"n{i}.md").write_text(f"[[missing-{i}]]\n", encoding="utf-8")
        first = self.call("notes.links", limit="2")["result"]["structuredContent"]
        self.assertEqual(first["broken_count"], 5)
        self.assertEqual(len(first["broken_targets"]), 2)
        self.assertTrue(first["truncated"])
        self.assertEqual(first["next_offset"], "2")
        last = self.call("notes.links", limit="2", offset=first["next_offset"])["result"]["structuredContent"]
        self.assertEqual(len(last["broken_targets"]), 2)
        rest = self.call("notes.links", limit="2", offset="4")["result"]["structuredContent"]
        self.assertEqual(len(rest["broken_targets"]), 1)
        self.assertFalse(rest["truncated"])
        self.assertIsNone(rest["next_offset"])


if __name__ == "__main__":
    unittest.main()
