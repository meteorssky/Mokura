// CodeMirror 6 編輯器與差異檢視（WEB-06、W3）。

import { autocompletion, startCompletion } from "@codemirror/autocomplete";
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { markdown } from "@codemirror/lang-markdown";
import { MergeView } from "@codemirror/merge";
import { Compartment, EditorState, Prec, type Extension } from "@codemirror/state";
import { EditorView, keymap, showPanel, type Panel } from "@codemirror/view";
import { tags } from "@lezer/highlight";
import { basicSetup } from "codemirror";
import { isSyntaxExcluded } from "./context";
import { focusMode, typewriterMode, type WritingModes } from "./focus";
import { hasFormatting, htmlToMarkdown, withLineEnding } from "./paste";
import { matchSlash, slashCompletionSource } from "./slash";
import {
  findTableAt,
  TABLE_ACTIONS,
  tableNextCell,
  tablePrevCell,
} from "./table";
import { getResolvedTheme, subscribeTheme } from "./theme";
import { format, type Edit, type FormatKind } from "./format";
import { icon, type IconName } from "./icons";
import { matchWikilink, wikiCompletionSource, type WikiNote } from "./wikilink";

const phrases = {
  Find: "尋找",
  Replace: "取代為",
  next: "下一個",
  previous: "上一個",
  all: "全部選取",
  "match case": "區分大小寫",
  regexp: "正規表示式",
  "by word": "整個詞",
  replace: "取代",
  "replace all": "全部取代",
  close: "關閉",
};

const highlightStyle = HighlightStyle.define([
  { tag: tags.heading, color: "var(--hl-heading)", fontWeight: "700" },
  { tag: tags.heading1, fontSize: "1.25em" },
  { tag: tags.heading2, fontSize: "1.14em" },
  { tag: tags.heading3, fontSize: "1.06em" },
  { tag: tags.strong, color: "var(--hl-strong)", fontWeight: "700" },
  { tag: tags.emphasis, color: "var(--hl-emphasis)", fontStyle: "italic" },
  { tag: tags.strikethrough, textDecoration: "line-through", color: "var(--text-muted)" },
  { tag: [tags.link, tags.url], color: "var(--hl-link)", textDecoration: "underline" },
  { tag: [tags.meta, tags.processingInstruction], color: "var(--hl-meta)" },
  { tag: tags.quote, color: "var(--hl-quote)", fontStyle: "italic" },
  { tag: [tags.monospace, tags.labelName], color: "var(--hl-code)" },
  { tag: tags.keyword, color: "var(--hl-keyword)" },
  { tag: [tags.string, tags.inserted], color: "var(--hl-string)" },
  { tag: [tags.number, tags.atom, tags.bool], color: "var(--hl-number)" },
  { tag: tags.comment, color: "var(--hl-comment)", fontStyle: "italic" },
  { tag: tags.invalid, color: "var(--danger)" },
]);

