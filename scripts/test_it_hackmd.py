"""it_hackmd.py 與 it_synth.py 的單元測試：python -m unittest discover -s scripts

只測腳本本身的邏輯（產生器、清單、報告解析、去向與位元組比對、清理）；端到端的整合流程由
`python scripts/it_hackmd.py` 執行，結果寫到 data/test/reports/。
"""

import os
import shutil
import stat
import tempfile
import unittest
import unicodedata
from pathlib import Path

import it_hackmd
import it_synth


SAMPLE_REPORT = """匯入筆記 3、圖片 1、略過 4 個檔案（非空 2 項）
改名（2）
  café.md\tcafé 2.md
  long-xxxxxxxx.md\tlong-xxxxxxxx.md
略過（3 項，共 4 個檔案；非空 2 項）
  [非空] notes/超過.md\t1048577 位元組\t超過上限
  notes/README\t0 位元組\t無副檔名，非 Markdown 檔案
  .mokura/\t120 位元組（含 2 個檔案）\t點開頭的系統資料
仍指向外部的圖片（沒有下載）（1）
  notes/a.md\thttps://example.invalid/x.png
找不到的圖片（1）
  notes/b.md\tassets/missing.png
"""


class Generator(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="it-synth-")
        self.root = Path(self.tmp) / "src"
        self.meta = it_synth.generate(self.root)

    def tearDown(self):
        it_hackmd.clean_rmtree(Path(self.tmp))

    def test_size_boundaries(self):
        near = self.root / self.meta["paths"]["near_limit"]
        over = self.root / self.meta["paths"]["over_limit"]
        self.assertEqual(near.stat().st_size, it_synth.NOTE_LIMIT - 64)
        self.assertEqual(over.stat().st_size, it_synth.NOTE_LIMIT + 1)

    def test_encodings_and_line_endings(self):
        crlf = (self.root / self.meta["paths"]["crlf"]).read_bytes()
        self.assertIn(b"\r\n", crlf)
        self.assertEqual(crlf.replace(b"\r\n", b"").count(b"\n"), 0)
        bom = (self.root / self.meta["paths"]["bom"]).read_bytes()
        self.assertTrue(bom.startswith(b"\xef\xbb\xbf"))
        latin1 = (self.root / self.meta["paths"]["latin1"]).read_bytes()
        with self.assertRaises(UnicodeDecodeError):
            latin1.decode("utf-8")

    def test_local_image_is_valid_png(self):
        png = (self.root / self.meta["paths"]["pic"]).read_bytes()
        self.assertTrue(png.startswith(b"\x89PNG\r\n\x1a\n"))
        self.assertTrue(png.endswith(b"IEND\xaeB`\x82"))

    def test_illegal_names_are_never_written(self):
        # NTFS 會把 `:` 當成備用資料串流，若交給作業系統寫入會留下假檔 bad
        self.assertFalse((self.root / "notes" / "bad").exists())
        failed = {item["path"] for item in self.meta["failed"]}
        self.assertIn("notes/bad:name.md", failed)
        self.assertIn("notes/q?mark.md", failed)

    def test_failures_are_reported_not_silent(self):
        created = set(self.meta["created"])
        failed = {item["path"] for item in self.meta["failed"]}
        self.assertFalse(created & failed)
        for item in self.meta["failed"]:
            self.assertTrue(item["reason"])

    def test_symlink_either_created_or_reported(self):
        link = "notes/連結.md"
        if link in self.meta["created"]:
            self.assertTrue(os.path.islink(self.root / link))
        else:
            self.assertIn(link, {item["path"] for item in self.meta["failed"]})

    def test_sentinels_and_private_note(self):
        plain = (self.root / self.meta["paths"]["plain"]).read_text(encoding="utf-8")
        self.assertIn(self.meta["sentinels"]["public"], plain)
        private = (self.root / self.meta["paths"]["private"]).read_text(encoding="utf-8")
        self.assertIn("private: true", private)
        self.assertIn(self.meta["sentinels"]["private"], private)

    def test_nfc_and_nfd_names_are_distinct_on_disk(self):
        nfc_path = self.root / self.meta["paths"]["nfc"]
        nfd_path = self.root / self.meta["paths"]["nfd"]
        self.assertEqual(unicodedata.normalize("NFC", self.meta["nfd_name"]), self.meta["nfc_name"])
        self.assertNotEqual(self.meta["paths"]["nfc"], self.meta["paths"]["nfd"])
        self.assertTrue(nfc_path.exists())
        self.assertTrue(nfd_path.exists())

    def test_refuses_non_empty_target(self):
        with self.assertRaises(SystemExit):
            it_synth.generate(self.root)


