import { describe, expect, it } from "vitest";
import { extractPreview, resolveLocalImage } from "./home";

describe("resolveLocalImage", () => {
  it("允許筆記庫內的相對圖片並正規化路徑", () => {
    expect(resolveLocalImage("專案/週報.md", "./圖表.png")).toBe(
      "/api/v1/files/%E5%B0%88%E6%A1%88/%E5%9C%96%E8%A1%A8.png",
    );
    expect(resolveLocalImage("甲/乙/圖.md", "../../attachments/shot.png")).toBe(
      "/api/v1/files/attachments/shot.png",
    );
  });

  it("封鎖遠端網址、危險協定與越界路徑", () => {
    for (const bad of [
      "https://tracker.example/p.png",
      "http://example.com/a.jpg",
      "//tracker.example/p.png",
      "data:image/png;base64,AAAA",
      "javascript:alert(1)",
      "file:///c:/secret.png",
      "/etc/passwd.png",
      "../../outside.png",
      "../not-an-image.txt",
    ]) {
      expect(resolveLocalImage("a/b.md", bad), bad).toBeNull();
    }
  });
});

describe("extractPreview", () => {
  it("去掉 front matter 與 Markdown 標記，並只擷取第一張本機圖片", () => {
    const md = [
      "---",
      "title: 測試",
      "tags: [a, b]",
      "---",
      "",
      "# 大標題",
      "",
      "![遠端](https://tracker.example/bad.png)",
      "![本機](attachments/ok.png)",
      "",
      "- **粗體重點** 與 [連結](https://example.com) 及 [[wikilink|別名]]",
      "> 引用文字",
    ].join("\n");

    const preview = extractPreview("筆記.md", md);
    expect(preview.imageUrl).toBe("/api/v1/files/attachments/ok.png");
    expect(preview.excerpt).toContain("大標題");
    expect(preview.excerpt).toContain("粗體重點 與 連結 及 別名");
    expect(preview.excerpt).toContain("引用文字");
    expect(preview.excerpt).not.toContain("title:");
    expect(preview.excerpt).not.toContain("https://");
  });
});