function buildTheme(dark: boolean): Extension {
  return EditorView.theme(
    {
      "&": {
        backgroundColor: "var(--bg-surface)",
        color: "var(--text-primary)",
        fontSize: "15px",
      },
      ".cm-scroller": {
        fontFamily: "var(--font-editor)",
        lineHeight: "1.75",
        paddingTop: "12px",
        paddingBottom: "24px",
      },
      ".cm-content": {
        paddingInline: "clamp(12px, 2.5vw, 28px)",
        caretColor: "var(--accent)",
      },
      ".cm-line": {
        paddingInline: "2px",
      },
      ".cm-gutters": {
        backgroundColor: "var(--bg-surface)",
        color: "var(--text-muted)",
        borderRight: "1px solid var(--border-subtle)",
        paddingInlineStart: "4px",
      },
      ".cm-activeLine": {
        backgroundColor: "var(--cm-active-line)",
      },
      ".cm-activeLineGutter": {
        backgroundColor: "var(--cm-active-line)",
        color: "var(--text-primary)",
      },
      ".cm-cursor, .cm-dropCursor": {
        borderLeftColor: "var(--accent)",
        borderLeftWidth: "2px",
      },
      "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": {
        backgroundColor: "var(--cm-selection)",
      },
      ".cm-panels": {
        backgroundColor: "var(--bg-sidebar)",
        color: "var(--text-primary)",
        borderColor: "var(--border-subtle)",
      },
      ".cm-panels.cm-panels-top": {
        borderBottom: "1px solid var(--border-subtle)",
      },
      ".cm-panels.cm-panels-bottom": {
        borderTop: "1px solid var(--border-subtle)",
      },
      ".cm-search": {
        display: "flex",
        flexWrap: "wrap",
        gap: "6px",
        alignItems: "center",
        padding: "8px 12px",
        fontFamily: "var(--font-sans)",
        fontSize: "13px",
      },
      ".cm-textfield": {
        backgroundColor: "var(--bg-surface)",
        color: "var(--text-primary)",
        border: "1px solid var(--border-strong)",
        borderRadius: "6px",
        padding: "4px 8px",
      },
      ".cm-button": {
        backgroundImage: "none",
        backgroundColor: "var(--bg-elevated)",
        color: "var(--text-primary)",
        border: "1px solid var(--border-strong)",
        borderRadius: "6px",
        padding: "4px 10px",
        cursor: "pointer",
      },
      ".cm-button:hover": {
        backgroundColor: "var(--bg-hover)",
      },
      ".cm-tooltip": {
        backgroundColor: "var(--bg-elevated)",
        color: "var(--text-primary)",
        border: "1px solid var(--border-strong)",
        borderRadius: "8px",
      },
      ".cm-tooltip.cm-tooltip-autocomplete": {
        fontFamily: "var(--font-sans)",
        boxShadow: "var(--shadow-md)",
        overflow: "hidden",
        "& > ul": {
          fontFamily: "var(--font-sans)",
          maxHeight: "260px",
          minWidth: "240px",
          maxWidth: "min(420px, 90vw)",
          padding: "4px",
          "& > li": {
            display: "flex",
            alignItems: "center",
            gap: "8px",
            padding: "6px 10px",
            borderRadius: "6px",
            fontSize: "13px",
            lineHeight: "1.4",
            color: "var(--text-primary)",
          },
          "& > li[aria-selected]": {
            backgroundColor: "var(--bg-active)",
            color: "var(--text-primary)",
          },
        },
        "& .cm-completionLabel": {
          flex: "1",
          minWidth: "0",
          overflow: "hidden",
          textOverflow: "ellipsis",
          fontWeight: "600",
        },
        "& .cm-completionDetail": {
          marginLeft: "8px",
          fontSize: "12px",
          fontStyle: "normal",
          color: "var(--text-muted)",
          overflow: "hidden",
          textOverflow: "ellipsis",
        },
        "& .cm-mokura-completion-icon": {
          display: "inline-flex",
          alignItems: "center",
          flexShrink: "0",
          color: "var(--text-muted)",
        },
        "& li[aria-selected] .cm-mokura-completion-icon": {
          color: "var(--accent)",
        },
      },
      ".cm-mokura-paste-hint": {
        display: "flex",
        alignItems: "center",
        gap: "8px",
        padding: "6px 12px",
        fontFamily: "var(--font-sans)",
        fontSize: "13px",
        color: "var(--text-secondary)",
      },
      ".cm-mokura-paste-hint > span": {
        flex: "1",
      },
      ".cm-foldPlaceholder": {
        backgroundColor: "var(--bg-hover)",
        borderColor: "var(--border-subtle)",
        color: "var(--text-secondary)",
      },
    },
    { dark },
  );
}

const themeCompartment = new Compartment();
const focusCompartment = new Compartment();
const typewriterCompartment = new Compartment();
const pasteHintCompartment = new Compartment();

/** 最近一次轉成 Markdown 的貼上，供「改貼純文字」換回 */
interface PastedHtml {
  from: number;
  to: number;
  plain: string;
  doc: EditorState["doc"];
}

const base = [
  basicSetup,
  syntaxHighlighting(highlightStyle),
  markdown(),
  EditorView.lineWrapping,
  EditorState.phrases.of(phrases),
  // 只以 \n 斷行：混用換行的檔案裡的 \r 原樣保留（E5）
  EditorState.lineSeparator.of("\n"),
];