class Manifest(unittest.TestCase):
    def test_lists_files_with_hash_and_size(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "sub").mkdir()
            (root / "sub" / "a.md").write_bytes(b"abc")
            (root / "b.png").write_bytes(b"")
            items = it_hackmd.manifest(root)
            self.assertEqual([item["path"] for item in items], ["b.png", "sub/a.md"])  # 只列檔案與符號連結
            by_path = {item["path"]: item for item in items}
            self.assertEqual(by_path["sub/a.md"]["sha256"], it_hackmd.sha256_bytes(b"abc"))
            self.assertEqual(by_path["sub/a.md"]["size"], 3)
            self.assertEqual(by_path["sub/a.md"]["kind"], "file")
            self.assertEqual(by_path["b.png"]["sha256"], it_hackmd.sha256_bytes(b""))

    def test_symlink_is_recorded_not_followed(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "target.md").write_bytes(b"x")
            try:
                os.symlink(root / "target.md", root / "link.md")
            except OSError:
                self.skipTest("本機沒有建立符號連結的權限")
            by_path = {item["path"]: item for item in it_hackmd.manifest(root)}
            self.assertEqual(by_path["link.md"]["kind"], "symlink")
            self.assertIsNone(by_path["link.md"]["sha256"])


class ImportReport(unittest.TestCase):
    def test_parses_all_sections(self):
        report = it_hackmd.parse_import_report(SAMPLE_REPORT)
        self.assertEqual((report["notes"], report["images"]), (3, 1))
        self.assertEqual(report["skipped_files"], 4)
        self.assertEqual(report["skipped_nonempty"], 2)
        self.assertEqual(report["renamed"][0], ("café.md", "café 2.md"))
        self.assertEqual(len(report["renamed"]), 2)
        first = report["skipped"][0]
        self.assertEqual((first["path"], first["bytes"], first["nonempty"]), ("notes/超過.md", 1048577, True))
        self.assertEqual(report["skipped"][1]["nonempty"], False)
        hidden = report["skipped"][2]
        self.assertEqual((hidden["path"], hidden["files"]), (".mokura/", 2))
        self.assertEqual(report["remote_images"], [("notes/a.md", "https://example.invalid/x.png")])
        self.assertEqual(report["missing_images"], [("notes/b.md", "assets/missing.png")])

    def test_rejects_unknown_format(self):
        with self.assertRaises(ValueError):
            it_hackmd.parse_import_report("隨便的文字\n")


class ByteComparison(unittest.TestCase):
    def test_identical(self):
        self.assertEqual(it_hackmd.compare_bytes(b"a\nb", b"a\nb"), ("same", []))

    def test_only_link_lines_may_change(self):
        src = "# t\n![圖](../assets/a.png)\nplain\n".encode("utf-8")
        dst = "# t\n![圖](attachments/a-1.png)\nplain\n".encode("utf-8")
        kind, lines = it_hackmd.compare_bytes(src, dst)
        self.assertEqual((kind, lines), ("rewrite", [2]))

    def test_other_changes_fail(self):
        kind, lines = it_hackmd.compare_bytes(b"a\nplain\n", b"a\nchanged\n")
        self.assertEqual((kind, lines), ("diff", [2]))

    def test_crlf_or_bom_change_is_a_diff(self):
        self.assertEqual(it_hackmd.compare_bytes(b"a\r\nb\r\n", b"a\nb\n")[0], "diff")
        self.assertEqual(it_hackmd.compare_bytes(b"x", b"\xef\xbb\xbfx")[0], "diff")

    def test_line_count_change_fails(self):
        self.assertEqual(it_hackmd.compare_bytes(b"a\nb", b"a\nb\nc")[0], "diff")


