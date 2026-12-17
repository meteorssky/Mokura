// 存檔不得改動未編輯的內容（E5）：編輯器只看 `\n`，存回時還原 BOM 與 CRLF。
// 規則與桌面版 `mokura-core` 的 Document 相同。

export interface Format {
  bom: boolean;
  crlf: boolean;
}

export interface Decoded extends Format {
  text: string;
}

export function decode(content: string): Decoded {
  const bom = content.startsWith("\uFEFF");
  const body = bom ? content.slice(1) : content;
  // 只有「每個換行都是 CRLF」才轉換，混用的檔案原樣保留
  const lf = body.split("\n").length - 1;
  const crlf = lf > 0 && body.split("\r\n").length - 1 === lf;
  return { bom, crlf, text: crlf ? body.replaceAll("\r\n", "\n") : body };
}

export function encode(text: string, format: Format): string {
  const body = format.crlf ? text.replaceAll("\r\n", "\n").replaceAll("\n", "\r\n") : text;
  return (format.bom ? "\uFEFF" : "") + body;
}

/** 從筆記所在資料夾指向附件的相對 Markdown 連結 */
export function relativeLink(note: string, target: string): string {
  const depth = note.split("/").length - 1;
  const encoded = ("../".repeat(depth) + target).replace(
    /[ ()<>%#?]/g,
    (c) => "%" + c.charCodeAt(0).toString(16).toUpperCase().padStart(2, "0"),
  );
  return `![](${encoded})`;
}

export interface Folder {
  folders: Map<string, Folder>;
  notes: string[];
}

export function tree(paths: string[], extraFolders: string[] = []): Folder {
  const root: Folder = { folders: new Map(), notes: [] };
  const ensureFolder = (folderPath: string): Folder => {
    const parts = folderPath.split("/").filter(Boolean);
    let node = root;
    for (const part of parts) {
      let next = node.folders.get(part);
      if (!next) {
        next = { folders: new Map(), notes: [] };
        node.folders.set(part, next);
      }
      node = next;
    }
    return node;
  };
  for (const folder of extraFolders) {
    ensureFolder(folder);
  }
  for (const path of paths) {
    const parts = path.split("/");
    const file = parts.pop();
    if (!file) continue;
    const node = ensureFolder(parts.join("/"));
    node.notes.push(path);
  }
  return root;
}
