// Aura in Agentum: BB Aura's lib/background.ts (MateoCerquetella/bb-plugins, plugins/aura, 8a64e13)
// fitted to Agentum's pages. The same lifecycle: a <style>, a MutationObserver that mounts BB's Capy
// layer (capy-effect.ts) on every target as it appears, and the same surface rules (a readable
// column with the wallpaper in its margins, a frosted bar under the new-thread composer). What it
// shows comes from Aura's web part (plugins/aura/src/web.rs) as `window.__agentumAura` plus an
// `agentum:aura` event: `{settings, image}`, or null when Aura is off or no image is picked.
import { CAPY_CSS, mountCapyEffect, type CapyEffect } from "./capy-effect.ts";
import type { Snapshot } from "./model.ts";

// BB: the thread's timeline panel and the New thread compose panel.
export const TARGETS = ":is(.code-main, .thread-slot:has(> .compose-home))";
export const NEW_THREAD_TARGET = ".thread-slot:has(> .compose-home)";
export function targetsFor(snapshot: Snapshot): string { return snapshot.settings.newThreadOnly ? NEW_THREAD_TARGET : TARGETS; }
export function backgroundRules(selector: string): string { return `${selector}{position:relative;isolation:isolate;}`; }

// BB's COMPOSE_LAYOUT, on Agentum's new-thread screen: the row under the composer (project, where it
// works, access) and the Recent list get a frosted surface so they read over the wallpaper.
export const COMPOSE_LAYOUT = `
${NEW_THREAD_TARGET} .compose-col > .cbox-foot {
  position:relative; z-index:0; margin-top:8px; padding:5px 9px;
  border-radius:11px;
  -webkit-backdrop-filter:blur(14px) saturate(.86);
  backdrop-filter:blur(14px) saturate(.86);
  border:1px solid color-mix(in oklab,var(--border) 74%,transparent);
  background:color-mix(in oklab,var(--bg) 94%,transparent);
  box-shadow:0 5px 18px color-mix(in oklab,var(--text) 7%,transparent);
}
html[data-scheme="dark"] ${NEW_THREAD_TARGET} .compose-col > .cbox-foot {
  border-color:color-mix(in oklab,var(--border) 48%,transparent);
  background:color-mix(in oklab,var(--bg) 46%,transparent);
  box-shadow:0 5px 18px color-mix(in oklab,var(--text) 5%,transparent);
}
${NEW_THREAD_TARGET} .home-recent {
  padding:10px 8px 8px;
  border:1px solid color-mix(in oklab,var(--border) 70%,transparent);
  border-radius:16px;
  background:color-mix(in oklab,var(--bg) 94%,transparent);
  box-shadow:0 10px 30px color-mix(in oklab,var(--text) 8%,transparent);
  -webkit-backdrop-filter:blur(16px) saturate(.88);
  backdrop-filter:blur(16px) saturate(.88);
}
`;

// BB's READING_SURFACE: the conversation's column stays solid (messages, tables, the composer) and
// the wallpaper shows in its margins. Agentum's rows are centred at up to 860px inside a padded
// .timeline, the composer at up to 900px.
export const READING_SURFACE = `
.code-main .timeline {
  --aura-col:min(892px,100%);
  background:linear-gradient(to right,
    transparent calc(50% - var(--aura-col) / 2 - 1px), var(--border) calc(50% - var(--aura-col) / 2 - 1px),
    var(--border) calc(50% - var(--aura-col) / 2), var(--bg) calc(50% - var(--aura-col) / 2),
    var(--bg) calc(50% + var(--aura-col) / 2), var(--border) calc(50% + var(--aura-col) / 2),
    var(--border) calc(50% + var(--aura-col) / 2 + 1px), transparent calc(50% + var(--aura-col) / 2 + 1px));
}
.code-main .code-composer { background-color:var(--bg); }
.code-main .timeline .md table { background-color:var(--bg); }
`;

let style: HTMLStyleElement | null = null;
let lastCss = "";
let current: Snapshot | null = null;
const effects = new Map<HTMLElement, CapyEffect>();
let pending = false;

function reconcile(): void {
  pending = false;
  for (const [element, effect] of effects) {
    if (!element.isConnected || !current?.settings.enabled || !current.image || !element.matches(targetsFor(current))) { effect.dispose(); effects.delete(element); }
  }
  if (!current?.settings.enabled || !current.image) return;
  for (const element of document.querySelectorAll<HTMLElement>(targetsFor(current))) {
    const existing = effects.get(element);
    // Agentum can reuse the same element when moving between threads: reapply its surface.
    if (existing) existing.update(current.settings, current.image);
    else effects.set(element, mountCapyEffect(element, current.settings, current.image));
  }
}

function apply(snapshot: Snapshot | null): void {
  current = snapshot;
  if (!style) {
    style = document.createElement("style");
    style.dataset.aura = "";
    document.head.append(style);
  }
  const on = snapshot?.settings.enabled && snapshot.image;
  const target = snapshot ? targetsFor(snapshot) : TARGETS;
  const css = on ? `${backgroundRules(target)}\n${CAPY_CSS}\n${COMPOSE_LAYOUT}\n${snapshot!.settings.newThreadOnly ? "" : READING_SURFACE}` : "";
  if (css !== lastCss) { style.textContent = css; lastCss = css; }
  reconcile();
}

const observer = new MutationObserver(records => {
  const relevant = records.some(record => [...record.addedNodes, ...record.removedNodes].some(node =>
    node instanceof Element && (node.matches(TARGETS) || node.querySelector(TARGETS) !== null || node.matches(".compose-home"))));
  if (relevant && !pending) { pending = true; queueMicrotask(reconcile); }
});
observer.observe(document.body, { childList: true, subtree: true });

declare global { interface Window { __agentumAura?: Snapshot | null } }
window.addEventListener("agentum:aura", event => apply((event as CustomEvent<Snapshot | null>).detail ?? null));
// The app may have spoken before this script loaded.
if (window.__agentumAura !== undefined) apply(window.__agentumAura);
