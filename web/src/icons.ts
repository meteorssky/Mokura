// 行內 SVG 圖示（N11：不載入任何外部圖示字型或圖片資源）。

const SVG_NS = "http://www.w3.org/2000/svg";

const PATHS = {
  sidebar:
    "M3 4.5A1.5 1.5 0 0 1 4.5 3h11A1.5 1.5 0 0 1 17 4.5v11a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 3 15.5v-11ZM8 3v14",
  plus: "M10 4v12M4 10h12",
  save: "M4 3.5A1.5 1.5 0 0 1 5.5 2h7.38a1.5 1.5 0 0 1 1.06.44l2.62 2.62A1.5 1.5 0 0 1 17 6.12V16.5a1.5 1.5 0 0 1-1.5 1.5h-10A1.5 1.5 0 0 1 4 16.5v-13ZM6.5 2v4.5h6V2M6.5 18v-5.5h7V18",
  rename: "M13.5 3.5l3 3L7 16H4v-3l9.5-9.5ZM11.5 5.5l3 3",
  trash: "M4 5.5h12M7.5 5.5V4a1 1 0 0 1 1-1h3a1 1 0 0 1 1 1v1.5M6 5.5l.7 10.5a1 1 0 0 0 1 .9h4.6a1 1 0 0 0 1-.9L14 5.5",
  history: "M4 10a6 6 0 1 0 1.76-4.24L4 7.5M4 3.5v4h4M10 6.5v3.8l2.5 1.5",
  deleted: "M4 6h12M6.5 6l.6 9.5a1 1 0 0 0 1 .9h3.8a1 1 0 0 0 1-.9L13.5 6M8 6V4.5a1 1 0 0 1 1-1h2a1 1 0 0 1 1 1V6M10 9.5v4M8 11.5l2-2 2 2",
  proposal: "M5 3.5h10a1.5 1.5 0 0 1 1.5 1.5v7.5A1.5 1.5 0 0 1 15 14H8.5L5 17.5V14A1.5 1.5 0 0 1 3.5 12.5V5A1.5 1.5 0 0 1 5 3.5ZM7 8h6M7 11h4",
  share: "M14 5a2 2 0 1 1-4 0 2 2 0 0 1 4 0ZM6 10a2 2 0 1 1-4 0 2 2 0 0 1 4 0ZM14 15a2 2 0 1 1-4 0 2 2 0 0 1 4 0ZM5.8 9.1l4.4-2.8M5.8 10.9l4.4 2.8",
  key: "M12.5 8.5a3.5 3.5 0 1 0-3.1 1.9L4 15.8V18h2.5v-1.8h1.8v-1.8l1.6-1.6c.8.5 1.7.7 2.6.7a3.5 3.5 0 0 0 0-5Z",
  logout: "M8 3.5H5A1.5 1.5 0 0 0 3.5 5v10A1.5 1.5 0 0 0 5 16.5h3M12 6.5L16.5 10 12 13.5M7 10h9.5",
  search: "M9 15a6 6 0 1 0 0-12 6 6 0 0 0 0 12ZM13.5 13.5 17 17",
  close: "M5 5l10 10M15 5 5 15",
  folder: "M3 5.5A1.5 1.5 0 0 1 4.5 4H8l1.5 2h6A1.5 1.5 0 0 1 17 7.5v8a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 3 15.5v-10Z",
  note: "M5 3.5A1.5 1.5 0 0 1 6.5 2H12l3.5 3.5V16.5A1.5 1.5 0 0 1 14 18H6.5A1.5 1.5 0 0 1 5 16.5v-13ZM12 2v3.5h3.5",
  chevron: "M7.5 5.5 12.5 10l-5 4.5",
  pin: "M7 3.5h6l-.8 4.5 2.3 2.5v1.5H5.5v-1.5L7.8 8 7 3.5ZM10 12v5",
  copy: "M7.5 6.5A1.5 1.5 0 0 1 9 5h6.5A1.5 1.5 0 0 1 17 6.5v8a1.5 1.5 0 0 1-1.5 1.5H9A1.5 1.5 0 0 1 7.5 14.5v-8ZM5 13.5H4.5A1.5 1.5 0 0 1 3 12V4.5A1.5 1.5 0 0 1 4.5 3H12a1.5 1.5 0 0 1 1.5 1.5V5",
  check: "M4.5 10.5 8 14l7.5-8",
  warn: "M10 3.5 17.5 16.5h-15L10 3.5ZM10 8v4M10 14.2h.01",
  offline: "M3.5 4.5l13 13M6.5 8.5a6.5 6.5 0 0 1 8.5-1M8.5 12a3.5 3.5 0 0 1 4.2-.4M10 15.5h.01",
  more: "M4.5 10a1.2 1.2 0 1 1 0 .01M10 10a1.2 1.2 0 1 1 0 .01M15.5 10a1.2 1.2 0 1 1 0 .01",
  command: "M6.5 6.5a2 2 0 1 1 2-2v11a2 2 0 1 1-2-2h7a2 2 0 1 1-2 2v-11a2 2 0 1 1 2 2h-7Z",
  keyboard: "M3 6a1.5 1.5 0 0 1 1.5-1.5h11A1.5 1.5 0 0 1 17 6v8a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 3 14V6Zm3 2.5h1m2.5 0h1m2.5 0h1M6 11h1m2.5 0h1m2.5 0h1M6.5 13.5h7",
  collapseAll: "M6 7l4-3 4 3M6 13l4 3 4-3",
  sun: "M10 3.5v1.5M10 15v1.5M3.5 10H5M15 10h1.5M5.4 5.4l1.1 1.1M13.5 13.5l1.1 1.1M14.6 5.4l-1.1 1.1M6.5 13.5l-1.1 1.1M13 10a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z",
  moon: "M15.8 12.2A6 6 0 0 1 7.8 4.2a6 6 0 1 0 8 8Z",
  bold: "M6 4h5a3 3 0 0 1 0 6H6V4ZM6 10h6a3 3 0 0 1 0 6H6v-6Z",
  italic: "M12 4H9M11 16H8M11.5 4l-3 12",
  strike: "M14 5.5C13 4.5 11.5 4 10 4c-2 0-3.5 1-3.5 2.6M6 14.5c1 1 2.5 1.5 4 1.5 2.2 0 3.8-1 3.8-2.8M3.5 10h13",
  heading: "M5 4v12M15 4v12M5 10h10",
  bullet: "M8 5h8M8 10h8M8 15h8M4 5h.01M4 10h.01M4 15h.01",
  ordered: "M9 5h7M9 10h7M9 15h7M3.5 4H5v3M3.5 12.5H5.5L3.5 15.5H5.5",
  task: "M3.5 5l1.5 1.5L8 3.5M3.5 13.5h4v4h-4v-4ZM11 5h5.5M11 10h5.5M11 15.5h5.5",
  quote: "M4 4v12M8 6h8M8 10h8M8 14h5",
  code: "M7 6 3 10l4 4M13 6l4 4-4 4",
  codeblock: "M4.5 3.5h11A1.5 1.5 0 0 1 17 5v10a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 3 15V5a1.5 1.5 0 0 1 1.5-1.5ZM8.5 7.5 6 10l2.5 2.5M11.5 7.5 14 10l-2.5 2.5",
  link: "M8.5 11.5l3-3M9 6l1.5-1.5a3.5 3.5 0 0 1 5 5L14 11M11 14l-1.5 1.5a3.5 3.5 0 0 1-5-5L6 9",
  table: "M4.5 3.5h11A1.5 1.5 0 0 1 17 5v10a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 3 15V5a1.5 1.5 0 0 1 1.5-1.5ZM3 8h14M3 12.5h14M10 8v8.5",
  rule: "M3.5 10h13",
  monitor: "M3.5 5A1.5 1.5 0 0 1 5 3.5h10A1.5 1.5 0 0 1 16.5 5v6.5A1.5 1.5 0 0 1 15 13H5a1.5 1.5 0 0 1-1.5-1.5V5ZM7 16.5h6M10 13v3.5",
  eye: "M2.5 10s2.7-5.5 7.5-5.5 7.5 5.5 7.5 5.5-2.7 5.5-7.5 5.5S2.5 10 2.5 10ZM12 10a2 2 0 1 1-4 0 2 2 0 0 1 4 0Z",
  typewriter: "M4 7.5h12M4 12.5h12M2.5 10h1M16.5 10h1M7 10h6",
  settings:
    "M10 12.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5ZM16.2 12a1.3 1.3 0 0 0 .26 1.43l.05.05a1.6 1.6 0 1 1-2.26 2.26l-.05-.05a1.3 1.3 0 0 0-1.43-.26 1.3 1.3 0 0 0-.78 1.19v.14a1.6 1.6 0 1 1-3.2 0v-.07a1.3 1.3 0 0 0-.85-1.19 1.3 1.3 0 0 0-1.43.26l-.05.05a1.6 1.6 0 1 1-2.26-2.26l.05-.05a1.3 1.3 0 0 0 .26-1.43 1.3 1.3 0 0 0-1.19-.78H3.1a1.6 1.6 0 1 1 0-3.2h.07a1.3 1.3 0 0 0 1.19-.85 1.3 1.3 0 0 0-.26-1.43l-.05-.05a1.6 1.6 0 1 1 2.26-2.26l.05.05a1.3 1.3 0 0 0 1.43.26h.06a1.3 1.3 0 0 0 .78-1.19V3.1a1.6 1.6 0 1 1 3.2 0v.07a1.3 1.3 0 0 0 .78 1.19 1.3 1.3 0 0 0 1.43-.26l.05-.05a1.6 1.6 0 1 1 2.26 2.26l-.05.05a1.3 1.3 0 0 0-.26 1.43v.06a1.3 1.3 0 0 0 1.19.78h.14a1.6 1.6 0 1 1 0 3.2h-.07a1.3 1.3 0 0 0-1.19.78Z",
} as const;

