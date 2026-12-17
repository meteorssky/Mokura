// 依群組與專案瀏覽（W14、F29、DL-062）。只做整理與篩選，不影響權限、開啟中的筆記、草稿與儲存。
// 專案歸屬由服務端計算（資料夾規則加 front matter `kb`），前端只依路徑篩選。

import type { Hit, Projects, Summary } from "./api";
import type { CommandItem } from "./palette";
import { button, dialog, h } from "./ui";

export type Scope =
  | { kind: "all" }
  | { kind: "group"; name: string }
  | { kind: "project"; name: string }
  | { kind: "none" };

const STORAGE_KEY = "mokura.scope";
const SEARCH_LIMIT = 20;

export function scopeKey(scope: Scope): string {
  switch (scope.kind) {
    case "all":
    case "none":
      return scope.kind;
    default:
      return `${scope.kind}:${scope.name}`;
  }
}

export function parseScopeKey(key: string | null): Scope {
  if (key === "none") return { kind: "none" };
  const match = key?.match(/^(group|project):(.+)$/s);
  if (match?.[1] === "group" && match[2]) return { kind: "group", name: match[2] };
  if (match?.[1] === "project" && match[2]) return { kind: "project", name: match[2] };
  return { kind: "all" };
}

/** 設定變了（專案或群組不見了）就回到「全部」 */
export function validScope(scope: Scope, data: Projects | null): Scope {
  if (!data) return scope;
  if (scope.kind === "project" && !data.projects.some((p) => p.name === scope.name)) {
    return { kind: "all" };
  }
  if (scope.kind === "group" && !data.groups.some((g) => g.name === scope.name)) {
    return { kind: "all" };
  }
  if (scope.kind === "none" && !data.projects.length) return { kind: "all" };
  return scope;
}

/** 目前範圍內的路徑；`null` 表示不篩選 */
export function scopePaths(scope: Scope, data: Projects | null): { only: Set<string> } | { except: Set<string> } | null {
  if (!data || scope.kind === "all") return null;
  const pathsOf = (names: string[]) =>
    new Set(data.projects.filter((p) => names.includes(p.name)).flatMap((p) => p.paths));
  if (scope.kind === "project") return { only: pathsOf([scope.name]) };
  if (scope.kind === "group") {
    const group = data.groups.find((g) => g.name === scope.name);
    return { only: pathsOf(group?.projects ?? []) };
  }
  return { except: new Set(data.projects.flatMap((p) => p.paths)) };
}

export function inScope(path: string, filter: ReturnType<typeof scopePaths>): boolean {
  if (!filter) return true;
  return "only" in filter ? filter.only.has(path) : !filter.except.has(path);
}

const foldPath = (path: string) => path.normalize("NFC").toLowerCase();

function isUnderFolder(path: string, folder: string): boolean {
  const f = foldPath(folder.replaceAll("\\", "/").replace(/^\/+|\/+$/g, ""));
  if (!f) return false;
  const p = foldPath(path);
  return p === f || p.startsWith(f + "/");
}

/** 依專案範圍篩選空目錄與資料夾：保留含可見筆記的資料夾，以及資料夾規則命中目前範圍的空目錄 */
export function filterScopeFolders(
  folders: readonly string[],
  shownNotes: readonly Summary[],
  scope: Scope,
  data: Projects | null,
): string[] {
  if (!data || scope.kind === "all") return [...folders];
  const hasShownNote = (dir: string) => {
    const prefix = dir + "/";
    return shownNotes.some((n) => n.path.startsWith(prefix));
  };
  if (scope.kind === "project") {
    const ruleFolders = data.projects.find((p) => p.name === scope.name)?.folders ?? [];
    return folders.filter((dir) => ruleFolders.some((f) => isUnderFolder(dir, f)) || hasShownNote(dir));
  }
  if (scope.kind === "group") {
    const names = new Set(data.groups.find((g) => g.name === scope.name)?.projects ?? []);
    const ruleFolders = data.projects.filter((p) => names.has(p.name)).flatMap((p) => p.folders);
    return folders.filter((dir) => ruleFolders.some((f) => isUnderFolder(dir, f)) || hasShownNote(dir));
  }
  const claimed = data.projects.flatMap((p) => p.folders);
  return folders.filter((dir) => !claimed.some((f) => isUnderFolder(dir, f)) || hasShownNote(dir));
}

export function scopeLabel(scope: Scope): string {
  switch (scope.kind) {
    case "all":
      return "全部筆記";
    case "none":
      return "未分類";
    case "group":
      return `群組：${scope.name}`;
    case "project":
      return scope.name;
  }
}

/** 依群組排列的專案：[群組名稱或 null（其他）, 專案名稱]；群組照服務端順序，「其他」放最後 */
export function arrange(data: Projects): [string | null, string[]][] {
  const known = new Set(data.projects.map((p) => p.name));
  const grouped = data.groups.map(
    (group) => [group.name, group.projects.filter((name) => known.has(name))] as [string, string[]],
  );
  const others = data.projects.filter((p) => p.group === null).map((p) => p.name);
  return [...grouped, ...(others.length ? [[null, others] as [null, string[]]] : [])];
}

/** 多組搜尋結果合併：依分數排序、去重 */
export function mergeHits(lists: Hit[][], limit = SEARCH_LIMIT): Hit[] {
  const seen = new Set<string>();
  return lists
    .flat()
    .sort((a, b) => b.score - a.score)
    .filter((hit) => !seen.has(hit.path) && seen.add(hit.path))
    .slice(0, limit);
}

export interface ScopeHost {
  load: () => Promise<Projects>;
  search: (query: string, collection?: string) => Promise<Hit[]>;
  /** 範圍改變後重畫檔案樹與首頁 */
  changed: () => void;
}

