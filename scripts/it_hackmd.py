"""HackMD 整合測試腳本。

只用合成資料（it_synth.py 產生），不讀 input/ 內的真實筆記。流程：

1. 產生合成來源資料夾，記下來源清單（路徑、大小、SHA-256，含附件）。
2. 用 `mokura-server import` 匯入到獨立的筆記庫（SQLite，獨立埠，本機 bare Git repo）。
3. 比對來源與筆記庫：每個來源檔都有去向（匯入、附件複製或列入略過清單），匯入後的內容雜湊相同
   （只允許改寫連結的行）。
4. 啟動服務（只關閉自己啟動的 PID），跑 REST、CLI、MCP 與權限檢查；寫入後逐層比對雜湊。
5. 停止服務、備份、重建索引、再比對；最後清除測試目錄（`--keep` 可保留）。

報告寫到 data/test/reports/（在 /data/ 下，不進 Git），只含統計、路徑與雜湊，不含筆記內容。
MOKURA_TEST_BACKEND 只接受 sqlite；PostgreSQL 由協調者在建置機驗證。

用法：
    cargo build -p mokura-server -p mokura-cli
    python scripts/it_hackmd.py            # 跑完整流程並清理
    python scripts/it_hackmd.py --keep     # 保留測試目錄
"""

import argparse
import hashlib
import http.client
import json
import os
import re
import secrets
import shutil
import socket
import stat
import subprocess
import sys
import time
import traceback
import unicodedata
import urllib.parse
from collections import Counter, defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import it_synth  # noqa: E402

REPO = HERE.parent
TEST_ROOT = REPO / "data" / "test"
REPORT_DIR = TEST_ROOT / "reports"
OPENAPI = REPO / "crates" / "mokura-server" / "openapi.json"
EXE = ".exe" if os.name == "nt" else ""

PASS, FAIL, KNOWN, SKIP = "pass", "fail", "known-defect", "skip"

KNOWN_DEFECTS = {
    "P6": "啟動比對只看修改時間，時間相同的檔案略過",
}


# ---------------------------------------------------------------------------
# 純函式（有單元測試，見 test_it_hackmd.py）
# ---------------------------------------------------------------------------

def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def is_note(rel: str) -> bool:
    """與 mokura_core::vault::is_note 相同：副檔名是 md 或 markdown（不分大小寫）。"""
    ext = rel.rsplit(".", 1)[-1].lower() if "." in rel.rsplit("/", 1)[-1] else ""
    return ext in ("md", "markdown")


def nfc(text: str) -> str:
    return unicodedata.normalize("NFC", text)


def manifest(root: Path) -> list[dict]:
    """列出資料夾內所有項目（不跟隨符號連結）：{path, kind, size, sha256}，依路徑排序。

    路徑用 `/` 分隔、保留原始 Unicode 形式（NFC／NFD 不在這裡正規化，方便比對）。
    符號連結只記錄為 kind=symlink，不讀取目標內容。
    """
    items = []
    root = Path(root)
    for current, dirs, files in os.walk(root, followlinks=False):
        for name in dirs + files:
            full = Path(current) / name
            rel = full.relative_to(root).as_posix()
            st = os.lstat(full)
            if stat.S_ISLNK(st.st_mode):
                items.append({"path": rel, "kind": "symlink", "size": 0, "sha256": None})
            elif stat.S_ISREG(st.st_mode):
                data = full.read_bytes()
                items.append({
                    "path": rel,
                    "kind": "file",
                    "size": len(data),
                    "sha256": sha256_bytes(data),
                })
    items.sort(key=lambda item: item["path"])
    return items


def parse_import_report(text: str) -> dict:
    """解析 `mokura-server import` 印出的報告（格式見 crates/mokura-server/src/import.rs 的 Display）。"""
    out = {
        "notes": None,
        "images": None,
        "skipped_files": 0,
        "skipped_nonempty": 0,
        "renamed": [],
        "skipped": [],
        "remote_images": [],
        "missing_images": [],
    }
    lines = text.splitlines()
    head = re.match(r"匯入筆記 (\d+)、圖片 (\d+)", lines[0]) if lines else None
    if not head:
        raise ValueError("匯入報告的第一行格式不符")
    out["notes"], out["images"] = int(head.group(1)), int(head.group(2))
    summary = re.search(r"略過 (\d+) 個檔案（非空 (\d+) 項）", lines[0])
    if summary:
        out["skipped_files"], out["skipped_nonempty"] = int(summary.group(1)), int(summary.group(2))

    section = None
    for line in lines[1:]:
        if line.startswith("改名（"):
            section = "renamed"
            continue
        if line.startswith("略過（"):
            section = "skipped"
            continue
        if line.startswith("仍指向外部的圖片"):
            section = "remote"
            continue
        if line.startswith("找不到的圖片"):
            section = "missing"
            continue
        if not line.startswith("  "):
            section = None
            continue
        body = line[2:]
        if section == "renamed":
            left, right = body.split("\t", 1)
            out["renamed"].append((left, right))
        elif section == "skipped":
            nonempty = body.startswith("[非空] ")
            if nonempty:
                body = body[len("[非空] "):]
            path, size_part, reason = body.split("\t", 2)
            size = re.match(r"(\d+)", size_part)
            files = re.search(r"含 (\d+) 個檔案", size_part)
            out["skipped"].append({
                "path": path,
                "bytes": int(size.group(1)) if size else 0,
                "files": int(files.group(1)) if files else None,
                "nonempty": nonempty,
                "reason": reason,
            })
        elif section == "remote":
            left, right = body.split("\t", 1)
            out["remote_images"].append((left, right))
        elif section == "missing":
            left, right = body.split("\t", 1)
            out["missing_images"].append((left, right))
    return out


def compare_bytes(src: bytes, dst: bytes) -> tuple[str, list[int]]:
    """逐位元組比較一篇筆記。回傳 (結果, 不同的行號)。

    結果：same（相同）、rewrite（只有改寫連結的行不同，允許）、diff（其他不同，視為失敗）。
    """
    if src == dst:
        return "same", []
    a, b = src.split(b"\n"), dst.split(b"\n")
    if len(a) != len(b):
        return "diff", []
    differing = [i for i, (x, y) in enumerate(zip(a, b)) if x != y]
    link_tokens = (b"](", b"[[", b"![")
    if all(any(token in a[i] for token in link_tokens) for i in differing):
        return "rewrite", [i + 1 for i in differing]
    return "diff", [i + 1 for i in differing]


def account(source: list[dict], vault: list[dict], report: dict) -> dict:
    """來源檔的去向：每個來源項目必須是 (a) 匯入成筆記、(b) 附件內容被複製進筆記庫、或 (c) 列在略過清單。

    沒有去向的項目就是 N1 所禁止的靜默遺失。回傳統計與問題清單（只含路徑與原因）。
    """
    vault_files = {item["path"]: item for item in vault if item["kind"] == "file"}
    attachment_hashes = {
        item["sha256"] for item in vault
        if item["kind"] == "file" and item["path"].startswith("attachments/")
    }
    renamed = {src: dst for src, dst in report["renamed"]}
    skipped_exact = {nfc(item["path"]) for item in report["skipped"] if not item["path"].endswith("/")}
    skipped_prefix = [nfc(item["path"]) for item in report["skipped"] if item["path"].endswith("/")]

    def is_skipped(rel: str) -> bool:
        key = nfc(rel)
        return key in skipped_exact or any(key.startswith(prefix) for prefix in skipped_prefix)

    counts = Counter()
    problems = []
    mapped_targets = []
    for item in source:
        rel = item["path"]
        if item["kind"] == "symlink":
            if is_skipped(rel):
                counts["symlink_skipped"] += 1
            else:
                problems.append({"path": rel, "reason": "符號連結既未匯入也未列入略過清單"})
            continue
        if is_note(rel):
            target = renamed.get(rel)
            if target is None:
                target = rel if rel in vault_files else nfc(rel)
            if target in vault_files and not is_skipped(rel):
                counts["note_mapped"] += 1
                mapped_targets.append(target)
            elif is_skipped(rel):
                counts["note_skipped"] += 1
            else:
                problems.append({"path": rel, "reason": "筆記沒有匯入，也沒有列入略過清單"})
        else:
            if item["sha256"] in attachment_hashes:
                counts["attachment_copied"] += 1
            elif is_skipped(rel):
                counts["other_skipped"] += 1
            else:
                problems.append({"path": rel, "reason": "非筆記檔案既未複製為附件，也未列入略過清單"})

    duplicates = [t for t, n in Counter(mapped_targets).items() if n > 1]
    return {
        "counts": dict(counts),
        "problems": problems,
        "duplicate_targets": duplicates,
        "mapped_targets": mapped_targets,
    }


def p5_truncated(src_rel: str, dst_rel: str) -> bool:
    """P5 偵測：目標檔名的主檔名比來源短，代表匯入把檔名截斷了。"""
    src_stem = Path(src_rel).stem
    dst_stem = Path(dst_rel).stem
    return dst_stem != src_stem and len(dst_stem) < len(src_stem)


def case_key(rel: str) -> str:
    return nfc(rel).lower()


def clean_rmtree(path: Path) -> None:
    """刪除測試目錄；Windows 的唯讀檔（Git 物件）要先改權限。"""
    def fix_and_retry(func, target, _exc):
        os.chmod(target, stat.S_IWRITE)
        func(target)
    if path.exists():
        if sys.version_info >= (3, 12):
            shutil.rmtree(path, onexc=fix_and_retry)
        else:
            shutil.rmtree(path, onerror=fix_and_retry)


# ---------------------------------------------------------------------------
# 執行環境
# ---------------------------------------------------------------------------

class Recorder:
    def __init__(self, log_path: Path):
        self.checks: list[dict] = []
        self.commands: list[dict] = []
        self.log_path = log_path

    def add(self, cid: str, title: str, status: str, detail: str = "", **stats) -> None:
        self.checks.append({"id": cid, "title": title, "status": status, "detail": detail, "stats": stats})
        print(f"[{status:>12}] {cid} {title}" + (f" — {detail}" if detail else ""), flush=True)

    def log(self, text: str) -> None:
        with open(self.log_path, "a", encoding="utf-8") as file:
            file.write(text + "\n")

    def guard(self, cid: str, title: str, fn) -> None:
        """執行一組檢查；例外記為 fail（只記型別，詳細堆疊寫進執行日誌，不進報告）。"""
        try:
            fn()
        except Exception as error:  # noqa: BLE001 - 測試腳本要把任何錯誤轉成 fail
            self.log(f"[{cid}] {traceback.format_exc()}")
            self.add(cid, title, FAIL, f"例外：{type(error).__name__}（詳見執行日誌）")

    def totals(self) -> dict:
        totals = Counter(check["status"] for check in self.checks)
        return {key: totals.get(key, 0) for key in (PASS, FAIL, KNOWN, SKIP)}


class Resp:
    def __init__(self, status: int, headers: dict, body: bytes):
        self.status = status
        self.headers = headers
        self.body = body

    def json(self):
        return json.loads(self.body.decode("utf-8"))

    @property
    def text(self) -> str:
        return self.body.decode("utf-8", errors="replace")