export type IconName = keyof typeof PATHS | "brand";

function brandSvg(className: string): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", "0 0 128 128");
  svg.setAttribute("width", "16");
  svg.setAttribute("height", "16");
  svg.setAttribute("fill", "none");
  svg.setAttribute("aria-hidden", "true");
  svg.classList.add(...className.split(" ").filter(Boolean));

  const rect = document.createElementNS(SVG_NS, "rect");
  rect.setAttribute("width", "128");
  rect.setAttribute("height", "128");
  rect.setAttribute("rx", "28");
  rect.setAttribute("fill", "#141821");

  const flapL = document.createElementNS(SVG_NS, "polygon");
  flapL.setAttribute("points", "22,38 33,27 45,35 40,48");
  flapL.setAttribute("fill", "#FFFFFF");

  const flapR = document.createElementNS(SVG_NS, "polygon");
  flapR.setAttribute("points", "106,38 95,27 83,35 88,48");
  flapR.setAttribute("fill", "#FFFFFF");

  const body = document.createElementNS(SVG_NS, "polygon");
  body.setAttribute("points", "20,42 44,56 64,81 84,56 108,42 108,101 89,101 89,77 64,104 39,77 39,101 20,101");
  body.setAttribute("fill", "#FFFFFF");

  const nib = document.createElementNS(SVG_NS, "polygon");
  nib.setAttribute("points", "54,22 74,22 83,55 64,77 45,55");
  nib.setAttribute("fill", "#2563EB");

  const hole = document.createElementNS(SVG_NS, "circle");
  hole.setAttribute("cx", "64");
  hole.setAttribute("cy", "49");
  hole.setAttribute("r", "5.5");
  hole.setAttribute("fill", "#FFFFFF");

  const slit = document.createElementNS(SVG_NS, "path");
  slit.setAttribute("d", "M62 53h4v22l-2 2-2-2z");
  slit.setAttribute("fill", "#FFFFFF");

  svg.append(rect, flapL, flapR, body, nib, hole, slit);
  return svg;
}

export function icon(name: IconName, className = "icon"): SVGSVGElement {
  if (name === "brand") {
    return brandSvg(className);
  }
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", "0 0 20 20");
  svg.setAttribute("width", "16");
  svg.setAttribute("height", "16");
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.6");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  svg.classList.add(...className.split(" ").filter(Boolean));
  const path = document.createElementNS(SVG_NS, "path");
  path.setAttribute("d", PATHS[name]);
  svg.append(path);
  return svg;
}
