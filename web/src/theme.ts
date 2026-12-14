// 主題偏好管理：跟隨系統（預設）、淺色、深色；儲存於 localStorage（讀寫皆包 try/catch）。

export type ThemePref = "system" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";

const STORAGE_KEY = "mokura-theme";
const media = typeof window !== "undefined" ? window.matchMedia("(prefers-color-scheme: dark)") : null;
const listeners = new Set<(resolved: ResolvedTheme, pref: ThemePref) => void>();

export function loadThemePref(): ThemePref {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved === "light" || saved === "dark" || saved === "system") return saved;
  } catch {
    // 瀏覽器禁用儲存或隱私模式下略過
  }
  return "system";
}

function saveThemePref(pref: ThemePref): void {
  try {
    if (pref === "system") localStorage.removeItem(STORAGE_KEY);
    else localStorage.setItem(STORAGE_KEY, pref);
  } catch {
    // 寫入失敗時仍維持當次工作階段的主題切換
  }
}

export function resolveTheme(pref: ThemePref): ResolvedTheme {
  if (pref === "light" || pref === "dark") return pref;
  return media?.matches ? "dark" : "light";
}

let currentPref: ThemePref = loadThemePref();
let currentResolved: ResolvedTheme = resolveTheme(currentPref);

function applyRoot(resolved: ResolvedTheme): void {
  if (typeof document === "undefined") return;
  document.documentElement.dataset["theme"] = resolved;
  document.documentElement.style.colorScheme = resolved;
}

export function initTheme(): ResolvedTheme {
  currentPref = loadThemePref();
  currentResolved = resolveTheme(currentPref);
  applyRoot(currentResolved);
  return currentResolved;
}

export function getThemePref(): ThemePref {
  return currentPref;
}

export function getResolvedTheme(): ResolvedTheme {
  return currentResolved;
}

export function setThemePref(pref: ThemePref): void {
  currentPref = pref;
  saveThemePref(pref);
  currentResolved = resolveTheme(pref);
  applyRoot(currentResolved);
  for (const listener of listeners) listener(currentResolved, currentPref);
}

export function subscribeTheme(
  listener: (resolved: ResolvedTheme, pref: ThemePref) => void,
): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

media?.addEventListener("change", () => {
  if (currentPref !== "system") return;
  currentResolved = resolveTheme("system");
  applyRoot(currentResolved);
  for (const listener of listeners) listener(currentResolved, currentPref);
});