class Api:
    def __init__(self, port: int):
        self.port = port

    def call(self, method, path, token=None, body=None, raw=None, content_type=None,
             accept=None, timeout=60) -> Resp:
        headers = {}
        if token:
            headers["Authorization"] = f"Bearer {token}"
        if accept:
            headers["Accept"] = accept
        data = None
        if body is not None:
            data = json.dumps(body, ensure_ascii=False).encode("utf-8")
            headers["Content-Type"] = "application/json"
        if raw is not None:
            data = raw
            headers["Content-Type"] = content_type or "application/octet-stream"
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=timeout)
        try:
            conn.request(method, path, body=data, headers=headers)
            response = conn.getresponse()
            payload = response.read()
            return Resp(response.status, {k.lower(): v for k, v in response.getheaders()}, payload)
        finally:
            conn.close()

    @staticmethod
    def note(path: str) -> str:
        return "/api/v1/notes/" + urllib.parse.quote(path, safe="/")


class Service:
    """只管理自己啟動的服務行程；停止時只對這個 PID 動作。"""

    def __init__(self, binary: Path, config: Path, env: dict, cwd: Path, log_file: Path):
        self.binary = binary
        self.config = config
        self.env = env
        self.cwd = cwd
        self.log_file = log_file
        self.proc = None

    def start(self) -> None:
        handle = open(self.log_file, "ab")
        self.proc = subprocess.Popen(
            [str(self.binary), "-c", str(self.config), "serve"],
            cwd=str(self.cwd), env=self.env, stdout=handle, stderr=subprocess.STDOUT,
        )
        handle.close()

    def wait_ready(self, api: Api, timeout: float = 60) -> bool:
        deadline = time.time() + timeout
        while time.time() < deadline:
            if self.proc.poll() is not None:
                return False
            try:
                if api.call("GET", "/healthz", timeout=3).status == 200:
                    return True
            except OSError:
                pass
            time.sleep(0.3)
        return False

    def running(self) -> bool:
        return self.proc is not None and self.proc.poll() is None

    def stop(self) -> None:
        if not self.running():
            return
        self.proc.terminate()
        try:
            self.proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=15)


def redact(text: str, sentinels: dict, run: str, repo: str) -> str:
    """報告中的指令只保留路徑占位，並把測試哨兵（查詢字串也是筆記內容）換成占位字。"""
    text = text.replace(run, "<RUN>").replace(repo, "<REPO>")
    for label, value in sentinels.items():
        if value:
            text = text.replace(value, f"<哨兵:{label}>")
    return text


def find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def wait_for(predicate, timeout: float, interval: float = 0.5) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if predicate():
            return True
        time.sleep(interval)
    return False


class Context:
    def __init__(self, args, run: Path, server_bin: Path, cli_bin: Path):
        self.args = args
        self.run = run
        self.src = run / "src"
        self.vault = run / "vault"
        self.data = run / "data"
        self.remote = run / "remote.git"
        self.cli_config = run / "cli.toml"
        self.config = run / "mokura.toml"
        self.server_bin = server_bin
        self.cli_bin = cli_bin
        self.port = find_free_port()
        self.api = Api(self.port)
        self.rec = Recorder(run / "run.log")
        self.meta: dict = {}
        self.source: list[dict] = []
        self.report: dict = {}
        self.tokens: dict[str, str] = {}
        self.token_ids: dict[str, str] = {}
        self.secrets_in_memory: list[str] = []
        self.query_snapshot: dict = {}
        self.service: Service | None = None
        self.started = time.strftime("%Y-%m-%dT%H:%M:%S%z")

    def child_env(self, extra: dict | None = None) -> dict:
        # 去掉所有 MOKURA_*，避免外部環境把後端切到 PostgreSQL 或帶入正式的 token／URL
        env = {k: v for k, v in os.environ.items() if not k.startswith("MOKURA_")}
        env["MOKURA_DB_BACKEND"] = "sqlite"
        env["MOKURA_CLI_CONFIG"] = str(self.cli_config)
        if extra:
            env.update(extra)
        return env

    def run_cmd(self, argv: list, env: dict | None = None, cwd: Path | None = None,
                timeout: int = 300, record: bool = True) -> subprocess.CompletedProcess:
        started = time.time()
        result = subprocess.run(
            [str(part) for part in argv], env=env or self.child_env(), cwd=str(cwd or self.run),
            capture_output=True, timeout=timeout,
        )
        if record:
            shown = [redact(str(part), self.meta.get("sentinels", {}), str(self.run), str(REPO)) for part in argv]
            self.report.setdefault("commands", []).append({
                "argv": shown,
                "exit": result.returncode,
                "seconds": round(time.time() - started, 2),
            })
        return result

    def cli(self, *args, token: str | None = None, json_out: bool = True):
        env = self.child_env()
        env["MOKURA_URL"] = f"http://127.0.0.1:{self.port}"
        if token:
            env["MOKURA_TOKEN"] = token
        argv = [self.cli_bin, "--url", env["MOKURA_URL"]]
        if json_out:
            argv.append("--json")
        argv.extend(args)
        result = self.run_cmd(argv, env=env)
        parsed = None
        if json_out and result.returncode == 0:
            try:
                parsed = json.loads(result.stdout.decode("utf-8"))
            except ValueError:
                parsed = None
        return result, parsed


# ---------------------------------------------------------------------------
# 各階段
# ---------------------------------------------------------------------------

def write_config(ctx: Context, cfg_path: Path, data_dir: Path, vault_dir: Path, remote: bool = True) -> Path:
    """寫出測試用的 TOML 設定。路徑一律用 `/`，單引號字串避免 Windows 反斜線被當成跳脫字元。"""
    def posix(path: Path) -> str:
        return path.as_posix()

    lines = [
        f"listen = '127.0.0.1:{ctx.port}'",
        f"data_dir = '{posix(data_dir)}'",
        f"vault_dir = '{posix(vault_dir)}'",
        "",
        "[database]",
        "backend = 'sqlite'",
        "",
        "[git]",
    ]
    if remote:
        lines.append(f"remote = '{posix(ctx.remote)}'")
    lines += [
        "watch_seconds = 2",
        "",
        "[limits]",
        "requests_per_minute = 100000",
        "failed_logins_per_minute = 10000",
        "agent_writes_per_hour = 100000",
        "",
    ]
    cfg_path.parent.mkdir(parents=True, exist_ok=True)
    cfg_path.write_text("\n".join(lines), encoding="utf-8")
    return cfg_path


def phase_generate(ctx: Context) -> None:
    rec = ctx.rec
    meta = it_synth.generate(ctx.src)
    ctx.meta = meta
    ctx.source = manifest(ctx.src)
    notes = [i for i in ctx.source if i["kind"] == "file" and is_note(i["path"])]
    total = sum(i["size"] for i in ctx.source if i["kind"] == "file")
    rec.add("IT-01a", "來源盤點：合成來源清單（路徑、大小、SHA-256）", PASS,
            f"檔案 {sum(1 for i in ctx.source if i['kind'] == 'file')}、筆記 {len(notes)}、"
            f"符號連結 {sum(1 for i in ctx.source if i['kind'] == 'symlink')}、位元組 {total}",
            files=sum(1 for i in ctx.source if i["kind"] == "file"), notes=len(notes), bytes=total)
    rec.add("IT-01b", "來源數與 HackMD 上的筆記總數比對", SKIP,
            "合成資料沒有 HackMD 總數；實際語料時再比對（需使用者提供）")
    failed = meta["failed"]
    rec.add("IT-10a", "合成資料：本機無法建立的項目已略過並回報", PASS,
            f"無法建立 {len(failed)} 項：" + "；".join(f"{f['path']}（{f['reason']}）" for f in failed)
            if failed else "全部項目都已建立",
            failed=len(failed))
    ctx.report["source"] = {
        "files": sum(1 for i in ctx.source if i["kind"] == "file"),
        "notes": len(notes),
        "symlinks": sum(1 for i in ctx.source if i["kind"] == "symlink"),
        "bytes": total,
        "manifest_sha256": sha256_bytes(json.dumps(ctx.source, ensure_ascii=False, sort_keys=True).encode("utf-8")),
        "generator_failed": failed,
    }


