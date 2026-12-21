// Agentum's look (Glance, Studio or Notes; System, Light or Dark) for Agentum Notes, so the Notes window and
// the Quick Note wear what Agentum wears. The colours are Agentum's own table (looks.json, which the
// hub's live box reads too); which look is Agentum's comes from the hub (`/api/floatnote-device/look`)
// and is kept for the next start. In Agentum itself the page's <html data-theme data-scheme> says.
import LOOKS from "../../../../crates/agentum-web/style/looks.json";

const KEY = "agentum.notes.look";
export const DEFAULT_LOOK = { theme: "glance", mode: "system" };

/** A look as the hub sends it, made safe: a theme there are colours for, and a mode. */
export function normalLook(look) {
  const theme = LOOKS[look?.theme] && look.theme !== "_" ? look.theme : DEFAULT_LOOK.theme;
  const mode = ["light", "dark"].includes(look?.mode) ? look.mode : "system";
  return { theme, mode };
}

/** Light or dark: the look's own, or the device's when it follows the system. */
export function isDark(look, systemDark) {
  return look.mode === "dark" || (look.mode !== "light" && !!systemDark);
}

/** The look's colours (`bg`, `hi`, `primary`, …) and its `font`, `mono` and `radius`. */
export function tokens(look, dark) {
  const t = LOOKS[normalLook(look).theme];
  return { ...t[dark ? "dark" : "light"], font: t.font, mono: t.mono, radius: t.radius };
}

/** The same, as the Quick Note's colour names (style.css: the Circuit palette's slots). */
export function quickNoteColors(look, dark) {
  const t = tokens(look, dark);
  return {
    ground: t.bg, deep: t.sidebar, text: t.text, bright: t.hi, dim: t.base, mute: t.subdue,
    accent: t.primary, signal: t.primary, alert: t.warm, hair: t.border,
  };
}

export function savedLook(storage = globalThis.localStorage) {
  try {
    return normalLook(JSON.parse(storage?.getItem(KEY) || "null") || DEFAULT_LOOK);
  } catch {
    return { ...DEFAULT_LOOK };
  }
}

/** Keeps a look for the next start (the hub's, or one picked in Notes) and returns it cleaned. */
export function rememberLook(look, storage = globalThis.localStorage) {
  const clean = normalLook(look);
  try { storage?.setItem(KEY, JSON.stringify(clean)); } catch { /* private mode: next start asks again */ }
  return clean;
}

/** Asks the hub (through the app's bridge) which look Agentum has; keeps it. None without a hub. */
export async function fetchLook(call, storage = globalThis.localStorage) {
  const info = await call("hub").catch(() => null);
  if (!info?.enabled) return null;
  const response = await call("hubFetch", { method: "GET", path: "/api/floatnote-device/look", timeout: 10 }).catch(() => null);
  if (response?.status !== 200 || !response.body) return null;
  return rememberLook(response.body, storage);
}

/** Changes Agentum's look from Notes; the hub then updates every open Agentum page. */
export async function saveLook(call, theme, mode, storage = globalThis.localStorage) {
  const response = await call("hubFetch", { method: "PUT", path: "/api/floatnote-device/look", body: { theme, mode }, timeout: 10 }).catch(() => null);
  if (response?.status !== 200 || !response.body) return null;
  return rememberLook(response.body, storage);
}

/** The Notes window: Agentum's variables on <html>, under the names app.css and notes.css use. */
export function applyPageLook(look, dark, root = document.documentElement) {
  const t = tokens(look, dark);
  for (const [k, v] of Object.entries(t)) {
    if (k === "mono") root.style.setProperty("--font-mono", v);
    root.style.setProperty(`--${k}`, v);
  }
  root.style.setProperty("color-scheme", dark ? "dark" : "light");
  root.dataset.theme = normalLook(look).theme;
  root.dataset.scheme = dark ? "dark" : "light";
}

/** In Agentum's web app: the look the page itself wears. */
export function pageLook(root = globalThis.document?.documentElement) {
  const theme = root?.dataset?.theme;
  const scheme = root?.dataset?.scheme;
  return theme ? normalLook({ theme, mode: scheme || "system" }) : null;
}
