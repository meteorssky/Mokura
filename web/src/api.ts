// REST API 客戶端。型別由 OpenAPI 合約產生（`npm run types`）。

import type { components } from "./api.gen";

export type Note = components["schemas"]["Note"];
export type Summary = components["schemas"]["Summary"];
export type Hit = components["schemas"]["Hit"];
export type Written = components["schemas"]["Written"];
export type Revision = components["schemas"]["Revision"];
export type Proposal = components["schemas"]["Proposal"];
export type Token = components["schemas"]["Token"];
export type Capabilities = components["schemas"]["Capabilities"];
export type Projects = components["schemas"]["Projects"];
export type MemoItem = components["schemas"]["JournalEntry"];
export type MemoPage = components["schemas"]["JournalPage"];
export type MemoWriteResult = components["schemas"]["JournalWriteResult"];
export type MemoDeleteResult = components["schemas"]["JournalDeleteResult"];
export type PinKind = components["schemas"]["PinKind"];
export type PinItem = components["schemas"]["PinItem"];
export type PinWriteResult = components["schemas"]["PinWriteResult"];
export type PinDeleteResult = components["schemas"]["PinDeleteResult"];
type ErrorBody = components["schemas"]["Error"]["error"];

export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly body: ErrorBody,
  ) {
    super(body.message);
  }
}

/** 連不到伺服器（草稿仍在本機） */
export class Offline extends Error {
  constructor() {
    super("連不到伺服器");
  }
}

export const encodePath = (path: string) => path.split("/").map(encodeURIComponent).join("/");

export class Api {
  private csrf = "";
  /** 會話失效時呼叫 */
  onSignedOut: () => void = () => {};
  onConnection: (online: boolean) => void = () => {};

  private async send(
    method: string,
    url: string,
    body?: BodyInit,
    json = true,
    extraHeaders?: Record<string, string>,
  ): Promise<Response> {
    const headers: Record<string, string> = { ...extraHeaders };
    if (method !== "GET") headers["x-mokura-csrf"] = this.csrf;
    if (body !== undefined && json) headers["content-type"] = "application/json";
    let response: Response;
    try {
      response = await fetch(url, {
        method,
        headers,
        credentials: "same-origin",
        ...(body === undefined ? {} : { body }),
      });
    } catch {
      this.onConnection(false);
      throw new Offline();
    }
    this.onConnection(true);
    if (response.ok) return response;
    let error: ErrorBody;
    try {
      error = ((await response.json()) as { error: ErrorBody }).error;
    } catch {
      error = { code: "internal", message: `伺服器回應 ${response.status}`, hint: "" };
    }
    if (response.status === 401) this.onSignedOut();
    throw new ApiError(response.status, error);
  }

  private async call<T>(
    method: string,
    path: string,
    body?: unknown,
    extraHeaders?: Record<string, string>,
  ): Promise<T> {
    const response = await this.send(
      method,
      "/api/v1" + path,
      body === undefined ? undefined : JSON.stringify(body),
      true,
      extraHeaders,
    );
    return (await response.json()) as T;
  }

  /** 目前是否已登入；順便取回 CSRF token */
  async resume(): Promise<boolean> {
    try {
      const response = await this.send("GET", "/web/session");
      this.csrf = ((await response.json()) as { csrf: string }).csrf;
      return true;
    } catch (error) {
      if (error instanceof ApiError && error.status === 401) return false;
      throw error;
    }
  }

  async login(password: string): Promise<void> {
    const response = await this.send("POST", "/web/login", JSON.stringify({ password }));
    this.csrf = ((await response.json()) as { csrf: string }).csrf;
  }

  async logout(): Promise<void> {
    await this.send("POST", "/web/logout");
  }