def phase_import(ctx: Context) -> None:
    rec = ctx.rec
    ctx.vault.mkdir(parents=True, exist_ok=True)
    ctx.remote.parent.mkdir(parents=True, exist_ok=True)
    # DL-030：遠端必須是 SHA-256 物件格式，與服務端本機 repo 一致（預設 SHA-1 會讓推送失敗）
    git_init = ctx.run_cmd(["git", "init", "--bare", "--object-format=sha256", "--initial-branch=main", "-q", ctx.remote], record=False)
    if git_init.returncode != 0:
        raise RuntimeError("建立本機 bare repo 失敗")
    write_config(ctx, ctx.config, ctx.data, ctx.vault)
    result = ctx.run_cmd([ctx.server_bin, "-c", ctx.config, "import", ctx.src])
    ctx.report["import_exit"] = result.returncode
    text = result.stdout.decode("utf-8", errors="replace")
    rec.log("[import stdout]\n" + text)
    rec.log("[import stderr]\n" + result.stderr.decode("utf-8", errors="replace"))
    rec.add("IT-02a", "mokura-server import 結束碼", PASS if result.returncode == 0 else FAIL,
            f"結束碼 {result.returncode}")
    if result.returncode != 0:
        return
    report = parse_import_report(text)
    ctx.report["import"] = {
        "notes": report["notes"],
        "images": report["images"],
        "skipped_files": report["skipped_files"],
        "skipped_nonempty": report["skipped_nonempty"],
        "renamed": report["renamed"],
        "skipped": report["skipped"],
        "remote_images": report["remote_images"],
        "missing_images": report["missing_images"],
    }
    ctx.import_report = report
    vault = manifest(ctx.vault)
    ctx.vault_before_rerun = vault
    acc = account(ctx.source, vault, report)
    ctx.account = acc
    rec.add("IT-02b", "匯入筆記數與略過清單", PASS if not acc["problems"] else FAIL,
            f"匯入筆記 {report['notes']}、圖片 {report['images']}、略過 {report['skipped_files']} 個檔案"
            f"（非空 {report['skipped_nonempty']} 項）",
            **acc["counts"])
    rec.add("IT-41", "來源 ↔ 筆記庫：每個來源檔都有去向（用改名對照，不只比同名）",
            PASS if not acc["problems"] and not acc["duplicate_targets"] else FAIL,
            "無去向 " + str(len(acc["problems"])) + " 項、目標重複 " + str(len(acc["duplicate_targets"])) + " 項"
            + ("" if not acc["problems"] else "：" + "；".join(f"{p['path']}（{p['reason']}）" for p in acc["problems"])),
            **acc["counts"])
    src_by_path = {i["path"]: i for i in ctx.source if i["kind"] == "file"}
    vault_by_path = {i["path"]: i for i in vault if i["kind"] == "file"}
    renamed = dict(report["renamed"])
    same = rewrite = diff = 0
    diff_paths = []
    for rel in src_by_path:
        if not is_note(rel):
            continue
        target = renamed.get(rel) or (rel if rel in vault_by_path else nfc(rel))
        if target not in vault_by_path or any(s["path"] == rel for s in report["skipped"]):
            continue
        src_bytes = (ctx.src / rel).read_bytes()
        dst_bytes = (ctx.vault / target).read_bytes()
        kind, lines = compare_bytes(src_bytes, dst_bytes)
        if kind == "same":
            same += 1
        elif kind == "rewrite":
            rewrite += 1
        else:
            diff += 1
            diff_paths.append({"path": rel, "lines": lines})
    rec.add("IT-03", "逐檔比對來源與筆記庫（SHA-256，只允許改寫連結的行）", PASS if diff == 0 else FAIL,
            f"相同 {same}、只改連結 {rewrite}、其他不同 {diff}",
            same=same, rewrite=rewrite, diff=diff, diff_paths=diff_paths)
    pic_hash = src_by_path[ctx.meta["paths"]["pic"]]["sha256"]
    copied = any(i["kind"] == "file" and i["sha256"] == pic_hash and i["path"].startswith("attachments/")
                 for i in vault)
    rec.add("IT-03b", "本機圖片複製到 attachments/，內容雜湊相同", PASS if copied else FAIL,
            "找到相同雜湊的附件" if copied else "附件沒有複製或雜湊不同")
    targets = acc["mapped_targets"]
    nfc_ok = all(nfc(t) == t for t in targets)
    case_keys = [case_key(i["path"]) for i in vault if i["kind"] == "file"]
    unique_ok = len(case_keys) == len(set(case_keys))
    long_src = ctx.meta["paths"].get("long")
    long_dst = renamed.get(long_src, long_src) if long_src else None
    long_status, long_detail = PASS, "檔名未截斷"
    if long_src and p5_truncated(long_src, long_dst):
        long_status = FAIL
        long_detail = f"主檔名由 {len(Path(long_src).stem)} 字元截為 {len(Path(long_dst).stem)} 字元（重現：匯入含 120 字元 ASCII 主檔名的筆記）"
    elif long_src and long_dst == long_src and long_src not in renamed:
        long_detail = "檔名未截斷"
    rec.add("IT-04a", "檔名：NFC 正規化、不分大小寫不重複、無覆蓋", PASS if nfc_ok and unique_ok and not acc["duplicate_targets"] else FAIL,
            f"NFC {'通過' if nfc_ok else '不符'}、大小寫唯一 {'通過' if unique_ok else '不符'}；"
            f"大小寫重名本機無法建立（{sum(1 for f in ctx.meta['failed'] if '大小寫' in f['reason'])} 項略過）")
    rec.add("IT-04b", "長檔名（120 位元組）不截斷", long_status, long_detail, renamed_to=long_dst or "")
    rec.add("IT-04c", "NFD 檔名匯入後為 NFC 且與 NFC 檔名分開", PASS if (
        ctx.meta["paths"].get("nfc") and ctx.meta["paths"].get("nfd")
        and len({renamed.get(ctx.meta["paths"]["nfc"], ctx.meta["paths"]["nfc"]),
                 renamed.get(ctx.meta["paths"]["nfd"], ctx.meta["paths"]["nfd"])}) == 2) else FAIL,
            "兩個檔名各自有去向")
    rec.add("IT-02c", "略過清單：超過上限、非 UTF-8、非 Markdown、符號連結都列出",
            PASS if all(
                any(s["path"] == p for s in report["skipped"]) for p in (
                    ctx.meta["paths"]["over_limit"],
                    ctx.meta["paths"]["latin1"],
                    ctx.meta["paths"]["txt"],
                    ctx.meta["paths"]["unref_image"],
                )
            ) else FAIL,
            "超過上限、非 UTF-8、.txt、未引用附件皆在略過清單",
            skipped=len(report["skipped"]))


def phase_rerun_and_git(ctx: Context) -> None:
    rec = ctx.rec
    before = {i["path"]: i["sha256"] for i in ctx.vault_before_rerun if i["kind"] == "file"}
    rerun_vault = ctx.run / "vault-rerun"
    shutil.copytree(ctx.vault, rerun_vault)
    rerun_data = ctx.run / "data-rerun"
    rerun_cfg = write_config(ctx, ctx.run / "rerun.toml", rerun_data, rerun_vault, remote=False)
    result = ctx.run_cmd([ctx.server_bin, "-c", rerun_cfg, "import", ctx.src])
    after = {i["path"]: i["sha256"] for i in manifest(rerun_vault) if i["kind"] == "file"}
    changed = [p for p in before if after.get(p) != before[p]]
    partial = [p for p in after if p.endswith((".tmp", ".part")) or p.startswith("~")]
    rec.add("IT-05a", "在已有同名檔案的筆記庫重跑匯入：既有檔案不變、沒有覆蓋",
            PASS if result.returncode == 0 and not changed else FAIL,
            f"結束碼 {result.returncode}；既有檔案被改動 {len(changed)} 個；新增 {len(after) - len(before)} 個",
            changed=len(changed))
    rec.add("IT-05b", "重跑匯入不留半寫檔", PASS if not partial else FAIL,
            f"暫存或半寫檔 {len(partial)} 個")
    rec.add("IT-05c", "匯入中途強制結束後重跑", SKIP, "未執行：需在匯入中途計時中斷，列入後續")

    gitdir = ctx.data / "git"  # config.rs：git_dir() = data_dir/git
    if not (gitdir / "HEAD").is_file():
        rec.add("IT-07", "匯入後的歷程：有來源標示的 commit、工作區乾淨", FAIL, "找不到服務端的 Git 目錄")
        return
    log = ctx.run_cmd(["git", f"--git-dir={gitdir}", f"--work-tree={ctx.vault}", "log", "--format=%B"], record=False)
    status = ctx.run_cmd(["git", f"--git-dir={gitdir}", f"--work-tree={ctx.vault}", "status", "--porcelain"], record=False)
    has_import = "Mokura-Source: import" in log.stdout.decode("utf-8", errors="replace")
    clean = status.stdout.strip() == b""
    rec.add("IT-07", "匯入後的歷程：有來源標示的 commit、工作區乾淨",
            PASS if has_import and clean else FAIL,
            f"import 標示 {'有' if has_import else '無'}；工作區{'乾淨' if clean else '有變更'}")

    clone = ctx.run / "git-clone"
    cloned = ctx.run_cmd(["git", "-c", "core.autocrlf=false", "clone", "-q", gitdir, clone], record=False)
    if cloned.returncode != 0:
        rec.add("IT-08", "停掉服務後用 git clone 開啟，不依賴 Mokura", FAIL, f"git clone 結束碼 {cloned.returncode}")
        return
    clone_files = {i["path"]: i["sha256"] for i in manifest(clone) if i["kind"] == "file" and is_note(i["path"])}
    vault_notes = {i["path"]: i["sha256"] for i in ctx.vault_before_rerun if i["kind"] == "file" and is_note(i["path"])}
    mismatch = [p for p in vault_notes if clone_files.get(p) != vault_notes[p]]
    rec.add("IT-08", "停掉服務後用 git clone 開啟，不依賴 Mokura", PASS if not mismatch else FAIL,
            f"clone 的筆記 {len(clone_files)} 篇，與匯入後筆記庫比對不同 {len(mismatch)} 篇")


def phase_tokens(ctx: Context) -> None:
    specs = {
        "user_rw": ("it-user-rw", "user", "write"),
        "dev_rw": ("it-device-rw", "device", "write"),
        "user_ro": ("it-user-ro", "user", "read"),
        "agent_rw": ("it-agent-rw", "agent", "write"),
        "agent_ro": ("it-agent-ro", "agent", "read"),
        "temp": ("it-temp", "user", "write"),
    }
    for key, (label, kind, scope) in specs.items():
        result = ctx.run_cmd([ctx.server_bin, "-c", ctx.config, "token", "create", label,
                              "--kind", kind, "--scope", scope, "--days", "30"])
        lines = result.stdout.decode("utf-8", errors="replace").strip().splitlines()
        if result.returncode != 0 or not lines:
            raise RuntimeError(f"發行 token 失敗（{key}），結束碼 {result.returncode}")
        ctx.tokens[key] = lines[-1].strip()
        ctx.secrets_in_memory.append(ctx.tokens[key])  # 只留在記憶體，用於日誌掃描，不寫入報告
        # stderr 的第一行形如「已發行 標籤（id），到期 日期。」，取出 id 供撤銷測試使用
        match = re.search(r"已發行 .+?（(.+?)），到期", result.stderr.decode("utf-8", errors="replace"))
        if match:
            ctx.token_ids[key] = match.group(1)
    ctx.rec.add("IT-29a", "以 CLI 發行測試用 token（僅記憶體保存）", PASS, f"發行 {len(ctx.tokens)} 組")


def start_service(ctx: Context) -> bool:
    ctx.service = Service(ctx.server_bin, ctx.config, ctx.child_env(), ctx.run, ctx.run / "server.log")
    ctx.service.start()
    return ctx.service.wait_ready(ctx.api, timeout=90)


def list_api_notes(ctx: Context, token: str) -> dict:
    resp = ctx.api.call("GET", "/api/v1/notes", token=token)
    if resp.status != 200:
        raise RuntimeError(f"列出筆記失敗（{resp.status}）")
    return {note["path"]: note["hash"] for note in resp.json()["notes"]}


def file_hashes(root: Path) -> dict:
    return {i["path"]: i["sha256"] for i in manifest(root) if i["kind"] == "file"}


