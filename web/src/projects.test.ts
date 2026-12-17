import { describe, expect, it } from "vitest";
import type { Hit, Projects, Summary } from "./api";
import {
  arrange,
  filterScopeFolders,
  inScope,
  mergeHits,
  parseScopeKey,
  scopeKey,
  scopePaths,
  validScope,
} from "./projects";

const data: Projects = {
  projects: [
    { name: "homelab", folders: ["Lab", "Net"], group: "工作", notes: 2, paths: ["Lab/a.md", "Net/b.md"] },
    { name: "mokura", folders: ["Mokura"], group: "工作", notes: 2, paths: ["Mokura/c.md", "Net/b.md"] },
    { name: "日記", folders: ["日記"], group: null, notes: 1, paths: ["日記/d.md"] },
  ],
  groups: [
    { name: "工作", projects: ["mokura", "homelab"] },
    { name: "生活", projects: [] },
  ],
  uncategorized: 1,
  warnings: [],
};

describe("專案範圍（W14）", () => {
  it("範圍鍵可來回轉換，壞值回到全部", () => {
    for (const key of ["all", "none", "group:工作", "project:a:b"]) {
      expect(scopeKey(parseScopeKey(key))).toBe(key);
    }
    expect(parseScopeKey(null)).toEqual({ kind: "all" });
    expect(parseScopeKey("project:")).toEqual({ kind: "all" });
    expect(parseScopeKey("其他")).toEqual({ kind: "all" });
  });

  it("依專案、群組、未分類篩選路徑", () => {
    const paths = ["Lab/a.md", "Net/b.md", "Mokura/c.md", "日記/d.md", "雜記.md"];
    const pick = (key: string) =>
      paths.filter((p) => inScope(p, scopePaths(parseScopeKey(key), data)));
    expect(pick("all")).toEqual(paths);
    expect(pick("project:homelab")).toEqual(["Lab/a.md", "Net/b.md"]);
    expect(pick("group:工作")).toEqual(["Lab/a.md", "Net/b.md", "Mokura/c.md"]);
    expect(pick("group:生活")).toEqual([]);
    expect(pick("none")).toEqual(["雜記.md"]);
    // 還沒載入專案時不篩選
    expect(scopePaths({ kind: "none" }, null)).toBeNull();
  });

  it("設定改變後不存在的範圍回到全部", () => {
    expect(validScope({ kind: "project", name: "已刪除" }, data)).toEqual({ kind: "all" });
    expect(validScope({ kind: "group", name: "已刪除" }, data)).toEqual({ kind: "all" });
    expect(validScope({ kind: "group", name: "工作" }, data)).toEqual({ kind: "group", name: "工作" });
    const empty = { ...data, projects: [], groups: [] };
    expect(validScope({ kind: "none" }, empty)).toEqual({ kind: "all" });
  });

  it("群組依服務端順序，沒有群組的專案列在其他", () => {
    expect(arrange(data)).toEqual([
      ["工作", ["mokura", "homelab"]],
      ["生活", []],
      [null, ["日記"]],
    ]);
    expect(arrange({ ...data, groups: [], projects: data.projects.map((p) => ({ ...p, group: null })) })).toEqual([
      [null, ["homelab", "mokura", "日記"]],
    ]);
  });

  it("合併群組內各專案的搜尋結果", () => {
    const hit = (path: string, score: number) => ({ path, score }) as Hit;
    const merged = mergeHits([[hit("a", 1), hit("b", 3)], [hit("b", 3), hit("c", 2)]], 2);
    expect(merged.map((h) => h.path)).toEqual(["b", "c"]);
  });

  it("依專案範圍合理篩選空目錄與資料夾", () => {
    const folders = ["Lab", "Lab/空子夾", "Net", "Mokura", "隨筆", "特別"];
    const note = (path: string) => ({ path, title: "", hash: "", modified: 0, tags: [], kb: [] }) as Summary;
    expect(filterScopeFolders(folders, [], { kind: "all" }, data)).toEqual(folders);
    expect(
      filterScopeFolders(folders, [note("Net/b.md"), note("特別/跨界.md")], { kind: "project", name: "homelab" }, data),
    ).toEqual(["Lab", "Lab/空子夾", "Net", "特別"]);
    expect(
      filterScopeFolders(folders, [note("Lab/a.md"), note("Mokura/c.md")], { kind: "group", name: "工作" }, data),
    ).toEqual(["Lab", "Lab/空子夾", "Net", "Mokura"]);
    expect(filterScopeFolders(folders, [note("雜記.md")], { kind: "none" }, data)).toEqual(["隨筆", "特別"]);
  });
});
