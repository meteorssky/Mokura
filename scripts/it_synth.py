"""合成邊界資料產生器。

只產生合成內容，不讀任何真實筆記；所有文字都是測試用的假資料，哨兵詞只用來搜尋比對。
在本機無法建立的情況（Windows 不允許的字元、大小寫重名、符號連結沒有權限）會略過並記入
`meta["failed"]`，不會默默消失。

用法（作為模組）：
    import it_synth
    meta = it_synth.generate(Path("data/test/run-x/src"))
"""

import os
import struct
import unicodedata
import zlib
from pathlib import Path

MB = 1024 * 1024
NOTE_LIMIT = MB  # 與服務端預設 limits.note_bytes 相同，IT-04／IT-10 的上限邊界

SENTINEL_PUBLIC = "合成哨兵甲乙丙"
SENTINEL_PRIVATE = "合成私密哨兵丁戊己"
SENTINEL_EXTERNAL = "合成外部改檔哨兵庚辛"
SENTINEL_UNIQUE_CREATE = "合成建立哨兵壬癸子"

# 只差大小寫的檔名在 Windows 不能同時存在，所以這個檔名用來測「建立失敗時略過並回報」的情況
LONG_STEM = "long-" + "x" * 115  # 120 位元組，低於 146 位元組的目標，但超過 P5 的 80 字元截斷
NFC_NAME = "café.md"
NFD_NAME = "café.md"
CASE_NAMES = ("Case合成.md", "case合成.md")
ILLEGAL_NAMES = ("bad:name.md", "q?mark.md", "pipe|name.md")


def make_png(width: int = 8, height: int = 8) -> bytes:
    """產生一張合法的小 PNG（不依賴 Pillow），內容是固定的漸層。"""

    def chunk(tag: bytes, data: bytes) -> bytes:
        body = tag + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    rows = b"".join(
        b"\x00" + b"".join(bytes([(x * 30) % 256, (y * 30) % 256, 128]) for x in range(width))
        for y in range(height)
    )
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(rows))
        + chunk(b"IEND", b"")
    )


def sized_note(size: int) -> bytes:
    """回傳剛好 size 位元組的 UTF-8 筆記（前面是合成段落，尾端用 ASCII 補齊）。"""
    head = "---\ntitle: 大小邊界\ntags: [合成]\n---\n\n".encode("utf-8")
    line = "合成段落，用來把筆記填到指定的大小。\n".encode("utf-8")
    repeats = (size - len(head)) // len(line)  # 直接算出重複次數，避免逐行重新編碼（會是 O(n²)）
    data = head + line * repeats
    return data + b"x" * (size - len(data))


def _ci_collision(folder: Path, name: str) -> bool:
    """同資料夾內是否已有只差大小寫的同名檔（Windows 預設不分大小寫，會互相覆蓋）。"""
    lowered = name.lower()
    return any(existing.lower() == lowered and existing != name for existing in os.listdir(folder))


class Builder:
    def __init__(self, root: Path):
        self.root = root
        self.created: list[str] = []
        self.failed: list[dict] = []
        self.paths: dict[str, str] = {}

    def put(self, role: str | None, rel: str, data: bytes) -> bool:
        target = self.root / rel
        name = rel.rsplit("/", 1)[-1]
        # 先擋非法字元：Windows 上 `:` 會被當成備用資料串流（會寫出一個名為 bad 的假檔），不能交給作業系統判斷
        if any(ch in name for ch in '\\:*?"<>|'):
            self.failed.append({"path": rel, "reason": "檔名含 Windows 不允許的字元，本機無法建立，略過"})
            return False
        target.parent.mkdir(parents=True, exist_ok=True)
        if _ci_collision(target.parent, target.name):
            self.failed.append({"path": rel, "reason": "與同資料夾既有檔案只差大小寫，本機無法同時建立"})
            return False
        try:
            target.write_bytes(data)
        except OSError as error:
            self.failed.append({"path": rel, "reason": f"本機無法建立（{type(error).__name__}）"})
            return False
        self.created.append(rel)
        if role:
            self.paths[role] = rel
        return True