def phase_server(ctx: Context) -> None:
    rec = ctx.rec
    ok = start_service(ctx)
    rec.add("IT-20", "服務啟動（SQLite，獨立埠）與 /healthz", PASS if ok else FAIL,
            f"埠 {ctx.port}" if ok else "服務沒有在時限內就緒，見 server.log")
    if not ok:
        return
    api = ctx.api
    user = ctx.tokens["user_rw"]
    user_ro = ctx.tokens["user_ro"]
    agent_rw = ctx.tokens["agent_rw"]
    agent_ro = ctx.tokens["agent_ro"]
    # 擁有者（裝置 token）看得到私密筆記；索引與讀取的比對用這個身分，避免私密筆記被誤判為遺失
    owner = ctx.tokens["dev_rw"]
    paths = ctx.meta["paths"]
    vault_files = file_hashes(ctx.vault)
    plain = paths["plain"]

    rec.guard("IT-51", "狀態：capabilities、status 與索引筆數", lambda: check_status(ctx, user))
    rec.guard("IT-42", "筆記庫 ↔ 索引：路徑一一對應、雜湊相同", lambda: check_index(ctx, owner, vault_files))
    rec.guard("IT-43", "索引 ↔ GET /notes/{path}：內容重算雜湊與檔案相同",
              lambda: check_read_each(ctx, owner, vault_files))
    rec.guard("IT-22", "CLI 與 API 結果一致（status、ls、get、search、check-links）",
              lambda: check_cli(ctx, user, plain, vault_files))
    rec.guard("IT-06", "連結：check-links 列出壞連結，程式碼區塊內的 [[ ]] 不算連結",
              lambda: check_links(ctx, user))
    rec.guard("IT-21", "REST：建立、讀取、衝突、更新、移動、還原、刪除", lambda: check_rest_writes(ctx, user, vault_files))
    rec.guard("IT-26", "Web 不改內容直接儲存（雜湊不變、BOM 與 CRLF 保留）；改一行後只差該行",
              lambda: check_preserve(ctx, user, vault_files))
    rec.guard("IT-53", "搜尋：命中、私密筆記只對擁有者可見、limit 上限",
              lambda: check_search(ctx, owner, user, agent_ro))
    rec.guard("IT-47", "歷史版本：/history 與 /versions 取回舊內容重算雜湊", lambda: check_history(ctx, owner, plain))
    rec.guard("IT-55", "附件：下載雜湊、大小與類型限制、路徑不得越出筆記庫",
              lambda: check_attachments(ctx, owner, user, vault_files))
    rec.guard("IT-56", "提案：agent 只能寫入 _agent_inbox/，base_hash 不符時拒絕",
              lambda: check_proposals(ctx, agent_rw, owner, plain))
    rec.guard("IT-57", "token 與分享：密鑰只顯示一次、撤銷立即生效、分享權限",
              lambda: check_tokens_shares(ctx, owner, user, plain))
    rec.guard("IT-58", "渲染過濾惡意 HTML", lambda: check_render(ctx, user))
    rec.guard("IT-60", "權限矩陣：未登入、唯讀、agent、私密筆記、agent 不得原地覆寫",
              lambda: check_permissions(ctx, owner, user_ro, user, agent_rw, agent_ro, plain))
    rec.guard("IT-23", "MCP：唯讀工具、limit 上限、沒有刪除工具、提案只落在收件匣",
              lambda: check_mcp(ctx, agent_ro, agent_rw, plain, vault_files))
    rec.guard("IT-29", "無 token、錯誤 token、撤銷後重試（拒絕）", lambda: check_auth(ctx, user, user_ro))
    rec.guard("IT-61", "API 巡檢：openapi 全部操作不 5xx，並做異常輸入", lambda: check_api_smoke(ctx, user, plain))
    rec.guard("IT-59", "HackMD 相容 API：/me 與 /notes 列表", lambda: check_hackmd(ctx, user))
    rec.guard("IT-25", "Web：首頁可載入（瀏覽器網路紀錄需實機）", lambda: check_web(ctx))
    rec.guard("IT-14", "查詢延遲（小語料，不代表 IT-14 的門檻）", lambda: check_latency(ctx, user))
    rec.guard("IT-13", "外部改檔、改名、刪除後索引跟上", lambda: check_external(ctx, user))
    rec.guard("IT-44", "每種寫入後三層雜湊即時更新、刪除後沒有殘列", lambda: check_write_layers(ctx, owner))
    rec.guard("IT-12a", "重建前的查詢結果（供 reindex 後比對）", lambda: snapshot_queries(ctx, user))
    rec.guard("IT-08b", "推送到本機 bare repo 後，clone 的筆記雜湊與筆記庫相同", lambda: check_remote(ctx, owner))


def check_status(ctx: Context, user: str) -> None:
    caps = ctx.api.call("GET", "/api/v1/capabilities", token=user)
    status = ctx.api.call("GET", "/api/v1/status", token=user)
    ok = caps.status == 200 and status.status == 200
    indexed = status.json().get("indexed_notes") if ok else None
    vault_count = sum(1 for p in file_hashes(ctx.vault) if is_note(p))
    ctx.rec.add("IT-51", "狀態：capabilities、status 與索引筆數", PASS if ok and indexed == vault_count else FAIL,
                f"capabilities {caps.status}、status {status.status}；索引 {indexed} 篇，筆記庫 {vault_count} 篇",
                indexed=indexed, vault=vault_count)


def check_index(ctx: Context, user: str, vault_files: dict) -> None:
    listed = list_api_notes(ctx, user)
    notes = {p: h for p, h in vault_files.items() if is_note(p)}
    only_index = sorted(set(listed) - set(notes))
    only_files = sorted(set(notes) - set(listed))
    hash_diff = [p for p in notes if p in listed and listed[p] != notes[p]]
    ok = not only_index and not only_files and not hash_diff
    ctx.rec.add("IT-42", "筆記庫 ↔ 索引：路徑一一對應、雜湊相同", PASS if ok else FAIL,
                f"索引 {len(listed)} 篇、檔案 {len(notes)} 篇；只在索引 {len(only_index)}、只在檔案 {len(only_files)}、雜湊不同 {len(hash_diff)}",
                index=len(listed), files=len(notes))


def check_read_each(ctx: Context, user: str, vault_files: dict) -> None:
    notes = [p for p in vault_files if is_note(p)]
    bad = []
    for path in notes:
        resp = ctx.api.call("GET", Api.note(path), token=user)
        if resp.status != 200:
            bad.append((path, f"status {resp.status}"))
            continue
        body = resp.json()
        if body["hash"] != vault_files[path]:
            bad.append((path, "回報的雜湊與檔案不同"))
        elif sha256_bytes(body["content"].encode("utf-8")) != vault_files[path]:
            bad.append((path, "回傳內容重算雜湊不同"))
    ctx.rec.add("IT-43", "GET /notes/{path}：回報雜湊與回傳內容重算都等於檔案", PASS if not bad else FAIL,
                f"讀取 {len(notes)} 篇，不符 {len(bad)} 篇" + ("" if not bad else "：" + "；".join(p for p, _ in bad)),
                read=len(notes), bad=len(bad))


def check_cli(ctx: Context, user: str, plain: str, vault_files: dict) -> None:
    status_res, status_json = ctx.cli("status", token=user)
    ls_res, ls_json = ctx.cli("ls", token=user)
    get_res, get_json = ctx.cli("get", plain, token=user)
    search_res, search_json = ctx.cli("search", ctx.meta["sentinels"]["public"], token=user)
    api_status = ctx.api.call("GET", "/api/v1/status", token=user).json()
    api_list = ctx.api.call("GET", "/api/v1/notes", token=user).json()["notes"]
    problems = []
    if status_res.returncode != 0 or not status_json:
        problems.append("status 失敗")
    elif status_json.get("indexed_notes") != api_status.get("indexed_notes"):
        problems.append("status 筆數與 API 不同")
    if ls_res.returncode != 0 or ls_json is None:
        problems.append("ls 失敗")
    elif len(ls_json.get("notes", [])) != len(api_list):
        problems.append("ls 筆數與 API 不同")
    if get_res.returncode != 0 or not get_json or get_json.get("hash") != vault_files.get(plain):
        problems.append("get 雜湊與檔案不同")
    hits = [h.get("path") for h in (search_json or {}).get("results", [])]
    if plain not in hits:
        problems.append("search 沒有命中一般筆記")
    ctx.rec.add("IT-22", "CLI 與 API 結果一致（status、ls、get、search）", PASS if not problems else FAIL,
                "；".join(problems) if problems else "status、ls、get、search 與 API 一致",
                exits={"status": status_res.returncode, "ls": ls_res.returncode,
                       "get": get_res.returncode, "search": search_res.returncode})


def check_links(ctx: Context, user: str) -> None:
    res = ctx.run_cmd([ctx.cli_bin, "--url", f"http://127.0.0.1:{ctx.port}", "check-links"],
                      env=ctx.child_env({"MOKURA_URL": f"http://127.0.0.1:{ctx.port}", "MOKURA_TOKEN": user}))
    out = res.stdout.decode("utf-8", errors="replace")
    broken_seen = "不存在的筆記" in out
    code_block_seen = "不是連結" in out
    ctx.rec.add("IT-06", "連結：壞連結列得出來，程式碼區塊內的 [[ ]] 不算連結",
                PASS if res.returncode in (0, 1) and broken_seen and not code_block_seen else FAIL,
                f"結束碼 {res.returncode}；壞連結{'有' if broken_seen else '未'}列出；程式碼區塊{'被當成連結' if code_block_seen else '未被當成連結'}",
                exit=res.returncode)


def check_rest_writes(ctx: Context, user: str, vault_files: dict) -> None:
    api = ctx.api
    plain = ctx.meta["paths"]["plain"]
    missing = api.call("GET", Api.note("不存在/合成.md"), token=user)
    dup = api.call("POST", "/api/v1/notes", token=user, body={"path": plain, "content": "x"})
    bad_base = api.call("PUT", Api.note(plain), token=user,
                        body={"content": "覆寫", "base_hash": "0" * 64})
    unchanged = file_hashes(ctx.vault).get(plain) == vault_files.get(plain)
    checks = {
        "讀不存在的筆記回 404": missing.status == 404,
        "建立同名筆記回 409": dup.status == 409,
        "錯誤 base_hash 回 409 且不覆寫": bad_base.status == 409 and unchanged,
    }
    ok = all(checks.values())
    ctx.rec.add("IT-21a", "REST：錯誤路徑、同名建立、錯誤 base_hash", PASS if ok else FAIL,
                "；".join(f"{k}：{'通過' if v else '不符'}" for k, v in checks.items()),
                statuses=[missing.status, dup.status, bad_base.status])

    new_path = "IT建立.md"
    body = f"# 建立\n\n{ctx.meta['sentinels']['create']}\n"
    created = api.call("POST", "/api/v1/notes", token=user, body={"path": new_path, "content": body})
    file_path = ctx.vault / new_path
    on_disk = file_path.read_bytes() if file_path.exists() else b""
    ok_create = created.status == 201 and on_disk == body.encode("utf-8")
    ctx.rec.add("IT-21b", "REST：建立筆記（201）且磁碟內容逐位元組相同", PASS if ok_create else FAIL,
                f"回應 {created.status}")

    current = sha256_bytes(on_disk)
    updated_body = body + "更新行\n"
    upd = api.call("PUT", Api.note(new_path), token=user, body={"content": updated_body, "base_hash": current})
    ok_update = upd.status == 200 and file_path.read_bytes() == updated_body.encode("utf-8")
    ctx.rec.add("IT-21c", "REST：正確 base_hash 更新成功", PASS if ok_update else FAIL, f"回應 {upd.status}")

    mv = api.call("POST", "/api/v1/move", token=user,
                  body={"from": new_path, "to": "IT移動.md", "base_hash": sha256_bytes(updated_body.encode("utf-8"))})
    moved = ctx.vault / "IT移動.md"
    hash_kept = moved.exists() and sha256_bytes(moved.read_bytes()) == sha256_bytes(updated_body.encode("utf-8"))
    ctx.rec.add("IT-44a", "移動不改變雜湊，舊路徑消失", PASS if mv.status == 200 and hash_kept and not file_path.exists() else FAIL,
                f"回應 {mv.status}；移動後雜湊{'相同' if hash_kept else '不同'}")

    hist = api.call("GET", "/api/v1/history/" + urllib.parse.quote("IT移動.md", safe="/"), token=user)
    revs = hist.json().get("versions", []) if hist.status == 200 else []
    ctx.rec.add("IT-21d", "REST：歷程可取得（移動後仍接得上）",
                PASS if hist.status == 200 and len(revs) >= 2 else FAIL,
                f"回應 {hist.status}，歷程 {len(revs)} 筆（預期至少 2 筆：建立、移動）")

    dele = api.call("DELETE", Api.note("IT移動.md") + f"?base_hash={sha256_bytes(updated_body.encode('utf-8'))}", token=user)
    gone = not moved.exists()
    listed_after = "IT移動.md" in list_api_notes(ctx, user)
    search_after = [h.get("path") for h in api.call(
        "GET", "/api/v1/search?q=" + urllib.parse.quote(ctx.meta["sentinels"]["create"]), token=user).json()["results"]]
    ctx.rec.add("IT-44b", "刪除後檔案、索引、搜尋都沒有殘列",
                PASS if dele.status == 200 and gone and not listed_after and "IT移動.md" not in search_after else FAIL,
                f"回應 {dele.status}；列表殘列{'有' if listed_after else '無'}；搜尋殘列{'有' if 'IT移動.md' in search_after else '無'}")