export class ProjectScope {
  data: Projects | null = null;
  scope: Scope;
  readonly element = h("div", { className: "scope", testid: "scope" });

  constructor(private readonly host: ScopeHost) {
    let saved: string | null = null;
    try {
      saved = localStorage.getItem(STORAGE_KEY);
    } catch {
      // 瀏覽器不允許時只在這次使用
    }
    this.scope = parseScopeKey(saved);
    this.element.hidden = true;
  }

  private loadedAt = 0;

  /** 重新取得專案（上次在 `maxAge` 毫秒內就略過）；失敗時保留上一份，不影響筆記瀏覽 */
  async refresh(maxAge = 0): Promise<void> {
    if (maxAge && Date.now() - this.loadedAt < maxAge) return;
    this.loadedAt = Date.now();
    let data: Projects;
    try {
      data = await this.host.load();
    } catch {
      return;
    }
    if (JSON.stringify(data) === JSON.stringify(this.data)) return;
    this.data = data;
    this.scope = validScope(this.scope, data);
    this.render();
    this.host.changed();
  }

  set(scope: Scope): void {
    this.scope = validScope(scope, this.data);
    try {
      if (this.scope.kind === "all") localStorage.removeItem(STORAGE_KEY);
      else localStorage.setItem(STORAGE_KEY, scopeKey(this.scope));
    } catch {
      // 同上
    }
    this.render();
    this.host.changed();
  }

  filter(notes: Summary[]): Summary[] {
    const filter = scopePaths(this.scope, this.data);
    return filter ? notes.filter((note) => inScope(note.path, filter)) : notes;
  }

  filterFolders(folders: string[], shownNotes: Summary[]): string[] {
    return filterScopeFolders(folders, shownNotes, this.scope, this.data);
  }

  /** 全文搜尋只回傳目前範圍內的筆記 */
  async search(query: string): Promise<Hit[]> {
    const scope = this.scope;
    if (scope.kind === "all" || !this.data) return this.host.search(query);
    if (scope.kind === "project") return this.host.search(query, scope.name);
    const filter = scopePaths(scope, this.data);
    if (scope.kind === "group") {
      const names = this.data.groups.find((g) => g.name === scope.name)?.projects ?? [];
      const lists = await Promise.all(names.map((name) => this.host.search(query, name)));
      return mergeHits(lists).filter((hit) => inScope(hit.path, filter));
    }
    // 未分類沒有對應的服務端篩選：從前 20 筆中篩出
    return (await this.host.search(query)).filter((hit) => inScope(hit.path, filter));
  }

  /** 指令面板（Ctrl+K）的切換指令 */
  commands(): CommandItem[] {
    if (!this.data?.projects.length) return [];
    const item = (scope: Scope, detail?: string): CommandItem => ({
      id: `scope-${scopeKey(scope)}`,
      label: `切換專案：${scopeLabel(scope)}`,
      ...(detail ? { detail } : {}),
      icon: "folder",
      run: () => this.set(scope),
    });
    return [
      item({ kind: "all" }),
      ...arrange(this.data).flatMap(([group, names]) => [
        ...(group === null ? [] : [item({ kind: "group", name: group }, "整個群組")]),
        ...names.map((name) => item({ kind: "project", name }, group ?? "其他")),
      ]),
      item({ kind: "none" }, "不屬於任何專案的筆記"),
    ];
  }

  private render(): void {
    const data = this.data;
    // 沒有任何專案也沒有設定問題時與以前相同，不顯示切換器
    if (!data || (!data.projects.length && !data.warnings.length)) {
      this.element.hidden = true;
      this.element.replaceChildren();
      return;
    }
    this.element.hidden = false;
    const select = h("select", {
      className: "field-select scope-select",
      testid: "scope-select",
      attrs: { "aria-label": "目前專案" },
    });
    const option = (scope: Scope, label: string) =>
      h("option", { value: scopeKey(scope), textContent: label });
    select.append(option({ kind: "all" }, "全部筆記"));
    for (const [group, names] of arrange(data)) {
      const list = h("optgroup", { label: group ?? "其他" });
      if (group !== null) {
        list.append(option({ kind: "group", name: group }, `${group}（整個群組）`));
      }
      for (const name of names) {
        const count = data.projects.find((p) => p.name === name)?.notes ?? 0;
        list.append(option({ kind: "project", name }, `${name}（${count}）`));
      }
      select.append(list);
    }
    if (data.projects.length) {
      select.append(option({ kind: "none" }, `未分類（${data.uncategorized}）`));
    }
    select.value = scopeKey(this.scope);
    select.onchange = () => this.set(parseScopeKey(select.value));
    select.disabled = !data.projects.length;
    select.title = "只顯示這個專案或群組的筆記；不影響開啟中的筆記";

    const children: HTMLElement[] = [select];
    if (data.warnings.length) {
      const warnings = data.warnings;
      children.push(
        button(`專案設定有 ${warnings.length} 個問題`, () => this.explain(warnings), {
          testid: "scope-warnings",
          icon: "warn",
          variant: "ghost",
          className: "scope-warning",
        }),
      );
    }
    this.element.replaceChildren(...children);
  }

  private async explain(warnings: string[]): Promise<void> {
    await dialog(
      "專案設定有問題",
      [
        h("p", {
          className: "dialog-desc",
          textContent:
            "以下是 .mokura/collections.toml 中被略過的部分。筆記不受影響，仍可瀏覽；修正設定檔後會自動更新。",
        }),
        h("ul", { className: "affected-list" }, ...warnings.map((text) => h("li", { textContent: text }))),
      ],
      [["ok", "知道了"]],
      { className: "dialog-compact" },
    );
  }
}
