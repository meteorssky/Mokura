// WEB-07、W4、E5、N1：草稿與儲存邏輯。

import "fake-indexeddb/auto";
import { IDBFactory } from "fake-indexeddb";
import { beforeEach, describe, expect, it } from "vitest";
import { ApiError, type Note } from "./api";
import { decode, encode, relativeLink, tree } from "./codec";
import { Drafts } from "./drafts";
import { NoteSession, type Server } from "./session";

/** 用記憶體模擬服務端的 base_hash 規則 */
class FakeServer implements Server {
  files = new Map<string, string>();
  copies: string[] = [];
  offline = false;
  private hashes = new Map<string, string>();
  private next = 0;

  put(path: string, content: string) {
    this.files.set(path, content);
    this.hashes.set(path, `h${++this.next}`);
    return this.hashes.get(path)!;
  }

  hash(path: string) {
    return this.hashes.get(path)!;
  }

  read = async (path: string): Promise<Note> => ({
    path,
    content: this.files.get(path)!,
    hash: this.hash(path),
    title: path,
    tags: [],
    kb: [],
    modified: 0,
    private: false,
  });

  update = async (path: string, content: string, base: string, onConflict?: "copy") => {
    if (this.offline) throw new Error("offline");
    if (!this.files.has(path)) {
      throw new ApiError(404, { code: "not_found", message: "找不到", hint: "" });
    }
    if (base !== this.hash(path)) {
      if (onConflict) this.copies.push(content);
      throw new ApiError(409, {
        code: "conflict",
        message: onConflict ? "另存為副本" : "版本不符",
        hint: "",
        current_content: this.files.get(path)!,
        current_hash: this.hash(path),
      });
    }
    const hash = this.put(path, content);
    return { path, hash, changed: true, dry_run: false };
  };

  create = async (path: string, content: string) => {
    const hash = this.put(path, content);
    return { path, hash, changed: true, dry_run: false };
  };
}

let server: FakeServer;
let drafts: Drafts;

beforeEach(() => {
  server = new FakeServer();
  server.put("a.md", "\uFEFF一\r\n二\r\n");
  drafts = new Drafts(new IDBFactory());
});

const open = () => NoteSession.open(server, drafts, "a.md");

describe("codec", () => {
  it("E5：BOM 與換行格式原樣往返", () => {
    for (const content of ["a\nb\n", "a\r\nb\r\n", "\uFEFFx\r\n", "mixed\r\nlf\n", "none", ""]) {
      const decoded = decode(content);
      expect(encode(decoded.text, decoded)).toBe(content);
    }
    expect(decode("a\r\nb\r\n").text).toBe("a\nb\n");
    expect(encode("a\nb\r\nc", { bom: false, crlf: true })).toBe("a\r\nb\r\nc");
  });

  it("附件相對連結與檔案樹", () => {
    expect(relativeLink("甲/乙/n.md", "attachments/a b.png")).toBe(
      "![](../../attachments/a%20b.png)",
    );
    const root = tree(["a.md", "甲/b.md", "甲/乙/c.md"]);
    expect(root.notes).toEqual(["a.md"]);
    expect(root.folders.get("甲")!.folders.get("乙")!.notes).toEqual(["甲/乙/c.md"]);
  });
});

describe("session", () => {
  it("編輯只寫草稿，按儲存才送出", async () => {
    const session = await open();
    expect(session.text).toBe("一\n二\n");
    session.edit("一\n改\n");
    await session.persist();
    expect(server.files.get("a.md")).toBe("\uFEFF一\r\n二\r\n");
    expect((await drafts.all()).map((d) => d.text)).toEqual(["一\n改\n"]);
    expect(await session.save()).toEqual({ kind: "saved" });
    expect(server.files.get("a.md")).toBe("\uFEFF一\r\n改\r\n");
    expect(session.dirty).toBe(false);
    expect(await drafts.all()).toEqual([]);
    expect(await session.save()).toEqual({ kind: "unchanged" });
  });

  it("重新開啟時還原草稿；改回原文就沒有草稿", async () => {
    const first = await open();
    first.edit("草稿內容");
    await first.persist();
    const again = await open();
    expect([again.restored, again.text, again.dirty]).toEqual(["current", "草稿內容", true]);
    again.edit("一\n二\n");
    await again.persist();
    expect(await drafts.all()).toEqual([]);
  });

  it("版本不符：不覆蓋，草稿保留，可選三種處理", async () => {
    const session = await open();
    session.edit("我的");
    const theirs = server.put("a.md", "別人的");
    const result = await session.save();
    expect(result).toEqual({ kind: "conflict", content: "別人的", hash: theirs });
    expect(server.files.get("a.md")).toBe("別人的");
    expect((await drafts.all())[0]!.text).toBe("我的");
    expect(await session.overwrite(theirs)).toEqual({ kind: "saved" });
    expect(server.files.get("a.md")).toBe("\uFEFF我的");
    expect(await drafts.all()).toEqual([]);
  });

  it("另存衝突副本後清掉草稿", async () => {
    const session = await open();
    session.edit("我的");
    server.put("a.md", "別人的");
    expect(await session.saveCopy()).toBe("另存為副本");
    expect(server.copies).toEqual(["\uFEFF我的"]);
    expect(await drafts.all()).toEqual([]);
  });

  it("過時草稿不能直接覆蓋新版本", async () => {
    const first = await open();
    first.edit("舊起點上的草稿");
    await first.persist();
    server.put("a.md", "新版本");
    const session = await open();
    expect([session.restored, session.text]).toEqual(["stale", "舊起點上的草稿"]);
    expect((await session.save()).kind).toBe("conflict");
    expect(server.files.get("a.md")).toBe("新版本");
  });

  it("斷線時儲存失敗，草稿還在；恢復後再儲存", async () => {
    const session = await open();
    session.edit("離線寫的");
    server.offline = true;
    await expect(session.save()).rejects.toThrow("offline");
    expect((await drafts.all())[0]!.text).toBe("離線寫的");
    server.offline = false;
    expect(await session.save()).toEqual({ kind: "saved" });
  });

  it("筆記在別處消失時可重新建立", async () => {
    const session = await open();
    session.edit("內容");
    server.files.delete("a.md");
    expect(await session.save()).toEqual({ kind: "gone" });
    await session.recreate();
    expect(server.files.get("a.md")).toBe("\uFEFF內容");
    expect(session.dirty).toBe(false);
  });

  it("改名後草稿跟著走", async () => {
    await drafts.put({ path: "舊/a.md", base: "x", text: "t", saved: 1 });
    await drafts.put({ path: "舊的.md", base: "x", text: "u", saved: 2 });
    await drafts.relocate("舊", "新");
    expect((await drafts.all()).map((d) => d.path).sort()).toEqual(["新/a.md", "舊的.md"]);
  });
});