def generate(root: Path) -> dict:
    """在 root 產生合成來源資料夾（root 必須不存在或為空）。回傳 meta（只含路徑與統計）。"""
    root = Path(root)
    root.mkdir(parents=True, exist_ok=True)
    if any(root.iterdir()):
        raise SystemExit(f"合成資料目錄必須是空的：{root}")
    b = Builder(root)

    lf = "\n".join
    plain = lf([
        "---",
        "title: 一般筆記",
        "tags: [合成, 測試]",
        "kb: [合成知識庫]",
        "---",
        "",
        "# 一般筆記",
        "",
        f"內文含哨兵：{SENTINEL_PUBLIC}。",
        "",
        "說明見 [同層筆記](./圖片.md)，壞連結 [不存在](./不存在的筆記.md)。",
        "",
    ]).encode("utf-8")
    b.put("plain", "notes/基本/一般筆記.md", plain)

    crlf = "\r\n".join([
        "---", "title: CRLF 筆記", "---", "", "第一行", "第二行含哨兵 " + SENTINEL_PUBLIC, "",
    ]).encode("utf-8")
    b.put("crlf", "notes/crlf.md", crlf)

    b.put("bom", "notes/bom.md", b"\xef\xbb\xbf" + lf([
        "# BOM 筆記", "", "檔頭有 UTF-8 BOM。", "",
    ]).encode("utf-8"))

    b.put("image_note", "notes/圖片.md", lf([
        "# 圖片", "",
        "![合成圖](../assets/pic.png)", "",
        "內文含 [[合成連結]]，程式碼區塊不算連結：", "",
        "```", "[[不是連結]]", "```", "",
    ]).encode("utf-8"))

    b.put("nested", "notes/子資料夾/深層/巢狀.md", lf([
        "---", "title: 巢狀", "---", "", "子資料夾裡的筆記。", "",
    ]).encode("utf-8"))

    b.put("empty", "notes/空.md", b"")

    b.put("private", "notes/私密.md", lf([
        "---", "title: 私密", "private: true", "---", "", f"私密內容：{SENTINEL_PRIVATE}。", "",
    ]).encode("utf-8"))

    b.put("kb_note", "notes/知識庫筆記.md", lf([
        "---", "title: 知識庫筆記", "kb: [合成知識庫]", "---", "", "屬於合成知識庫。", "",
    ]).encode("utf-8"))

    b.put("malicious", "notes/惡意HTML.md", lf([
        "# 惡意 HTML",
        "",
        '<script>alert("合成")</script>',
        '<img src=x onerror="alert(1)">',
        '<a href="javascript:alert(1)">連結</a>',
        '<iframe src="https://example.invalid/"></iframe>',
        "<style>body{display:none}</style>",
        "",
        "![遠端圖](https://example.invalid/synthetic.png)",
        "",
    ]).encode("utf-8"))

    b.put("latin1", "notes/非UTF8.md", b"# caf\xe9 synthetic\n\xff\xfe\n")

    b.put("nfc", f"notes/{NFC_NAME}", lf(["# NFC 檔名", "", "NFC。", ""]).encode("utf-8"))
    b.put("nfd", f"notes/{NFD_NAME}", lf(["# NFD 檔名", "", "NFD。", ""]).encode("utf-8"))

    for index, name in enumerate(CASE_NAMES):
        b.put("case_a" if index == 0 else "case_b", f"notes/{name}",
              lf([f"# 大小寫重名 {index}", "", "合成。", ""]).encode("utf-8"))

    for name in ILLEGAL_NAMES:
        b.put(None, f"notes/{name}", "# 非法字元\n".encode("utf-8"))

    b.put("noext", "notes/README", "沒有副檔名、非空的檔案。\n".encode("utf-8"))
    b.put("noext_empty", "notes/EMPTY", b"")
    b.put("txt", "notes/說明.txt", "非 Markdown 的文字檔。\n".encode("utf-8"))
    b.put("hidden", "notes/.hidden.md", "# 點開頭，不當作筆記\n".encode("utf-8"))

    b.put("long", f"notes/{LONG_STEM}.md", lf(["# 長檔名", "", "長檔名合成筆記。", ""]).encode("utf-8"))

    b.put("near_limit", "notes/接近一MB.md", sized_note(NOTE_LIMIT - 64))
    b.put("over_limit", "notes/超過一MB.md", sized_note(NOTE_LIMIT + 1))

    b.put("pic", "assets/pic.png", make_png())
    b.put("unref_image", "assets/未引用.jpg", b"\xff\xd8\xff\xe0 synthetic jpeg \xff\xd9")

    b.put("kb_config", ".mokura/collections.toml", lf([
        "# 合成知識庫設定", "[[collection]]", 'name = "合成知識庫"', 'folders = ["notes"]', "",
    ]).encode("utf-8"))

    # 符號連結：建立失敗（Windows 沒有權限）時略過並回報
    link_rel = "notes/連結.md"
    try:
        os.symlink(root / "notes/基本/一般筆記.md", root / link_rel)
        b.created.append(link_rel)
        b.paths["symlink"] = link_rel
    except OSError as error:
        b.failed.append({"path": link_rel, "reason": f"符號連結建立失敗（{type(error).__name__}），略過"})

    return {
        "root": str(root),
        "paths": b.paths,
        "created": sorted(b.created),
        "failed": b.failed,
        "sentinels": {
            "public": SENTINEL_PUBLIC,
            "private": SENTINEL_PRIVATE,
            "external": SENTINEL_EXTERNAL,
            "create": SENTINEL_UNIQUE_CREATE,
        },
        "nfc_name": NFC_NAME,
        "nfd_name": NFD_NAME,
        "long_stem": LONG_STEM,
        "note_limit": NOTE_LIMIT,
    }


def nfc(text: str) -> str:
    return unicodedata.normalize("NFC", text)