export interface Callbacks {
  change: (text: string) => void;
  save: () => void;
  files: (files: File[]) => void;
  scroll: (ratio: number) => void;
  notes?: () => readonly WikiNote[];
}

export interface EditorCommand {
  id: string;
  label: string;
  detail: string;
  icon: IconName;
  run: () => void;
}

const isComposingView = (view?: EditorView) => Boolean(view && (view.composing || view.compositionStarted));

export class Editor {
  readonly view: EditorView;
  private silent = false;
  private modes: WritingModes = { focus: false, typewriter: false };
  /** Ctrl+Shift+V：下一次貼上只用純文字 */
  private plainNext = false;
  private pasted: PastedHtml | null = null;

  constructor(
    parent: HTMLElement,
    private readonly callbacks: Callbacks,
  ) {
    this.view = new EditorView({ parent, state: this.state("") });
    // 組字中（含合成 IME 事件）不交由 CodeMirror 觸發補全選取、關閉或表格跳格
    this.view.contentDOM.addEventListener(
      "keydown",
      (event) => {
        if (event.isComposing || event.keyCode === 229) {
          event.stopImmediatePropagation();
          return;
        }
        if ((event.ctrlKey || event.metaKey) && event.shiftKey && event.key.toLowerCase() === "v") {
          this.plainNext = true;
          window.setTimeout(() => (this.plainNext = false), 200);
        }
      },
      { capture: true },
    );
    this.view.contentDOM.addEventListener("compositionend", () => {
      queueMicrotask(() => {
        if (isComposingView(this.view)) return;
        const { state } = this.view;
        if (!state.selection.main.empty) return;
        const text = state.sliceDoc();
        const pos = state.selection.main.head;
        if (matchSlash(text, pos) || matchWikilink(text, pos)) {
          startCompletion(this.view);
        }
      });
    });
    this.view.scrollDOM.addEventListener("scroll", () => {
      const { scrollTop, scrollHeight, clientHeight } = this.view.scrollDOM;
      const range = scrollHeight - clientHeight;
      callbacks.scroll(range > 0 ? scrollTop / range : 0);
    });
    subscribeTheme((resolved) => {
      this.view.dispatch({
        effects: themeCompartment.reconfigure(buildTheme(resolved === "dark")),
      });
    });
  }

  private state(doc: string): EditorState {
    const files = (list: FileList | undefined | null, event: Event) => {
      const images = [...(list ?? [])].filter((file) => file.type.startsWith("image/"));
      if (images.length === 0) return false;
      event.preventDefault();
      this.callbacks.files(images);
      return true;
    };
    return EditorState.create({
      doc,
      extensions: [
        Prec.highest(
          keymap.of([
            { key: "Tab", run: (view) => this.runTableEdit(view, tableNextCell) },
            { key: "Shift-Tab", run: (view) => this.runTableEdit(view, tablePrevCell) },
          ]),
        ),
        keymap.of([
          {
            key: "Mod-s",
            preventDefault: true,
            run: () => {
              this.callbacks.save();
              return true;
            },
          },
          ...(["b:bold", "i:italic"] as const).map((entry) => {
            const [key, kind] = entry.split(":") as [string, FormatKind];
            return { key: `Mod-${key}`, preventDefault: true, run: () => (this.format(kind), true) };
          }),
        ]),
        ...base,
        autocompletion({
          override: [
            slashCompletionSource(isComposingView),
            wikiCompletionSource(() => this.callbacks.notes?.() ?? [], isComposingView),
          ],
          activateOnTypingDelay: 0,
          interactionDelay: 0,
          icons: false,
          addToOptions: [
            {
              position: 20,
              render: (completion) => {
                const name = (completion as { iconName?: IconName }).iconName;
                return name ? icon(name, "cm-mokura-completion-icon") : null;
              },
            },
          ],
        }),
        themeCompartment.of(buildTheme(getResolvedTheme() === "dark")),
        focusCompartment.of(this.modes.focus ? focusMode : []),
        typewriterCompartment.of(this.modes.typewriter ? typewriterMode : []),
        pasteHintCompartment.of([]),
        EditorView.updateListener.of((update) => {
          if (update.docChanged && !this.silent) this.callbacks.change(this.text);
          // 貼上後又改了內容就不再提供換回純文字
          if (this.pasted && update.docChanged && update.state.doc !== this.pasted.doc) this.closePasteHint();
        }),
        EditorView.domEventHandlers({
          paste: (event, view) => {
            const data = event.clipboardData;
            const plain = data?.getData("text/plain") ?? "";
            if (!plain) return files(data?.files, event);
            return this.pasteHtml(view, event, data?.getData("text/html") ?? "", plain);
          },
          drop: (event) => files(event.dataTransfer?.files, event),
        }),
        EditorView.contentAttributes.of({ "aria-label": "筆記內容", spellcheck: "false" }),
      ],
    });
  }

