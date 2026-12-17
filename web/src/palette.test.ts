import { describe, expect, it } from "vitest";
import type { Hit } from "./api";
import { buildPaletteGroups, type PaletteOptions } from "./palette";

function makeOptions(notes: string[]): PaletteOptions {
  return {
    notes,
    currentPath: notes[0] ?? null,
    commands: [
      { id: "new", label: "新增筆記", detail: "建立新檔", icon: "plus", run: () => {} },
      { id: "settings", label: "設定", detail: "外觀與 token", icon: "settings", run: () => {} },
    ],
    openNote: () => {},
    searchContent: async () => [],
  };
}

function hit(path: string, snippet: string, conflict_of?: string): Hit {
  return {
    path,
    title: path.replace(/\.md$/, ""),
    hash: "h1",
    modified: 1000,
    tags: [],
    kb: [],
    snippet,
    score: 1,
    ...(conflict_of ? { conflict_of } : {}),
  };
}

describe("buildPaletteGroups", () => {
  it("空查詢列出筆記與全部指令，不回傳內文命中", () => {
    const options = makeOptions(["a.md", "b.md", "c.md"]);
    const groups = buildPaletteGroups("", options, [hit("b.md", "忽略的片段")]);
    expect(groups.commandOnly).toBe(false);
    expect(groups.pathNotes.map((e) => e.meta)).toEqual(["a.md（目前開啟）", "b.md", "c.md"]);
    expect(groups.contentHits).toEqual([]);
    expect(groups.commands.map((c) => c.title)).toEqual(["新增筆記", "設定"]);
  });

  it("同一篇同時命中檔名與內文時只保留於檔名組並附上片段", () => {
    const options = makeOptions(["計畫/墨藏.md", "日記/隨筆.md"]);
    const hits = [
      hit("計畫/墨藏.md", "討論墨藏架構"),
      hit("日記/隨筆.md", "今天也提到墨藏", "原稿.md"),
    ];
    const groups = buildPaletteGroups("墨藏", options, hits);
    expect(groups.pathNotes).toHaveLength(1);
    expect(groups.pathNotes[0]!.meta).toBe("計畫/墨藏.md（目前開啟）");
    expect(groups.pathNotes[0]!.snippet).toBe("討論墨藏架構");
    expect(groups.contentHits).toHaveLength(1);
    expect(groups.contentHits[0]!.meta).toBe("日記/隨筆.md");
    expect(groups.contentHits[0]!.snippet).toBe("［衝突副本］今天也提到墨藏");
  });

  it("開頭輸入 > 時只顯示符合的指令", () => {
    const options = makeOptions(["設定筆記.md"]);
    const groups = buildPaletteGroups(">設定", options, [hit("設定筆記.md", "設定")]);
    expect(groups.commandOnly).toBe(true);
    expect(groups.pathNotes).toEqual([]);
    expect(groups.contentHits).toEqual([]);
    expect(groups.commands.map((c) => c.title)).toEqual(["設定"]);
  });

  it("保留停用指令的 disabled 旗標", () => {
    const options = makeOptions([]);
    options.commands.push({
      id: "history",
      label: "查看筆記歷程",
      detail: "需先開啟筆記",
      icon: "history",
      disabled: true,
      run: () => {},
    });
    const groups = buildPaletteGroups(">歷程", options, []);
    expect(groups.commands).toHaveLength(1);
    expect(groups.commands[0]!.disabled).toBe(true);
    expect(groups.commands[0]!.meta).toBe("需先開啟筆記");
  });
});