def check_preserve(ctx: Context, user: str, vault_files: dict) -> None:
    api = ctx.api
    results = {}
    for role in ("crlf", "bom"):
        rel = ctx.meta["paths"][role]
        read = api.call("GET", Api.note(rel), token=user).json()
        before = file_hashes(ctx.vault)[rel]
        api.call("PUT", Api.note(rel), token=user, body={"content": read["content"], "base_hash": read["hash"]})
        results[role] = file_hashes(ctx.vault)[rel] == before
    plain = ctx.meta["paths"]["plain"]
    read = api.call("GET", Api.note(plain), token=user).json()
    original = (ctx.vault / plain).read_bytes()
    edited = read["content"] + "新增的一行\n"
    api.call("PUT", Api.note(plain), token=user, body={"content": edited, "base_hash": read["hash"]})
    new_bytes = (ctx.vault / plain).read_bytes()
    only_added = new_bytes == original + "新增的一行\n".encode("utf-8") or (
        new_bytes.startswith(original) and new_bytes[len(original):] == "新增的一行\n".encode("utf-8"))
    ok = all(results.values()) and only_added
    ctx.rec.add("IT-26", "Web 不改內容直接儲存（雜湊不變）；改一行後只差該行",
                PASS if ok else FAIL,
                f"CRLF 不變 {results['crlf']}、BOM 不變 {results['bom']}、改一行後只差新增行 {only_added}")
    ctx.plain_original = original


def check_search(ctx: Context, owner: str, user: str, agent_ro: str) -> None:
    sentinel = ctx.meta["sentinels"]["public"]
    private = ctx.meta["sentinels"]["private"]
    plain = ctx.meta["paths"]["plain"]
    private_path = ctx.meta["paths"]["private"]

    def hits(token: str, query: str) -> list[str]:
        resp = ctx.api.call("GET", "/api/v1/search?q=" + urllib.parse.quote(query), token=token)
        return [h["path"] for h in resp.json()["results"]] if resp.status == 200 else []

    limited = ctx.api.call("GET", "/api/v1/search?q=" + urllib.parse.quote(sentinel) + "&limit=1", token=user)
    limit_ok = limited.status == 200 and len(limited.json()["results"]) <= 1
    checks = {
        "一般筆記命中（擁有者與使用者）": plain in hits(owner, sentinel) and plain in hits(user, sentinel),
        "擁有者（裝置 token）搜得到私密筆記": private_path in hits(owner, private),
        "使用者 token 搜不到私密筆記（私密只對擁有者可見）": private_path not in hits(user, private),
        "agent 搜不到私密筆記": not hits(agent_ro, private),
        "limit=1 生效": limit_ok,
    }
    ctx.rec.add("IT-53", "搜尋：命中、私密筆記只對擁有者可見、limit 生效",
                PASS if all(checks.values()) else FAIL,
                "；".join(f"{k}{'' if v else '（不符）'}" for k, v in checks.items()))


def check_history(ctx: Context, owner: str, plain: str) -> None:
    hist = ctx.api.call("GET", "/api/v1/history/" + urllib.parse.quote(plain, safe="/"), token=owner)
    revs = hist.json().get("versions", []) if hist.status == 200 else []
    if len(revs) < 2:
        ctx.rec.add("IT-47", "歷史版本：/versions 取回最舊版本，重算雜湊等於來源檔", FAIL,
                    f"歷程 {len(revs)} 筆（預期至少兩筆：匯入與改一行）")
        return
    oldest = revs[-1]["commit"]
    version = ctx.api.call("GET", "/api/v1/versions/" + urllib.parse.quote(plain, safe="/") + "?rev=" + oldest,
                           token=owner)
    old_hash = sha256_bytes(version.json()["content"].encode("utf-8")) if version.status == 200 else None
    # 最舊的版本是匯入時的內容，應與來源檔的位元組相同
    ok = old_hash == sha256_bytes((ctx.src / plain).read_bytes())
    ctx.rec.add("IT-47", "歷史版本：/versions 取回最舊版本，重算雜湊等於來源檔", PASS if ok else FAIL,
                f"歷程 {len(revs)} 筆；最舊版本回應 {version.status}；雜湊{'相同' if ok else '不同'}")


def safe_call(ctx: Context, *args, **kwargs) -> Resp:
    """上傳過大時服務端可能先斷線；斷線記為狀態 0，不讓整組檢查中止。"""
    try:
        return ctx.api.call(*args, **kwargs)
    except OSError:
        return Resp(0, {}, b"")


def check_attachments(ctx: Context, owner: str, user: str, vault_files: dict) -> None:
    attach = sorted(p for p in vault_files if p.startswith("attachments/"))
    if not attach:
        ctx.rec.add("IT-55", "附件：下載雜湊、類型與大小限制、路徑不得越出筆記庫", FAIL, "筆記庫沒有附件")
        return
    target = attach[0]
    down = safe_call(ctx, "GET", "/api/v1/files/" + urllib.parse.quote(target, safe="/"), token=owner)
    same = down.status == 200 and sha256_bytes(down.body) == vault_files[target]
    ctype = down.headers.get("content-type", "")
    owner_only = safe_call(ctx, "GET", "/api/v1/files/" + urllib.parse.quote(target, safe="/"), token=user).status == 403
    traversal = safe_call(ctx, "GET", "/api/v1/files/..%2F..%2Fapp_state.db", token=owner)
    up = safe_call(ctx, "POST", "/api/v1/attachments?extension=png", token=user,
                   raw=it_synth.make_png(4, 4), content_type="image/png")
    bad_type = safe_call(ctx, "POST", "/api/v1/attachments?extension=exe", token=user,
                         raw=b"MZ", content_type="application/octet-stream")
    too_big = safe_call(ctx, "POST", "/api/v1/attachments?extension=png", token=user,
                        raw=b"\x89PNG" + b"0" * (10 * 1024 * 1024 + 1 - 4), content_type="image/png", timeout=120)
    checks = {
        "擁有者下載位元組與檔案相同": same,
        "下載類型不是 text/html": "text/html" not in ctype,
        "非擁有者下載被拒絕（403）": owner_only,
        "路徑越界被拒絕": traversal.status >= 400,
        "上傳 png 成功": up.status in (200, 201),
        "不支援的類型被拒絕": bad_type.status >= 400,
        "超過大小限制被拒絕（413）": too_big.status == 413,
    }
    ctx.rec.add("IT-55", "附件：下載雜湊、類型與大小限制、路徑不得越出筆記庫",
                PASS if all(checks.values()) else FAIL,
                "；".join(f"{k}{'' if v else '（不符）'}" for k, v in checks.items())
                + f"（狀態 下載 {down.status}、越界 {traversal.status}、上傳 {up.status}、"
                  f"類型 {bad_type.status}、大小 {too_big.status}）")


def check_proposals(ctx: Context, agent_rw: str, owner: str, plain: str) -> None:
    api = ctx.api
    res = api.call("POST", "/api/v1/proposals", token=agent_rw, body={
        "kind": "note", "title": "合成提案", "content": "# 提案\n\n合成內容。\n", "reason": "合成測試",
    })
    in_inbox = False
    front = ""
    rel = ""
    if res.status in (200, 201):
        rel = res.json().get("path", "")
        in_inbox = rel.startswith("_agent_inbox/")
        front_path = ctx.vault / rel
        front = front_path.read_text(encoding="utf-8") if front_path.exists() else ""
    has_front = re.search(r'^source:\s*"?agent"?\s*$', front, re.M) is not None
    conflict = api.call("POST", "/api/v1/proposals", token=agent_rw, body={
        "kind": "edit", "path": plain, "base_hash": "0" * 64, "content": "覆寫", "reason": "合成",
    })
    ok = res.status in (200, 201) and in_inbox and has_front and conflict.status == 409
    ctx.rec.add("IT-56", "提案：只落在 _agent_inbox/、帶 source: agent、base_hash 不符即拒絕",
                PASS if ok else FAIL,
                f"建立 {res.status}（收件匣 {'是' if in_inbox else '否'}、front matter {'有' if has_front else '無'}）；"
                f"base_hash 不符 {conflict.status}")
    if in_inbox:
        acc = api.call("POST", "/api/v1/proposals/accept", token=owner,
                       body={"path": rel, "to": "IT提案採用.md"})
        ctx.rec.add("IT-56b", "提案接受（擁有者）", PASS if acc.status in (200, 201) else FAIL,
                    f"回應 {acc.status}")