  capabilities = () => this.call<Capabilities>("GET", "/capabilities");
  status = () => this.call<components["schemas"]["Status"]>("GET", "/status");
  list = async () => (await this.call<{ notes: Summary[] }>("GET", "/notes")).notes;
  folders = async () => (await this.call<{ folders: string[] }>("GET", "/folders")).folders;
  createFolder = (path: string) => this.call<Written>("POST", "/folders", { path });
  pins = async () => (await this.call<{ pins: PinItem[] }>("GET", "/pins")).pins;
  pin = (path: string, kind: PinKind) =>
    this.call<PinWriteResult>("POST", "/pins", { path, kind });
  unpin = (path: string, kind: PinKind) =>
    this.call<PinDeleteResult>(
      "DELETE",
      `/pins?path=${encodeURIComponent(path)}&kind=${encodeURIComponent(kind)}`,
    );
  read = (path: string) => this.call<Note>("GET", `/notes/${encodePath(path)}`);
  create = (path: string, content: string) =>
    this.call<Written>("POST", "/notes", { path, content });
  update = (path: string, content: string, base_hash: string, on_conflict?: "copy") =>
    this.call<Written>("PUT", `/notes/${encodePath(path)}`, {
      content,
      base_hash,
      ...(on_conflict ? { on_conflict } : {}),
    });
  move = (from: string, to: string, update_links = false, dry_run = false) =>
    this.call<Written>("POST", "/move", { from, to, update_links, dry_run });
  shares = async () =>
    (await this.call<{ shares: components["schemas"]["Share"][] }>("GET", "/shares")).shares;
  share = (path: string, days?: number) =>
    this.call<{ url: string }>("POST", "/shares", { path, ...(days ? { days } : {}) });
  revokeShare = (id: string) => this.call("DELETE", `/shares/${encodeURIComponent(id)}`);
  remove = (path: string, base_hash: string) =>
    this.call<Written>("DELETE", `/notes/${encodePath(path)}?base_hash=${base_hash}`);
  render = (path: string, content: string) =>
    this.call<{ html: string; warning: string | null }>("POST", "/render", { path, content });
  search = async (q: string, collection?: string) =>
    (
      await this.call<{ results: Hit[] }>(
        "GET",
        `/search?limit=20&q=${encodeURIComponent(q)}` +
          (collection ? `&collection=${encodeURIComponent(collection)}` : ""),
      )
    ).results;
  projects = () => this.call<Projects>("GET", "/projects");
  history = async (path: string) =>
    (await this.call<{ versions: Revision[] }>("GET", `/history/${encodePath(path)}`)).versions;
  version = async (path: string, rev: string) =>
    (await this.call<{ content: string }>("GET", `/versions/${encodePath(path)}?rev=${rev}`))
      .content;
  deleted = async () => (await this.call<{ deleted: Revision[] }>("GET", "/deleted")).deleted;
  restore = (path: string, rev: string) => this.call<Written>("POST", "/restore", { path, rev });
  presence = (path: string, client: string, leaving = false) =>
    this.call<{ others: string[]; hash: string | null }>("POST", "/presence", {
      path,
      client,
      leaving,
    });
  proposals = async () =>
    (await this.call<{ proposals: Proposal[] }>("GET", "/proposals")).proposals;
  accept = (path: string, to?: string) =>
    this.call<Written>("POST", "/proposals/accept", { path, ...(to ? { to } : {}) });
  reject = (path: string) => this.call<Written>("POST", "/proposals/reject", { path });
  tokens = async () => (await this.call<{ tokens: Token[] }>("GET", "/tokens")).tokens;
  issueToken = (label: string, kind: string, scope: string) =>
    this.call<{ token: string }>("POST", "/tokens", { label, kind, scope });
  revokeToken = (id: string) => this.call("DELETE", `/tokens/${encodeURIComponent(id)}`);

  memos = (before?: string, beforeTime?: string, limit = 20) => {
    const params = new URLSearchParams({ limit: String(limit) });
    if (before) params.set("before", before);
    if (beforeTime) params.set("before_time", beforeTime);
    return this.call<MemoPage>("GET", `/journal?${params.toString()}`);
  };
  createMemo = (idempotencyKey: string, date: string, time: string, content: string) =>
    this.call<MemoWriteResult>(
      "POST",
      "/journal",
      { date, time, content },
      { "Idempotency-Key": idempotencyKey },
    );
  updateMemo = (date: string, time: string, content: string, baseHash: string) =>
    this.call<MemoWriteResult>(
      "PATCH",
      `/journal/${encodeURIComponent(date)}/${encodeURIComponent(time)}`,
      { content, base_hash: baseHash },
    );
  deleteMemo = (date: string, time: string, baseHash: string) =>
    this.call<MemoDeleteResult>(
      "DELETE",
      `/journal/${encodeURIComponent(date)}/${encodeURIComponent(time)}?base_hash=${encodeURIComponent(baseHash)}`,
    );

  async upload(extension: string, data: Blob): Promise<Written> {
    const url = `/api/v1/attachments?extension=${encodeURIComponent(extension)}`;
    return (await (await this.send("POST", url, data, false)).json()) as Written;
  }
}