  get text(): string {
    return this.view.state.sliceDoc();
  }

  /** 換一份文件（清掉復原紀錄） */
  load(text: string) {
    this.pasted = null;
    this.view.setState(this.state(text));
  }

  /** 專注模式與打字機模式（E30）；換文件時保留 */
  setWritingModes(modes: WritingModes) {
    this.modes = { ...modes };
    this.view.dispatch({
      effects: [
        focusCompartment.reconfigure(modes.focus ? focusMode : []),
        typewriterCompartment.reconfigure(modes.typewriter ? typewriterMode : []),
        ...(modes.typewriter
          ? [EditorView.scrollIntoView(this.view.state.selection.main.head, { y: "center" })]
          : []),
      ],
    });
  }

  /**
   * 貼上網頁或 Word 內容時轉成 Markdown（E18）。HTML 視為不可信：只在不執行指令碼、不載入資源的
   * 解析文件中讀結構；Ctrl+Shift+V、程式碼區塊與 front matter 內一律貼純文字。
   */
  private pasteHtml(view: EditorView, event: ClipboardEvent, html: string, plain: string): boolean {
    const plainOnly = this.plainNext;
    this.plainNext = false;
    if (!html || plainOnly || isComposingView(view) || !view.state.facet(EditorView.editable)) return false;
    const { from } = view.state.selection.main;
    if (isSyntaxExcluded(view.state, from)) return false;
    let markdown: string;
    try {
      const body = new DOMParser().parseFromString(html, "text/html").body;
      if (!body || !hasFormatting(body)) return false;
      markdown = htmlToMarkdown(body);
    } catch {
      return false;
    }
    if (!markdown) return false;
    event.preventDefault();
    const text = view.state.sliceDoc();
    const insert = withLineEnding(markdown, text);
    const range = view.state.selection.main;
    view.dispatch({
      changes: { from: range.from, to: range.to, insert },
      selection: { anchor: range.from + insert.length },
      scrollIntoView: true,
      userEvent: "input.paste",
    });
    this.pasted = {
      from: range.from,
      to: range.from + insert.length,
      plain: withLineEnding(plain, text),
      doc: view.state.doc,
    };
    view.dispatch({ effects: pasteHintCompartment.reconfigure(showPanel.of(() => this.pasteHint())) });
    return true;
  }

  private pasteHint(): Panel {
    const dom = document.createElement("div");
    dom.className = "cm-mokura-paste-hint";
    dom.dataset["testid"] = "paste-hint";
    const label = document.createElement("span");
    label.textContent = "已把貼上的格式轉成 Markdown";
    const plain = document.createElement("button");
    plain.type = "button";
    plain.className = "cm-button";
    plain.textContent = "改貼純文字";
    plain.addEventListener("click", () => this.pastePlainInstead());
    const close = document.createElement("button");
    close.type = "button";
    close.className = "cm-button";
    close.setAttribute("aria-label", "關閉提示");
    close.append(icon("close"));
    close.addEventListener("click", () => {
      this.closePasteHint();
      this.view.focus();
    });
    dom.append(label, plain, close);
    return { dom, top: false };
  }

  /** 把剛轉換的內容換回剪貼簿的純文字；之後若已改過內容就不換 */
  pastePlainInstead(): boolean {
    const pasted = this.pasted;
    this.closePasteHint();
    if (!pasted || this.view.state.doc !== pasted.doc) return false;
    this.view.dispatch({
      changes: { from: pasted.from, to: pasted.to, insert: pasted.plain },
      selection: { anchor: pasted.from + pasted.plain.length },
      scrollIntoView: true,
      userEvent: "input.paste",
    });
    this.view.focus();
    return true;
  }

