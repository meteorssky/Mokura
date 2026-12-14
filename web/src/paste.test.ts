// E18 貼上網頁或 Word 內容轉 Markdown（T22）。測試環境沒有 DOM，以最小節點建構。

import { describe, expect, test } from "vitest";
import { hasFormatting, htmlToMarkdown, withLineEnding, type HtmlNode } from "./paste";

type Child = HtmlNode | string;

const text = (value: string): HtmlNode => ({ nodeType: 3, nodeName: "#text", textContent: value, childNodes: [] });

function el(tag: string, attrs: Record<string, string> = {}, ...kids: Child[]): HtmlNode {
  const childNodes = kids.map((kid) => (typeof kid === "string" ? text(kid) : kid));
  return {
    nodeType: 1,
    nodeName: tag.toUpperCase(),
    get textContent() {
      return childNodes.map((child) => child.textContent ?? "").join("");
    },
    childNodes,
    getAttribute: (name) => attrs[name] ?? null,
  };
}

const body = (...kids: Child[]) => el("body", {}, ...kids);

describe("E18：網頁 HTML 轉 Markdown", () => {
  test("標題、段落、粗斜體、刪除線、行內程式碼", () => {
    const html = body(
      el("h2", {}, "標題"),
      el("p", {}, "一般 ", el("strong", {}, "粗體"), " 與 ", el("em", {}, "斜體"), "、", el("del", {}, "刪除")),
      el("p", {}, "指令 ", el("code", {}, "a`b")),
    );
    expect(htmlToMarkdown(html)).toBe("## 標題\n\n一般 **粗體** 與 *斜體*、~~刪除~~\n\n指令 ``a`b``");
  });

  test("清單、巢狀清單、引言、程式碼區塊、分隔線", () => {
    const html = body(
      el("ul", {}, el("li", {}, "甲"), el("li", {}, "乙", el("ol", { start: "3" }, el("li", {}, "丙")))),
      el("blockquote", {}, el("p", {}, "引言")),
      el("pre", {}, el("code", { class: "language-rust" }, "fn main() {}\n")),
      el("hr"),
    );
    expect(htmlToMarkdown(html)).toBe("- 甲\n- 乙\n  3. 丙\n\n> 引言\n\n```rust\nfn main() {}\n```\n\n---");
  });

  test("表格轉 GFM，儲存格內的 | 跳脫", () => {
    const html = body(
      el(
        "table",
        {},
        el("thead", {}, el("tr", {}, el("th", {}, "名稱"), el("th", {}, "值"))),
        el("tbody", {}, el("tr", {}, el("td", {}, "a|b"), el("td", {}, el("b", {}, "1"))), el("tr", {}, el("td", {}, "單"))),
      ),
    );
    expect(htmlToMarkdown(html)).toBe("| 名稱 | 值 |\n| --- | --- |\n| a\\|b | **1** |\n| 單 |  |");
  });

  test("連結只保留安全協定；圖片不下載，非 http(s) 只留替代文字", () => {
    const html = body(
      el(
        "p",
        {},
        el("a", { href: "https://example.com/a b" }, "網站"),
        " ",
        el("a", { href: "javascript:alert(1)" }, "惡意"),
        " ",
        el("a", { href: "mailto:x@example.com" }, "信"),
        " ",
        el("a", { href: "../筆記.md" }, "相對"),
      ),
      el("p", {}, el("img", { src: "https://example.com/p.png", alt: "圖" }), el("img", { src: "data:image/png;base64,AAAA", alt: "內嵌" }), el("img", { src: "file:///C:/x.png" })),
    );
    expect(htmlToMarkdown(html)).toBe(
      "[網站](https://example.com/a%20b) 惡意 [信](mailto:x@example.com) [相對](../筆記.md)\n\n![圖](https://example.com/p.png)內嵌",
    );
  });

  test("略過 script、style 與表單元件；文字中的 Markdown 符號跳脫", () => {
    const html = body(
      el("script", {}, "alert(1)"),
      el("style", {}, "p{}"),
      el("p", {}, el("b", {}, "a*b"), " # 不是標題 [x] <tag>"),
      el("p", {}, "# 行首"),
      el("p", {}, "1. 不是清單"),
      el("button", {}, "按鈕"),
    );
    expect(htmlToMarkdown(html)).toBe("**a\\*b** # 不是標題 \\[x\\] \\<tag>\n\n\\# 行首\n\n1\\. 不是清單");
  });

  test("Word 的清單段落與 span 粗體", () => {
    const item = (value: string) =>
      el("p", { class: "MsoListParagraph" }, el("span", { style: "mso-list:Ignore" }, "·"), value);
    const html = body(
      el("p", { class: "MsoNormal" }, el("span", { style: "font-weight: bold" }, "重點")),
      item("第一項"),
      item("第二項"),
    );
    expect(hasFormatting(html)).toBe(true);
    expect(htmlToMarkdown(html)).toBe("**重點**\n\n- 第一項\n- 第二項");
  });

  test("沒有格式的 HTML（例如程式編輯器的著色）照純文字貼上", () => {
    const html = body(el("div", {}, el("span", { style: "color: red" }, "let x = 1;")));
    expect(hasFormatting(html)).toBe(false);
  });

  test("換行符號跟隨文件", () => {
    expect(withLineEnding("a\nb", "x\r\ny")).toBe("a\r\nb");
    expect(withLineEnding("a\r\nb", "xy")).toBe("a\nb");
  });
});
