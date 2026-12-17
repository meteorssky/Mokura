// 日期畫面（W20、DL-108）：點月曆日期後在主畫面呈現當天短記錄（上半）與當天修改的筆記（下半）。

import type { PinItem, PinKind, Summary } from "./api";
import { filterModifiedNotesByDate, formatDateWithWeekday } from "./calendar";
import { createHomeCardKit, type HomeCacheEntry } from "./home";
import { icon } from "./icons";
import { button, h } from "./ui";

export interface DayViewActions {
  open: (path: string) => void;
  goHome: () => void;
  read: (path: string) => Promise<string>;
  cache: Map<string, HomeCacheEntry>;
  memoStream: HTMLElement;
  pins?: PinItem[];
  togglePin?: (path: string, kind: PinKind) => void;
}

export function dayView(
  dateKey: string,
  notes: readonly Summary[],
  actions: DayViewActions,
): HTMLElement {
  const titleText = formatDateWithWeekday(dateKey);
  const dayNotes = filterModifiedNotesByDate(notes, dateKey);
  const { noteCard, flushPreviews } = createHomeCardKit(notes, "", {
    open: actions.open,
    folder: () => {},
    read: actions.read,
    cache: actions.cache,
    ...(actions.pins !== undefined ? { pins: actions.pins } : {}),
    ...(actions.togglePin !== undefined ? { togglePin: actions.togglePin } : {}),
  });

  const crumbs = h(
    "nav",
    { className: "home-crumbs", attrs: { "aria-label": "位置" } },
    h("button", { type: "button", textContent: "首頁", onclick: () => actions.goHome() }),
    h("span", { className: "home-crumb-sep", textContent: "›" }),
    h("span", { textContent: titleText, attrs: { "aria-current": "page" } }),
  );

  const header = h(
    "header",
    { className: "home-head dayview-head" },
    h(
      "div",
      {},
      h("h2", { testid: "dayview-title", textContent: titleText }),
      h("p", { textContent: "當天的短記錄與修改的筆記" }),
    ),
    h(
      "div",
      { className: "home-actions" },
      button("回首頁", actions.goHome, {
        testid: "dayview-home",
        className: "dayview-home-btn",
      }),
    ),
  );

  const memosSlot = h(
    "div",
    { className: "dayview-memos", testid: "dayview-memos" },
    actions.memoStream,
  );

  const notesBody = dayNotes.length
    ? h("div", { className: "home-grid" }, ...dayNotes.map((note) => noteCard(note, true)))
    : h("p", {
        className: "home-pins-empty dayview-empty",
        testid: "dayview-notes-empty",
        textContent: "這一天沒有修改的筆記。",
      });

  const notesSection = h(
    "section",
    { className: "home-section dayview-notes", testid: "dayview-notes" },
    h("h3", {}, icon("note"), h("span", { textContent: "當天修改的筆記" })),
    notesBody,
  );

  const rootEl = h(
    "div",
    { className: "home dayview", testid: "dayview" },
    crumbs,
    header,
    h("div", { className: "dayview-layout" }, memosSlot, notesSection),
  );

  flushPreviews(rootEl);
  return rootEl;
}
