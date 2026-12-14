// 很小的 DOM 輔助。文字一律用 textContent，筆記內容不會被當成 HTML。

import { icon, type IconName } from "./icons";

type Child = Node | string | null | false | undefined;

export function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Partial<HTMLElementTagNameMap[K]> & {
    testid?: string;
    attrs?: Record<string, string>;
  } = {},
  ...children: Child[]
): HTMLElementTagNameMap[K] {
  const element = document.createElement(tag);
  const { testid, attrs, ...rest } = props;
  Object.assign(element, rest);
  if (testid) element.dataset["testid"] = testid;
  if (attrs) {
    for (const [key, value] of Object.entries(attrs)) {
      element.setAttribute(key, value);
    }
  }
  for (const child of children) {
    if (child) element.append(child);
  }
  return element;
}

export interface ButtonOptions {
  testid?: string;
  icon?: IconName;
  variant?: "primary" | "danger" | "ghost";
  title?: string;
  ariaLabel?: string;
  className?: string;
}

export function button(
  label: string,
  run: () => unknown,
  options?: string | ButtonOptions,
): HTMLButtonElement {
  const opts: ButtonOptions = typeof options === "string" ? { testid: options } : (options ?? {});
  const classes = ["btn"];
  if (opts.variant) classes.push(`btn-${opts.variant}`);
  if (opts.className) classes.push(opts.className);
  const btn = h("button", {
    type: "button",
    className: classes.join(" "),
    onclick: () => void run(),
    ...(opts.testid ? { testid: opts.testid } : {}),
    ...(opts.title ? { title: opts.title } : {}),
    ...(opts.ariaLabel ? { attrs: { "aria-label": opts.ariaLabel } } : {}),
  });
  if (opts.icon) btn.append(icon(opts.icon));
  if (label) btn.append(h("span", { className: "btn-label", textContent: label }));
  return btn;
}

/** 模態對話框；回傳按下的按鈕值，按 Esc 回傳 null */
export function dialog<T extends string>(
  title: string,
  body: Child[],
  choices: [T, string][],
  options: { className?: string; primary?: T; danger?: T } = {},
): Promise<T | null> {
  return new Promise((resolve) => {
    const element = h("dialog", {
      testid: "dialog",
      ...(options.className ? { className: options.className } : {}),
    });
    let result: T | null = null;
    const buttons = choices.map(([value, label]) => {
      const variant =
        value === options.danger
          ? "danger"
          : value === options.primary || value === "ok" || value === "mine" || value === "update"
            ? "primary"
            : undefined;
      return button(
        label,
        () => {
          result = value;
          element.close();
        },
        variant ? { testid: `choice-${value}`, variant } : { testid: `choice-${value}` },
      );
    });
    const bodyNodes = body.filter((child): child is Node | string => Boolean(child));
    element.append(
      h("div", { className: "dialog-head" }, h("h2", { textContent: title })),
      h("div", { className: "dialog-body" }, ...bodyNodes),
      h("div", { className: "actions" }, ...buttons),
    );
    element.onclose = () => {
      element.remove();
      resolve(result);
    };
    document.body.append(element);
    element.showModal();
  });
}

export async function ask(title: string, initial = "", placeholder = ""): Promise<string | null> {
  const input = h("input", {
    value: initial,
    placeholder,
    testid: "ask-input",
    spellcheck: false,
    className: "field-input",
    attrs: { "aria-label": title },
  });
  input.onkeydown = (event) => {
    // 輸入法組字中的 Enter 是選字，不是送出
    if (event.key === "Enter" && !event.isComposing && event.keyCode !== 229) {
      event.preventDefault();
      input.closest("dialog")?.querySelector<HTMLButtonElement>("[data-testid=choice-ok]")?.click();
    }
  };
  const answer = await dialog(
    title,
    [input],
    [
      ["cancel", "取消"],
      ["ok", "確定"],
    ],
    { className: "dialog-compact", primary: "ok" },
  );
  const value = input.value.trim();
  return answer === "ok" && value ? value : null;
}

export async function confirmed(
  title: string,
  detail: string,
  action: string,
  danger = false,
): Promise<boolean> {
  const answer = await dialog(
    title,
    [h("p", { className: "dialog-desc", textContent: detail })],
    [
      ["cancel", "取消"],
      ["ok", action],
    ],
    danger
      ? { className: "dialog-compact", danger: "ok" }
      : { className: "dialog-compact", primary: "ok" },
  );
  return answer === "ok";
}

export function copyButton(
  getText: () => string,
  label = "複製",
  onFail?: (text: string) => void,
): HTMLButtonElement {
  const btn = button(
    label,
    async () => {
      const text = getText();
      if (!text) return;
      const setLabel = (next: string) => {
        const span = btn.querySelector(".btn-label");
        if (span) span.textContent = next;
        window.setTimeout(() => {
          if (span) span.textContent = label;
        }, 2000);
      };
      try {
        if (!navigator.clipboard?.writeText) throw new Error("clipboard unavailable");
        await navigator.clipboard.writeText(text);
        setLabel("已複製");
      } catch {
        setLabel("請手動複製");
        onFail?.(text);
      }
    },
    { icon: "copy", variant: "ghost" },
  );
  return btn;
}

export function download(name: string, text: string) {
  const link = h("a", {
    href: URL.createObjectURL(new Blob([text], { type: "text/markdown" })),
    download: name,
  });
  link.click();
  URL.revokeObjectURL(link.href);
}