  private closePasteHint() {
    if (!this.pasted) return;
    this.pasted = null;
    // 在更新流程中不能再 dispatch，延到下一輪
    queueMicrotask(() => this.view.dispatch({ effects: pasteHintCompartment.reconfigure([]) }));
  }

  insert(text: string) {
    this.view.dispatch(this.view.state.replaceSelection(text));
    this.view.focus();
  }

  format(kind: FormatKind) {
    if (!this.view.state.facet(EditorView.editable)) return;
    // 位移以 CodeMirror 的文件位置計算（分行固定是一個字元）
    const { from, to } = this.view.state.selection.main;
    const edit = format(kind, this.text, from, to);
    this.view.dispatch({
      changes: { from: edit.from, to: edit.to, insert: edit.insert },
      selection: { anchor: edit.anchor, head: edit.head },
      scrollIntoView: true,
      userEvent: "input.format",
    });
    this.view.focus();
  }

  focus() {
    this.view.focus();
  }

  private runTableEdit(view: EditorView, fn: (text: string, pos: number) => Edit | null): boolean {
    if (!view.state.facet(EditorView.editable) || isComposingView(view)) return false;
    const { from, to, head } = view.state.selection.main;
    if (from !== to && view.state.doc.lineAt(from).number !== view.state.doc.lineAt(to).number) {
      return false;
    }
    const edit = fn(view.state.sliceDoc(), head);
    if (!edit) return false;
    view.dispatch({
      changes: { from: edit.from, to: edit.to, insert: edit.insert },
      selection: { anchor: edit.anchor, head: edit.head },
      scrollIntoView: true,
      userEvent: "input.table",
    });
    return true;
  }

  /** 游標位於表格內時，提供給指令面板的增刪列／欄操作 */
  tableCommands(): EditorCommand[] {
    if (!this.view.state.facet(EditorView.editable)) return [];
    const { head } = this.view.state.selection.main;
    const ctx = findTableAt(this.text, head);
    if (!ctx) return [];
    return TABLE_ACTIONS.filter((action) => action.available(ctx)).map((action) => ({
      id: `table-${action.id}`,
      label: action.label,
      detail: action.detail,
      icon: action.icon,
      run: () => {
        this.runTableEdit(this.view, action.run);
        this.view.focus();
      },
    }));
  }
}

function bindReadOnlyTheme(parent: HTMLElement, compartment: Compartment, dispatch: (effect: ReturnType<Compartment["reconfigure"]>) => void) {
  let unsubscribe = () => {};
  unsubscribe = subscribeTheme((resolved) => {
    if (!parent.isConnected) {
      unsubscribe();
      return;
    }
    dispatch(compartment.reconfigure(buildTheme(resolved === "dark")));
  });
}

/** 左右兩欄的唯讀差異；已開啟時亦隨主題切換同步更新 */
export function diffView(left: string, right: string): HTMLElement {
  const parent = document.createElement("div");
  parent.className = "diff";
  const diffTheme = new Compartment();
  const side = (doc: string) => ({
    doc,
    extensions: [
      ...base,
      diffTheme.of(buildTheme(getResolvedTheme() === "dark")),
      EditorState.readOnly.of(true),
      EditorView.editable.of(false),
    ],
  });
  const merge = new MergeView({ parent, a: side(left), b: side(right), collapseUnchanged: {} });
  bindReadOnlyTheme(parent, diffTheme, (effect) => {
    merge.a.dispatch({ effects: effect });
    merge.b.dispatch({ effects: effect });
  });
  return parent;
}

/** 唯讀版本內容檢視；已開啟時亦隨主題切換同步更新 */
export function versionView(doc: string): HTMLElement {
  const parent = document.createElement("div");
  parent.className = "history-version-view";
  const viewTheme = new Compartment();
  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc,
      extensions: [
        ...base,
        viewTheme.of(buildTheme(getResolvedTheme() === "dark")),
        EditorState.readOnly.of(true),
        EditorView.editable.of(false),
      ],
    }),
  });
  bindReadOnlyTheme(parent, viewTheme, (effect) => {
    view.dispatch({ effects: effect });
  });
  return parent;
}
