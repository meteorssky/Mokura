import { describe, expect, it } from "vitest";
import { tree } from "./codec";

describe("tree with empty folders", () => {
  it("保留沒有筆記的空目錄並與有筆記的目錄合併", () => {
    const root = tree(["工作/週報.md", "隨筆.md"], ["工作", "空白夾", "專案/子目錄"]);
    expect([...root.folders.keys()]).toEqual(["工作", "空白夾", "專案"]);
    expect(root.notes).toEqual(["隨筆.md"]);
    expect(root.folders.get("工作")?.notes).toEqual(["工作/週報.md"]);
    expect(root.folders.get("空白夾")?.notes).toEqual([]);
    expect([...(root.folders.get("專案")?.folders.keys() ?? [])]).toEqual(["子目錄"]);
    expect(root.folders.get("專案")?.folders.get("子目錄")?.notes).toEqual([]);
  });
});
