// 一篇開啟中筆記的編輯狀態（WEB-07、W4、N1），不碰 DOM，方便測試。
//
// 規則：編輯只寫本機草稿；按下儲存才送出 `base_hash`；不符就交給使用者決定，兩份都不丟。

import { type Api, ApiError } from "./api";
import { decode, encode, type Format } from "./codec";
import type { Drafts } from "./drafts";

export type Server = Pick<Api, "read" | "update" | "create">;

export type SaveResult =
  | { kind: "saved" }
  | { kind: "unchanged" }
  /** 伺服器上的版本比較新；`content` 是它目前的內容 */
  | { kind: "conflict"; content: string; hash: string }
  /** 筆記在別處被改名或刪除 */
  | { kind: "gone" };

export class NoteSession {
  private saving: Promise<SaveResult> | null = null;

  private constructor(
    private readonly server: Server,
    private readonly drafts: Drafts,
    readonly path: string,
    /** 編輯起點的 hash */
    public base: string,
    public format: Format,
    /** 起點的文字；與它不同就是未儲存 */
    private saved: string,
    public text: string,
    /** 開啟時還原了草稿 */
    readonly restored: "none" | "current" | "stale",
    readonly warning: string | null,
  ) {}

  static async open(server: Server, drafts: Drafts, path: string): Promise<NoteSession> {
    const note = await server.read(path);
    const { text, bom, crlf } = decode(note.content);
    let found = await drafts.forPath(path);
    for (const draft of found.filter((d) => d.text === text)) {
      await drafts.remove(path, draft.base);
    }
    found = found.filter((d) => d.text !== text);
    const draft = found.find((d) => d.base === note.hash) ?? found[0];
    const restored = !draft ? "none" : draft.base === note.hash ? "current" : "stale";
    return new NoteSession(
      server,
      drafts,
      path,
      // 過時草稿沿用它的起點，儲存時伺服器自然會回報衝突
      draft?.base ?? note.hash,
      { bom, crlf },
      text,
      draft?.text ?? text,
      restored,
      note.warning ?? null,
    );
  }

  get dirty(): boolean {
    return this.text !== this.saved;
  }

  edit(text: string) {
    this.text = text;
  }

  /** 把目前內容寫進草稿；沒有變更就清掉草稿 */
  async persist(): Promise<void> {
    const { path, base, text } = this;
    if (this.dirty) {
      await this.drafts.put({ path, base, text, saved: Date.now() });
    } else {
      await this.drafts.remove(path, base);
    }
  }

  async discard(): Promise<void> {
    await this.drafts.remove(this.path, this.base);
  }

  save(): Promise<SaveResult> {
    // 連按儲存只送一次
    this.saving ??= this.send(this.base).finally(() => {
      this.saving = null;
    });
    return this.saving;
  }

  /** 衝突後使用者選「以我的版本為準」：改用伺服器目前的 hash 再存一次 */
  overwrite(serverHash: string): Promise<SaveResult> {
    return this.send(serverHash);
  }

  private async send(baseHash: string): Promise<SaveResult> {
    if (!this.dirty && baseHash === this.base) return { kind: "unchanged" };
    const sent = this.text;
    const previous = this.base;
    await this.persist();
    try {
      const written = await this.server.update(this.path, encode(sent, this.format), baseHash);
      await this.drafts.remove(this.path, previous);
      this.base = written.hash;
      this.saved = sent;
      // 送出期間又打了字：留成新起點的草稿
      if (this.text !== sent) await this.persist();
      return { kind: "saved" };
    } catch (error) {
      if (error instanceof ApiError && error.status === 409) {
        return {
          kind: "conflict",
          content: error.body.current_content ?? "",
          hash: error.body.current_hash ?? "",
        };
      }
      if (error instanceof ApiError && error.status === 404) return { kind: "gone" };
      throw error;
    }
  }

  /** 另存衝突副本。回傳伺服器的說明（含副本路徑）。 */
  async saveCopy(): Promise<string> {
    try {
      await this.server.update(this.path, encode(this.text, this.format), this.base, "copy");
      await this.drafts.remove(this.path, this.base);
      return "沒有衝突，已直接儲存";
    } catch (error) {
      if (!(error instanceof ApiError) || error.status !== 409) throw error;
      await this.drafts.remove(this.path, this.base);
      return error.body.message;
    }
  }

  /** 筆記在別處消失時，以目前內容重新建立 */
  async recreate(): Promise<void> {
    const written = await this.server.create(this.path, encode(this.text, this.format));
    await this.drafts.remove(this.path, this.base);
    this.base = written.hash;
    this.saved = this.text;
  }
}