def check_tokens_shares(ctx: Context, owner: str, user: str, plain: str) -> None:
    api = ctx.api
    # 管理 token 與建立分享只給擁有者（Web 會話或裝置 token）；API token 一律 403
    rest_list = api.call("GET", "/api/v1/tokens", token=user).status
    rest_issue = api.call("POST", "/api/v1/tokens", token=user,
                          body={"label": "it-rest", "kind": "user", "scope": "read"}).status
    # 密鑰只在發行時顯示一次：用 CLI（服務端主機）發行、列出、撤銷
    issued = ctx.run_cmd([ctx.server_bin, "-c", ctx.config, "token", "create", "it-issued",
                          "--kind", "user", "--scope", "read", "--days", "1"])
    lines = issued.stdout.decode("utf-8", errors="replace").strip().splitlines()
    secret = lines[-1].strip() if issued.returncode == 0 and lines else ""
    if secret:
        ctx.secrets_in_memory.append(secret)
    match = re.search(r"已發行 .+?（(.+?)），到期", issued.stderr.decode("utf-8", errors="replace"))
    issued_id = match.group(1) if match else ""
    works = bool(secret) and api.call("GET", "/api/v1/notes", token=secret).status == 200
    listing = ctx.run_cmd([ctx.server_bin, "-c", ctx.config, "token", "list"])
    listing_text = listing.stdout.decode("utf-8", errors="replace")
    listed = bool(issued_id) and issued_id in listing_text and (not secret or secret not in listing_text)
    ctx.run_cmd([ctx.server_bin, "-c", ctx.config, "token", "revoke", issued_id]) if issued_id else None
    after_revoke = api.call("GET", "/api/v1/notes", token=secret).status if secret else None
    # 分享
    shared = api.call("POST", "/api/v1/shares", token=owner, body={"path": plain, "days": 1})
    share_ok = shared.status == 201
    share_id = shared.json()["share"]["id"] if share_ok else None
    share_path = urllib.parse.urlparse(shared.json()["url"]).path if share_ok else ""
    before_revoke = api.call("GET", share_path).status if share_ok else None
    if share_id:
        api.call("DELETE", "/api/v1/shares/" + share_id, token=owner)
    after_share = api.call("GET", share_path).status if share_ok else None
    user_share = api.call("POST", "/api/v1/shares", token=user,
                          body={"path": plain, "days": 1}).status
    checks = {
        "REST 發行 token 被拒絕（403，只給 Web 會話）": rest_issue == 403,
        "REST 列出 token 被拒絕（403）": rest_list == 403,
        "CLI 發行的密鑰可用（200）": works,
        "token list 有該 token 但不含密鑰": listed,
        "CLI 撤銷後立即拒絕（401）": after_revoke == 401,
        "擁有者可建立分享（201）": share_ok,
        "分享撤銷前可開啟（200）": before_revoke == 200,
        "分享撤銷後不可開啟": after_share is not None and after_share != 200,
        "非擁有者不可建立分享（403）": user_share == 403,
    }
    ctx.rec.add("IT-57", "token 與分享：密鑰只顯示一次、撤銷立即生效、分享權限",
                PASS if all(checks.values()) else FAIL,
                "；".join(f"{k}{'' if v else '（不符）'}" for k, v in checks.items()))


def check_render(ctx: Context, user: str) -> None:
    html_in = (ctx.src / ctx.meta["paths"]["malicious"]).read_text(encoding="utf-8")
    res = ctx.api.call("POST", "/api/v1/render", token=user, body={"path": "惡意HTML.md", "content": html_in})
    html = res.json().get("html", "") if res.status == 200 else ""
    lowered = html.lower()
    bad = [tok for tok in ("<script", "onerror", "javascript:", "<iframe") if tok in lowered]
    ctx.rec.add("IT-58", "渲染過濾惡意 HTML（script、事件屬性、javascript:、iframe）",
                PASS if res.status == 200 and not bad else FAIL,
                f"回應 {res.status}；殘留 {bad or '無'}")


def check_permissions(ctx: Context, owner: str, user_ro: str, user: str, agent_rw: str,
                      agent_ro: str, plain: str) -> None:
    api = ctx.api
    private = ctx.meta["paths"]["private"]
    victim = "IT代理覆寫.md"
    original = "# 原文\n".encode("utf-8")
    api.call("POST", "/api/v1/notes", token=user, body={"path": victim, "content": original.decode("utf-8")})
    victim_hash = sha256_bytes(original)
    core = [
        ("未登入讀筆記回 401", api.call("GET", "/api/v1/notes"), 401),
        ("唯讀使用者寫入回 403", api.call("POST", "/api/v1/notes", token=user_ro,
                                       body={"path": "x.md", "content": "x"}), 403),
        ("agent 讀私密筆記回 404", api.call("GET", Api.note(private), token=agent_ro), 404),
        ("agent 唯讀寫入回 403", api.call("POST", "/api/v1/notes", token=agent_ro,
                                       body={"path": "y.md", "content": "y"}), 403),
    ]
    # DL-093／DL-097：agent 可寫 token 可原地修改與新增，修改須帶現行 base_hash，新增檔帶來源標記
    stale = api.call("PUT", Api.note(victim), token=agent_rw,
                     body={"content": "# 舊版覆寫\n", "base_hash": sha256_bytes(b"stale")})
    core.append(("agent 帶舊 base_hash 覆寫回 409", stale, 409))
    core.append(("agent 帶正確 base_hash 覆寫回 200", api.call(
        "PUT", Api.note(victim), token=agent_rw,
        body={"content": "# 被覆寫\n", "base_hash": victim_hash}), 200))
    stray = "agent直接新增.md"
    core.append(("agent 新增筆記回 201", api.call(
        "POST", "/api/v1/notes", token=agent_rw, body={"path": stray, "content": "# 新增\n"}), 201))
    failing = [name for name, resp, want in core if resp.status != want]
    created = (ctx.vault / stray).read_text(encoding="utf-8") if (ctx.vault / stray).exists() else ""
    if not re.search(r'^source: "?agent"?\s*$', created, re.M):
        failing.append("agent 新增的檔案帶 source: agent")
    detail = "；".join(f"{name}：{'通過' if resp.status == want else f'實際 {resp.status}'}"
                      for name, resp, want in core)
    name = "權限矩陣：未登入、唯讀、agent、私密筆記、agent 寫入規則"
    if failing:
        ctx.rec.add("IT-60", name, FAIL, detail + "；不符：" + "、".join(failing))
    else:
        ctx.rec.add("IT-60", name, PASS, detail)


def mcp_call(ctx: Context, token: str, method: str, params: dict | None = None, notify: bool = False,
             req_id: int = 1) -> Resp:
    body = {"jsonrpc": "2.0", "method": method}
    if params is not None:
        body["params"] = params
    if not notify:
        body["id"] = req_id
    return ctx.api.call("POST", "/mcp", token=token, body=body,
                        accept="application/json, text/event-stream")


def parse_mcp(resp: Resp) -> dict:
    text = resp.text
    if text.startswith("data:") or "\ndata:" in text:
        for line in text.splitlines():
            if line.startswith("data:"):
                return json.loads(line[5:].strip())
    return json.loads(text) if text.strip() else {}


def check_mcp(ctx: Context, agent_ro: str, agent_rw: str, plain: str, vault_files: dict) -> None:
    init = parse_mcp(mcp_call(ctx, agent_ro, "initialize", {
        "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "it-hackmd", "version": "0"},
    }))
    mcp_call(ctx, agent_ro, "notifications/initialized", notify=True)
    listed = parse_mcp(mcp_call(ctx, agent_ro, "tools/list", {}, req_id=2))
    names = [tool["name"] for tool in listed.get("result", {}).get("tools", [])]
    no_delete = not any("delete" in name for name in names)
    search = parse_mcp(mcp_call(ctx, agent_ro, "tools/call", {
        "name": "search_notes", "arguments": {"query": ctx.meta["sentinels"]["public"], "limit": 50},
    }, req_id=3))
    limit_ok = True
    if "result" in search and not search["result"].get("isError"):
        text = search["result"]["content"][0]["text"]
        try:
            hits = json.loads(text)
            count = len(hits) if isinstance(hits, list) else len(hits.get("results", []))
        except ValueError:
            count = text.count('"path"')
        limit_ok = count <= 20
    read = parse_mcp(mcp_call(ctx, agent_ro, "tools/call", {
        "name": "read_note", "arguments": {"path": plain},
    }, req_id=4))
    read_hash_ok = False
    if "result" in read and not read["result"].get("isError"):
        text = read["result"]["content"][0]["text"]
        read_hash_ok = file_hashes(ctx.vault)[plain] in text
    delete_try = parse_mcp(mcp_call(ctx, agent_ro, "tools/call", {
        "name": "delete_note", "arguments": {"path": plain},
    }, req_id=5))
    delete_refused = "error" in delete_try or delete_try.get("result", {}).get("isError", False)
    propose = parse_mcp(mcp_call(ctx, agent_rw, "tools/call", {
        "name": "propose_note", "arguments": {"title": "MCP 提案", "content": "# MCP\n", "reason": "合成"},
    }, req_id=6))
    propose_ok = "result" in propose and not propose["result"].get("isError")
    inbox = [p for p in file_hashes(ctx.vault) if p.startswith("_agent_inbox/")]
    checks = {
        "initialize 成功": "result" in init,
        "沒有刪除工具": no_delete,
        "search_notes limit 上限 20": limit_ok,
        "read_note 內容雜湊與檔案相同": read_hash_ok,
        "delete_note 被拒絕": delete_refused,
        "propose_note 寫入收件匣": propose_ok and bool(inbox),
    }
    ctx.rec.add("IT-23", "MCP：唯讀工具、limit 上限、沒有刪除工具、提案只落在收件匣",
                PASS if all(checks.values()) else FAIL,
                "；".join(f"{k}{'' if v else '（不符）'}" for k, v in checks.items()), tools=len(names))


def check_auth(ctx: Context, user: str, user_ro: str) -> None:
    api = ctx.api
    none = api.call("GET", "/api/v1/notes")
    bogus = api.call("GET", "/api/v1/notes", token="bogus-token-synthetic")
    temp = ctx.tokens["temp"]
    temp_id = ctx.token_ids.get("temp")
    before = api.call("GET", "/api/v1/notes", token=temp)
    revoke = ctx.run_cmd([ctx.server_bin, "-c", ctx.config, "token", "revoke", temp_id]) if temp_id else None
    after = api.call("GET", "/api/v1/notes", token=temp)
    checks = {
        "無 token 回 401": none.status == 401,
        "錯誤 token 回 401": bogus.status == 401,
        "撤銷前可用": before.status == 200,
        "撤銷後回 401": after.status == 401,
    }
    ctx.rec.add("IT-29", "無 token、錯誤 token、撤銷後重試（拒絕）", PASS if all(checks.values()) else FAIL,
                "；".join(f"{k}{'' if v else '（不符）'}" for k, v in checks.items())
                + f"（撤銷結束碼 {revoke.returncode if revoke else '找不到 token id'}）")


def check_api_smoke(ctx: Context, user: str, plain: str) -> None:
    spec = json.loads(OPENAPI.read_text(encoding="utf-8"))
    nonexistent = "不存在/合成.md"
    # 只有 GET 可以指向既有筆記；會寫入或刪除的操作一律用不存在的路徑，避免巡檢改到語料
    substitutions = {"which": "nonexistent", "id": "nonexistent", "date": "2000-01-01", "time": "00-00"}
    total = 0
    failures = []
    for path, methods in spec["paths"].items():
        for method in methods:
            if method not in ("get", "post", "put", "patch", "delete"):
                continue
            url_path = path
            for name in re.findall(r"\{(\w+)\}", path):
                if name == "path":
                    value = plain if method == "get" else nonexistent
                else:
                    value = substitutions.get(name, "nonexistent")
                url_path = url_path.replace("{" + name + "}", urllib.parse.quote(value, safe="/"))
            body = {} if method in ("post", "put", "patch") else None
            resp = ctx.api.call(method.upper(), "/api/v1" + url_path, token=user, body=body, timeout=60)
            total += 1
            if resp.status >= 500:
                failures.append(f"{method.upper()} {path} → {resp.status}")
    fuzz = [
        ("GET", "/api/v1/search?limit=-1&q=" + urllib.parse.quote(ctx.meta["sentinels"]["public"])),
        ("GET", "/api/v1/search?limit=99999999999999999999999&q=x"),
        ("GET", "/api/v1/search?q=" + "x" * 5000),
        ("GET", "/api/v1/search?q=%00"),
        ("GET", "/api/v1/notes/%00"),
        ("GET", "/api/v1/notes/..%2F..%2Fx"),
        ("GET", "/api/v1/notes/" + "x" * 600),
        ("GET", "/api/v1/journal?date=bad"),
    ]
    for method, url in fuzz:
        resp = ctx.api.call(method, url, token=user)
        total += 1
        if resp.status >= 500:
            failures.append(f"{method} {url[:60]} → {resp.status}")
    raw_bad = ctx.api.call("POST", "/api/v1/notes", token=user, raw=b"{", content_type="application/json")
    total += 1
    if raw_bad.status >= 500:
        failures.append(f"POST /notes（壞 JSON）→ {raw_bad.status}")
    ctx.rec.add("IT-61", "API 巡檢：openapi 全部操作與異常輸入都不回 5xx",
                PASS if not failures else FAIL,
                f"請求 {total} 次，5xx {len(failures)} 次" + ("" if not failures else "：" + "；".join(failures)),
                requests=total, server_errors=len(failures))


