// Agentum's look (a theme; System, Light or Dark; a font) for Agentum Notes, so the Notes window and the
// Quick Note wear what Agentum wears. The colours are Agentum's own table (looks.json, which Agentum
// Passwords and the hub's live box read too). Each computer has its own look: the hub keeps it
// (`/api/floatnote-device/look`, with the computer's name) for the other apps and browsers there, and
// it's kept here for the next start. In Agentum itself the page's <html data-theme data-scheme> says.
import LOOKS from "../../../../crates/agentum-web/style/looks.json";
import TYPE from "../../../../crates/agentum-web/style/fonts.json";

const KEY = "agentum.notes.look";
/** Set while a look picked here hasn't reached the hub (offline, not connected). */
const UNSENT = "agentum.notes.look.unsent";
const PATH = "/api/floatnote-device/look";
/** What the theme menus offer: [id, name]. */
export const THEMES = Object.entries(LOOKS).filter(([id]) => id !== "_").map(([id, look]) => [id, look.name]);
export const MODES = [["system", "System"], ["light", "Light"], ["dark", "Dark"]];
/** The fonts, "" being the look's own. */
export const FONTS = [["", "Look’s own"], ...Object.entries(TYPE).filter(([id]) => id !== "_").map(([id, f]) => [id, f.name])];
export const DEFAULT_LOOK = { theme: "glance", mode: "system", font: "" };
/** What a font is drawn in, in the menus; "" for the look's own. */
export const fontStack = (id) => (id && id !== "_" && TYPE[id]?.font) || "";

/** A look as the hub sends it, made safe: a theme there are colours for, a mode and a font. */
export function normalLook(look) {
  const theme = LOOKS[look?.theme] && look.theme !== "_" ? look.theme : DEFAULT_LOOK.theme;
  const mode = ["light", "dark"].includes(look?.mode) ? look.mode : "system";
  return { theme, mode, font: fontStack(look?.font) ? look.font : "" };
}

/** Light or dark: the look's own, or the device's when it follows the system. */
export function isDark(look, systemDark) {
  return look.mode === "dark" || (look.mode !== "light" && !!systemDark);
}

/** The look's colours (`bg`, `hi`, `primary`, …), `mono` and `radius`, and the picked `font` or its own. */
export function tokens(look, dark) {
  const t = LOOKS[normalLook(look).theme];
  return { ...t[dark ? "dark" : "light"], font: fontStack(look?.font) || t.font, mono: t.mono, radius: t.radius };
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

/** The hub's answer about this computer's look (`body`: the one to set); null without one. */
async function askHub(call, body) {
  const hub = await call("hub").catch(() => null);
  if (!hub?.enabled) return null;
  // An app from before each computer had its own look doesn't say where it is.
  const query = hub.machine ? { query: { machine: hub.machine, os: hub.os } } : {};
  const response = await call("hubFetch", { method: body ? "PUT" : "GET", path: PATH, ...query, ...(body ? { body } : {}), timeout: 10 }).catch(() => null);
  return response?.status === 200 && response.body ? response.body : null;
}

/** Asks the hub (through the app's bridge) which look this computer has; keeps it. None without a
    hub. A look picked here that never reached it goes there first. */
export async function fetchLook(call, storage = globalThis.localStorage) {
  if (storage?.getItem(UNSENT)) {
    return saveLook(call, savedLook(storage), storage);
  }
  const look = await askHub(call);
  // A hub from before fonts doesn't say one: the one picked here stays.
  return look && rememberLook({ font: savedLook(storage).font, ...look }, storage);
}

/** Picks this computer's look: kept here at once, and told to the hub (later, if it can't be now),
    so Agentum Passwords and the browsers on this computer follow. */
export async function saveLook(call, picked, storage = globalThis.localStorage) {
  const look = rememberLook(picked, storage);
  const sent = await askHub(call, look);
  try { if (sent) storage?.removeItem(UNSENT); else storage?.setItem(UNSENT, "1"); } catch { /* private mode */ }
  return rememberLook(look, storage);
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
  // Paperlike is drawn on Studio, so the page says "studio" there and names the look beside it.
  const theme = root?.dataset?.look || root?.dataset?.theme;
  const scheme = root?.dataset?.scheme;
  return theme ? normalLook({ theme, mode: scheme || "system", font: root.dataset.font }) : null;
}