class Accounting(unittest.TestCase):
    def setUp(self):
        self.source = [
            {"path": "notes/a.md", "kind": "file", "size": 1, "sha256": "h-a"},
            {"path": "notes/說.md", "kind": "file", "size": 1, "sha256": "h-b"},
            {"path": "notes/big.md", "kind": "file", "size": 9, "sha256": "h-big"},
            {"path": "notes/link.md", "kind": "symlink", "size": 0, "sha256": None},
            {"path": "assets/p.png", "kind": "file", "size": 4, "sha256": "h-png"},
            {"path": "notes/x.txt", "kind": "file", "size": 1, "sha256": "h-txt"},
            {"path": ".mokura/c.toml", "kind": "file", "size": 1, "sha256": "h-kb"},
        ]
        self.vault = [
            {"path": "notes/a.md", "kind": "file", "size": 1, "sha256": "h-a"},
            {"path": "說.md", "kind": "file", "size": 1, "sha256": "h-b"},
            {"path": "attachments/p-1.png", "kind": "file", "size": 4, "sha256": "h-png"},
        ]
        self.report = it_hackmd.parse_import_report(
            "匯入筆記 2、圖片 1、略過 4 個檔案（非空 3 項）\n"
            "改名（1）\n  notes/說.md\t說.md\n"
            "略過（4 項，共 4 個檔案；非空 3 項）\n"
            "  [非空] notes/big.md\t9 位元組\t超過上限\n"
            "  notes/link.md\t0 位元組\t符號連結不匯入\n"
            "  notes/x.txt\t1 位元組\t非 Markdown\n"
            "  .mokura/\t1 位元組（含 1 個檔案）\t點開頭的系統資料\n"
        )

    def test_every_source_item_has_a_destination(self):
        result = it_hackmd.account(self.source, self.vault, self.report)
        self.assertEqual(result["problems"], [])
        self.assertEqual(result["duplicate_targets"], [])
        self.assertEqual(result["counts"]["note_mapped"], 2)
        self.assertEqual(result["counts"]["attachment_copied"], 1)
        self.assertEqual(result["counts"]["note_skipped"], 1)
        self.assertEqual(result["counts"]["symlink_skipped"], 1)

    def test_silent_loss_is_reported(self):
        vault = [item for item in self.vault if item["path"] != "說.md"]
        result = it_hackmd.account(self.source, vault, self.report)
        self.assertEqual([p["path"] for p in result["problems"]], ["notes/說.md"])

    def test_unlisted_symlink_is_reported(self):
        report = dict(self.report, skipped=[i for i in self.report["skipped"] if i["path"] != "notes/link.md"])
        result = it_hackmd.account(self.source, self.vault, report)
        self.assertIn("notes/link.md", [p["path"] for p in result["problems"]])

    def test_duplicate_targets_are_detected(self):
        report = dict(self.report, renamed=[("notes/說.md", "notes/a.md")])
        result = it_hackmd.account(self.source, self.vault, report)
        self.assertIn("notes/a.md", result["duplicate_targets"])

    def test_hidden_folder_prefix_counts_as_skipped(self):
        report = dict(self.report)
        result = it_hackmd.account(self.source, self.vault, report)
        self.assertNotIn(".mokura/c.toml", [p["path"] for p in result["problems"]])


class Helpers(unittest.TestCase):
    def test_p5_detection(self):
        long_name = "long-" + "x" * 115 + ".md"
        self.assertTrue(it_hackmd.p5_truncated(long_name, "long-" + "x" * 73 + ".md"))
        self.assertFalse(it_hackmd.p5_truncated(long_name, long_name))

    def test_is_note(self):
        self.assertTrue(it_hackmd.is_note("a/b.MD"))
        self.assertTrue(it_hackmd.is_note("a.markdown"))
        self.assertFalse(it_hackmd.is_note("README"))
        self.assertFalse(it_hackmd.is_note("pic.png"))

    def test_clean_rmtree_removes_read_only_files(self):
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / "run"
            (target / "git").mkdir(parents=True)
            locked = target / "git" / "object"
            locked.write_bytes(b"x")
            os.chmod(locked, stat.S_IREAD)
            it_hackmd.clean_rmtree(target)
            self.assertFalse(target.exists())

    def test_redact_replaces_sentinels_and_paths(self):
        text = it_hackmd.redact("search 合成哨兵甲 at /x/run", {"public": "合成哨兵甲"}, "/x/run", "/x")
        self.assertEqual(text, "search <哨兵:public> at <RUN>")

    def test_refuses_non_sqlite_backend(self):
        previous = os.environ.get("MOKURA_TEST_BACKEND")
        os.environ["MOKURA_TEST_BACKEND"] = "postgres"
        try:
            self.assertEqual(it_hackmd.main([]), 2)
        finally:
            if previous is None:
                del os.environ["MOKURA_TEST_BACKEND"]
            else:
                os.environ["MOKURA_TEST_BACKEND"] = previous


class KnownDefects(unittest.TestCase):
    @unittest.skip(
        "匯入把主檔名截到 80 個字元。"
        "重現：匯入含 120 位元組 ASCII 主檔名的筆記，目標檔名變為 80 字元。"
        "修正產品後移除此 skip；整合流程的對應檢查是 IT-04b（known-defect）。"
    )
    def test_p5_long_name_is_not_truncated(self):
        server = it_hackmd.REPO / "target" / "debug" / f"mokura-server{it_hackmd.EXE}"
        if not server.is_file():
            self.skipTest("需要先 cargo build -p mokura-server")
        with tempfile.TemporaryDirectory() as folder:
            src = Path(folder) / "src"
            src.mkdir()
            name = "long-" + "x" * 115 + ".md"
            (src / name).write_bytes(b"# long\n")
            vault = Path(folder) / "vault"
            vault.mkdir()
            cfg = Path(folder) / "mokura.toml"
            cfg.write_text(
                f"data_dir = '{(Path(folder) / 'data').as_posix()}'\n"
                f"vault_dir = '{vault.as_posix()}'\n[database]\nbackend = 'sqlite'\n",
                encoding="utf-8",
            )
            env = {k: v for k, v in os.environ.items() if not k.startswith("MOKURA_")}
            env["MOKURA_DB_BACKEND"] = "sqlite"
            import subprocess
            result = subprocess.run([str(server), "-c", str(cfg), "import", str(src)],
                                    capture_output=True, env=env, timeout=120)
            self.assertEqual(result.returncode, 0)
            self.assertTrue((vault / name).exists(), "主檔名不應被截斷")


if __name__ == "__main__":
    unittest.main()