def check_hackmd(ctx: Context, user: str) -> None:
    me = ctx.api.call("GET", "/hackmd/v1/me", token=user)
    notes = ctx.api.call("GET", "/hackmd/v1/notes", token=user)
    ok = me.status == 200 and notes.status == 200 and isinstance(notes.json(), list)
    ctx.rec.add("IT-59", "HackMD 相容 API：/me 與 /notes 列表", PASS if ok else FAIL,
                f"me {me.status}、notes {notes.status}；CSRF 與網頁會話需實機瀏覽器，略過")


def check_web(ctx: Context) -> None:
    resp = ctx.api.call("GET", "/")
    ctx.rec.add("IT-25", "Web：首頁可載入（開啟大篇與網路紀錄需實機瀏覽器）",
                PASS if resp.status == 200 else FAIL, f"首頁回應 {resp.status}")


def check_latency(ctx: Context, user: str) -> None:
    queries = [ctx.meta["sentinels"]["public"], ctx.meta["sentinels"]["private"], "合成", "段落", "連結"] * 10
    times = []
    for q in queries:
        started = time.perf_counter()
        ctx.api.call("GET", "/api/v1/search?q=" + urllib.parse.quote(q), token=user)
        times.append((time.perf_counter() - started) * 1000)
    times.sort()
    p95 = times[int(len(times) * 0.95) - 1]
    ctx.rec.add("IT-14", "查詢延遲 p95（小語料；門檻 300 ms 只能在實際語料與 1 萬篇合成資料上判定）",
                PASS if p95 < 300 else FAIL, f"p95 {p95:.1f} ms（{len(times)} 次）", p95_ms=round(p95, 1))


def snapshot_queries(ctx: Context, user: str) -> None:
    ctx.query_snapshot = {}
    for label, q in (("public", ctx.meta["sentinels"]["public"]), ("external", ctx.meta["sentinels"]["external"]),
                     ("cjk", "一般筆記")):
        hits = ctx.api.call("GET", "/api/v1/search?q=" + urllib.parse.quote(q), token=user).json()["results"]
        ctx.query_snapshot[label] = sorted(h["path"] for h in hits)
    ctx.rec.add("IT-12a", "重建前查詢結果已記錄", PASS, "3 組查詢", **{k: len(v) for k, v in ctx.query_snapshot.items()})


def check_external(ctx: Context, user: str) -> None:
    rel = ctx.meta["paths"]["plain"]
    target = ctx.vault / rel
    external = ctx.meta["sentinels"]["external"]
    with open(target, "a", encoding="utf-8", newline="") as file:
        file.write(f"\n外部新增：{external}\n")

    def found() -> bool:
        hits = ctx.api.call("GET", "/api/v1/search?q=" + urllib.parse.quote(external), token=user).json()["results"]
        return any(h["path"] == rel for h in hits)

    updated = wait_for(found, timeout=40, interval=1)
    ctx.rec.add("IT-13a", "外部改檔後索引跟上", PASS if updated else FAIL,
                "搜尋到外部新增的文字" if updated else "40 秒內搜不到外部新增的文字")

    nested = ctx.meta["paths"]["nested"]
    old_path = ctx.vault / nested
    new_rel = nested.replace("巢狀.md", "巢狀改名.md")
    (ctx.vault / new_rel).write_bytes(old_path.read_bytes())
    old_path.unlink()

    def renamed() -> bool:
        listed = list_api_notes(ctx, user)
        return new_rel in listed and nested not in listed

    renamed_ok = wait_for(renamed, timeout=40, interval=1)
    empty = ctx.meta["paths"]["empty"]
    (ctx.vault / empty).unlink()

    def deleted() -> bool:
        return empty not in list_api_notes(ctx, user)

    deleted_ok = wait_for(deleted, timeout=40, interval=1)
    ctx.rec.add("IT-13b", "外部改名與刪除後索引跟上、沒有殘列", PASS if renamed_ok and deleted_ok else FAIL,
                f"改名{'跟上' if renamed_ok else '未跟上'}；刪除{'跟上' if deleted_ok else '未跟上'}")
    ctx.meta["paths"]["nested_renamed"] = new_rel


def check_remote(ctx: Context, owner: str) -> None:
    def drained() -> bool:
        status = ctx.api.call("GET", "/api/v1/status", token=owner).json()
        return status.get("unpushed_commits") == 0

    settled = wait_for(drained, timeout=60, interval=1)
    status = ctx.api.call("GET", "/api/v1/status", token=owner).json()
    push_error = (status.get("push") or {}).get("last_error")
    clone = ctx.run / "remote-clone"
    cloned = ctx.run_cmd(["git", "-c", "core.autocrlf=false", "clone", "-q", ctx.remote, clone], record=False)
    remote_notes = {i["path"]: i["sha256"] for i in manifest(clone) if i["kind"] == "file" and is_note(i["path"])} \
        if cloned.returncode == 0 else {}
    vault_notes = {p: h for p, h in file_hashes(ctx.vault).items() if is_note(p)}
    diff = [p for p in vault_notes if remote_notes.get(p) != vault_notes[p]]
    ok = settled and cloned.returncode == 0 and not diff and not push_error
    ctx.rec.add("IT-08b", "推送到本機 bare repo 後，clone 的筆記雜湊與筆記庫相同", PASS if ok else FAIL,
                f"未推送 commit 清空：{'是' if settled else '否'}；clone 筆記 {len(remote_notes)} 篇，"
                f"與筆記庫不同 {len(diff)} 篇；最後推送錯誤：{'有' if push_error else '無'}")


def check_write_layers(ctx: Context, owner: str) -> None:
    listed = list_api_notes(ctx, owner)
    files = file_hashes(ctx.vault)
    notes = {p: h for p, h in files.items() if is_note(p)}
    diff = [p for p in notes if listed.get(p) != notes[p]]
    extra = sorted(set(listed) - set(notes))
    missing = sorted(set(notes) - set(listed))
    ctx.rec.add("IT-44", "寫入與外部改檔後：索引雜湊與檔案一致，沒有殘列",
                PASS if not diff and not extra and not missing else FAIL,
                f"不同 {len(diff)}、多出 {len(extra)}、缺少 {len(missing)}")


def stop_and_collect(ctx: Context) -> None:
    if ctx.service is not None:
        ctx.service.stop()


def phase_restart(ctx: Context) -> None:
    rec = ctx.rec
    rec.add("IT-27", "兩個分頁、CLI、MCP 同時改同一批筆記（100 輪）", SKIP, "未執行：需並行壓測，列入後續")
    rec.add("IT-28", "寫入中途 kill -9 後重啟", SKIP, "未執行：需在寫入中途強制結束，列入後續")
    stop_and_collect(ctx)

    backup_dir = ctx.run / "backup"
    backup_dir.mkdir(exist_ok=True)
    bk = ctx.run_cmd([ctx.server_bin, "-c", ctx.config, "backup", backup_dir])
    backup_file = Path(bk.stdout.decode("utf-8", errors="replace").strip().splitlines()[-1]) if bk.returncode == 0 and bk.stdout.strip() else None
    rec.add("IT-32a", "backup 產生備份檔", PASS if bk.returncode == 0 and backup_file and backup_file.exists() else FAIL,
            f"結束碼 {bk.returncode}")

    target_rel = ctx.meta["paths"]["nested_renamed"] if "nested_renamed" in ctx.meta["paths"] else ctx.meta["paths"]["nested"]
    target = ctx.vault / target_rel
    before_mtime = os.stat(target).st_mtime
    original_bytes = target.read_bytes()
    stale_bytes = original_bytes + "\n換內容保留修改時間\n".encode("utf-8")
    target.write_bytes(stale_bytes)
    os.utime(target, (before_mtime, before_mtime))

    ok = start_service(ctx)
    rec.add("IT-46a", "換內容但保留修改時間後，重新啟動服務", PASS if ok else FAIL, "服務已重新啟動" if ok else "啟動失敗")
    if ok:
        # 比的是索引（列表的 hash），不是 GET 單篇（單篇會直接讀檔案，遮住索引的問題）
        indexed = list_api_notes(ctx, ctx.tokens["dev_rw"]).get(target_rel)
        fresh = indexed == sha256_bytes(stale_bytes)
        if fresh:
            rec.add("IT-46b", "保留修改時間的外部改檔：啟動後索引反映新內容", PASS,
                    "索引已反映新內容（P6 未重現）")
        else:
            rec.add("IT-46b", "保留修改時間的外部改檔：啟動後索引仍是舊值", KNOWN,
                    "P6：啟動比對只看修改時間，索引留著舊雜湊（重現：先啟動服務，外部改檔後用 touch 還原修改時間，再重啟）")
        stop_and_collect(ctx)

    rebuild = ctx.run_cmd([ctx.server_bin, "-c", ctx.config, "reindex"])
    rebuild_text = rebuild.stdout.decode("utf-8", errors="replace").strip()
    rec.add("IT-45a", "reindex 結束碼", PASS if rebuild.returncode == 0 else FAIL,
            f"結束碼 {rebuild.returncode}；{rebuild_text[:80]}", seconds=rebuild_text)
    if rebuild.returncode == 0:
        ctx.report["reindex_output"] = rebuild_text
        ctx.report["reindex_exit"] = rebuild.returncode

    ok = start_service(ctx)
    if not ok:
        rec.add("IT-45b", "reindex 後重啟服務", FAIL, "服務沒有在時限內就緒")
        return
    user = ctx.tokens["user_rw"]
    listed = list_api_notes(ctx, ctx.tokens["dev_rw"])
    notes = {p: h for p, h in file_hashes(ctx.vault).items() if is_note(p)}
    diff = [p for p in notes if listed.get(p) != notes[p]]
    rec.add("IT-45", "reindex、重啟後索引與檔案雜湊相同", PASS if not diff and len(listed) == len(notes) else FAIL,
            f"索引 {len(listed)} 篇、檔案 {len(notes)} 篇、不同 {len(diff)} 篇")
    if ctx.query_snapshot:
        now = {}
        for label, q in (("public", ctx.meta["sentinels"]["public"]), ("external", ctx.meta["sentinels"]["external"]),
                         ("cjk", "一般筆記")):
            hits = ctx.api.call("GET", "/api/v1/search?q=" + urllib.parse.quote(q), token=user).json()["results"]
            now[label] = sorted(h["path"] for h in hits)
        same = now == ctx.query_snapshot
        rec.add("IT-12", "reindex 後重跑同一批查詢，結果與重建前相同", PASS if same else FAIL,
                "三組查詢的命中集合相同" if same else "查詢結果與重建前不同")
    stop_and_collect(ctx)


def phase_restore_and_logs(ctx: Context) -> None:
    rec = ctx.rec
    backup_dir = ctx.run / "backup"
    files = sorted(backup_dir.glob("*"))
    backup_file = files[0] if files else None
    cfg_fresh = write_config(ctx, ctx.run / "fresh.toml", ctx.run / "data-fresh", ctx.run / "vault-fresh", remote=False)
    if backup_file:
        r = ctx.run_cmd([ctx.server_bin, "-c", cfg_fresh, "restore", backup_file])
        tokens_list = ctx.run_cmd([ctx.server_bin, "-c", cfg_fresh, "token", "list"])
        labels_before = ctx.run_cmd([ctx.server_bin, "-c", ctx.config, "token", "list"], record=False)
        before_ids = {line.split("\t")[0] for line in labels_before.stdout.decode("utf-8", "replace").splitlines()[1:] if line.strip()}
        after_ids = {line.split("\t")[0] for line in tokens_list.stdout.decode("utf-8", "replace").splitlines()[1:] if line.strip()}
        rec.add("IT-32b", "backup → 新的空資料庫 restore：token 清單相同", PASS if r.returncode == 0 and before_ids and before_ids == after_ids else FAIL,
                f"還原結束碼 {r.returncode}；token {len(after_ids)} 組，原本 {len(before_ids)} 組")
    else:
        rec.add("IT-32b", "backup → 新的空資料庫 restore：token 清單相同", FAIL, "沒有備份檔")

    vault2 = ctx.run / "vault-restored"
    vault2.mkdir(parents=True, exist_ok=True)
    cfg_rv = write_config(ctx, ctx.run / "restore-vault.toml", ctx.data, vault2, remote=False)
    rv = ctx.run_cmd([ctx.server_bin, "-c", cfg_rv, "restore-vault"])
    restored = file_hashes(vault2)
    original = {p: h for p, h in file_hashes(ctx.vault).items() if is_note(p)}
    got = {p: h for p, h in restored.items() if is_note(p)}
    mismatch = [p for p in original if got.get(p) != original[p]]
    rec.add("IT-31", "從 Git 歷程還原整個筆記庫，雜湊與還原前相同（IT-32 的筆記部分）",
            PASS if rv.returncode == 0 and not mismatch and len(got) == len(original) else FAIL,
            f"restore-vault 結束碼 {rv.returncode}；還原 {len(got)} 篇，與還原前不同 {len(mismatch)} 篇")

    cfg_show = ctx.run_cmd([ctx.server_bin, "-c", ctx.config, "config", "show"], record=True)
    shown = cfg_show.stdout.decode("utf-8", errors="replace")
    backend_row = next((line for line in shown.splitlines() if line.startswith("backend\t")), "")
    ok = cfg_show.returncode == 0 and "\tsqlite\t" in backend_row and "MOKURA_DB_PASSWORD=" not in shown
    rec.add("IT-35", "config show：生效值與來源，不印密碼（SQLite 部分）", PASS if ok else FAIL,
            f"結束碼 {cfg_show.returncode}；backend 列：{backend_row.strip() or '缺少'}")

    # 服務的日誌：標準錯誤（server.log）與 data/logs/ 下的日檔（若有）
    log_files = [ctx.run / "server.log"]
    if (ctx.data / "logs").exists():
        log_files += sorted((ctx.data / "logs").glob("*.log"))
    logs = [log.read_text(encoding="utf-8", errors="replace") for log in log_files if log.exists()]
    blob = "\n".join(logs)
    leaked = []
    for secret in ctx.secrets_in_memory:
        if secret and secret in blob:
            leaked.append("token")
            break
    for key in ("public", "private", "external", "create"):
        if ctx.meta["sentinels"][key] in blob:
            leaked.append(f"內容哨兵({key})")
    full_path_hit = str(ctx.vault) in blob
    rec.add("IT-29b", "日誌沒有 token、筆記內容（完整路徑另列）",
            PASS if not leaked else FAIL,
            f"日誌 {len(logs)} 檔；洩漏 {leaked or '無'}；含筆記庫完整路徑：{'是' if full_path_hit else '否'}",
            log_files=len(logs), full_path_in_log=full_path_hit)

    ctx.rec.add("IT-33", "SQLite ↔ PostgreSQL 灌入灌回", SKIP, "未執行：PostgreSQL 由協調者在建置機驗證")
    ctx.rec.add("IT-34", "同一組 API 與查詢分別跑兩個後端", SKIP, "未執行：PostgreSQL 由協調者在建置機驗證")
    ctx.rec.add("IT-11", "30 個真實查詢（eval_search）", SKIP, "未執行：查詢清單需使用者提供，只用合成資料")
    ctx.rec.add("IT-24", "agent 任務評測（T4）", SKIP, "未執行：只用合成資料，不做模型評測")
    ctx.rec.add("IT-15", "API 合約與 openapi.json 逐操作比對（IT-61 已做 smoke）", SKIP, "未執行：列入後續")


def finish(ctx: Context) -> int:
    rec = ctx.rec
    totals = rec.totals()
    ctx.report.update({
        "run_id": ctx.run.name,
        "started": ctx.started,
        "finished": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "platform": sys.platform,
        "backend": "sqlite",
        "server_version": subprocess.run([str(ctx.server_bin), "--version"], capture_output=True, text=True).stdout.strip(),
        "checks": rec.checks,
        "totals": totals,
        "known_defects": KNOWN_DEFECTS,
        "reindex_output": ctx.report.get("reindex_output", ""),
    })
    REPORT_DIR.mkdir(parents=True, exist_ok=True)
    stem = f"it-hackmd-{ctx.run.name}"
    json_path = REPORT_DIR / f"{stem}.json"
    json_path.write_text(json.dumps(ctx.report, ensure_ascii=False, indent=2), encoding="utf-8")
    manifests_path = REPORT_DIR / f"{stem}-manifests.json"
    manifests_path.write_text(json.dumps({
        "source": ctx.source,
        "vault_after_import": getattr(ctx, "vault_before_rerun", []),
    }, ensure_ascii=False, indent=1), encoding="utf-8")
    md = [f"# IT-10 HackMD 整合測試報告（SQLite，合成資料）", "",
          f"- 執行編號：`{ctx.run.name}`",
          f"- 開始／結束：{ctx.started} ／ {ctx.report['finished']}",
          f"- 結果：通過 {totals[PASS]}、失敗 {totals[FAIL]}、已知缺陷 {totals[KNOWN]}、略過 {totals[SKIP]}",
          f"- 原始報告：`{json_path.name}`；清單（路徑與雜湊）：`{manifests_path.name}`", "",
          "| 編號 | 測試 | 狀態 | 說明 |", "| --- | --- | --- | --- |"]
    for check in rec.checks:
        md.append(f"| {check['id']} | {check['title']} | {check['status']} | {check['detail'].replace('|', '\\|')} |")
    md += ["", "## 已知缺陷（保留失敗的檢查，不算通過）", ""]
    for defect_id, text in KNOWN_DEFECTS.items():
        md.append(f"- **{defect_id}**：{text}")
    md += ["", "## 指令（結束碼）", ""]
    for command in ctx.report.get("commands", []):
        md.append(f"- exit {command['exit']}：`{' '.join(command['argv'][:6])}{' …' if len(command['argv']) > 6 else ''}`")
    summary = REPORT_DIR / f"{stem}.md"
    summary.write_text("\n".join(md) + "\n", encoding="utf-8")
    print(f"報告：{summary}")
    print(f"結果：通過 {totals[PASS]}、失敗 {totals[FAIL]}、已知缺陷 {totals[KNOWN]}、略過 {totals[SKIP]}")
    return 1 if totals[FAIL] else 0


def parse_args(argv):
    parser = argparse.ArgumentParser(description="HackMD 整合測試（合成資料、SQLite）")
    parser.add_argument("--keep", action="store_true", help="保留測試目錄（預設測後清除）")
    parser.add_argument("--server", default=None, help="mokura-server 執行檔（預設 target/debug）")
    parser.add_argument("--cli", default=None, help="mokura 執行檔（預設 target/debug）")
    return parser.parse_args(argv)


def main(argv=None) -> int:
    for stream in (sys.stdout, sys.stderr):
        # Windows 主控台預設是 cp1252，報告文字含中文，必須固定用 UTF-8
        if hasattr(stream, "reconfigure"):
            stream.reconfigure(encoding="utf-8", errors="replace")
    args = parse_args(argv)
    backend = os.environ.get("MOKURA_TEST_BACKEND", "sqlite")
    if backend != "sqlite":
        print("MOKURA_TEST_BACKEND 只接受 sqlite；PostgreSQL 由協調者在建置機驗證。", file=sys.stderr)
        return 2
    server_bin = Path(args.server) if args.server else REPO / "target" / "debug" / f"mokura-server{EXE}"
    cli_bin = Path(args.cli) if args.cli else REPO / "target" / "debug" / f"mokura{EXE}"
    for binary in (server_bin, cli_bin):
        if not binary.is_file():
            print(f"找不到 {binary}；請先執行 cargo build -p mokura-server -p mokura-cli", file=sys.stderr)
            return 2
    run = TEST_ROOT / f"run-{time.strftime('%Y%m%d-%H%M%S')}-{secrets.token_hex(3)}"
    run.mkdir(parents=True)
    ctx = Context(args, run, server_bin, cli_bin)
    exit_code = 0
    try:
        ctx.rec.guard("IT-00", "產生合成資料", lambda: phase_generate(ctx))
        if ctx.source:
            ctx.rec.guard("IT-02", "匯入與來源比對", lambda: phase_import(ctx))
            ctx.rec.guard("IT-05", "重跑匯入、git 歷程與 clone", lambda: phase_rerun_and_git(ctx))
            ctx.rec.guard("IT-29a", "發行測試 token", lambda: phase_tokens(ctx))
            ctx.rec.guard("IT-20", "服務階段", lambda: phase_server(ctx))
            ctx.rec.guard("IT-45", "重建與重啟階段", lambda: phase_restart(ctx))
            ctx.rec.guard("IT-31", "還原與日誌檢查", lambda: phase_restore_and_logs(ctx))
        exit_code = finish(ctx)
    finally:
        if ctx.service is not None:
            ctx.service.stop()
        if args.keep:
            print(f"保留測試目錄：{run}")
        else:
            clean_rmtree(run)
            print("已清除測試目錄")
    return exit_code


if __name__ == "__main__":
    sys.exit(main())
