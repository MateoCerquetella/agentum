// The desktop Notes app (notes.html in the Agentum Notes app for Mac and Linux): your notes listed like Apple
// Notes, the open one in the rich editor (notes.js). The floating quick note (main.js) is the
// same app's other window. The host owns the files; everything goes through its bridge (`call`).
//
// Host events (webkit.js forwards them to `event`):
//   sync {state?, ids?}  notes changed: pulled from the hub, or written by the floating note;
//                        `state` (synced, syncing, offline, local, conflict, refused) marks the Sync button
//   new                  File › New Note on the Mac
//   shown                the window came back: list again (and see whether an update is waiting)
//
// Host commands for updates (older hosts don't answer them; the footer then stays hidden):
//   version  {running, installed}   the release this copy is, and the one on disk
//   update   {running, installed}   installs the newest release, as the hourly updater does
//   restart                          into the installed release, now
//   connect  {origin, key}           checks them against the hub, saves them, restarts connected
import { mountNoteEditor } from "./notes.js";
import { isLocked } from "./lock.js";
import { FONTS, MODES, THEMES, fontStack, normalLook } from "./look.js";
import { NOT_CONNECTED } from "./sync.js";

const icon = (path, size = 18) => `<svg viewBox="0 0 24 24" width="${size}" height="${size}" aria-hidden="true">${path}</svg>`;
const ICONS = {
  compose: icon('<path d="M12 20h8"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z"/>'),
  trash: icon('<path d="M4 7h16M10 11v6M14 11v6M6 7l1 12a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-12M9 7V4h6v3"/>'),
  back: icon('<path d="m15 18-6-6 6-6"/>'),
  float: icon('<rect x="3" y="3" width="18" height="18" rx="3"/><rect x="12" y="12" width="7" height="7" rx="1.5"/>'),
  search: icon('<circle cx="11" cy="11" r="6.5"/><path d="m20 20-4.2-4.2"/>', 14),
  recover: icon('<path d="M9 14 4 9l5-5"/><path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11"/>', 15),
  lock: icon('<rect x="5" y="10.5" width="14" height="10" rx="2.2"/><path d="M8.5 10.5V7.5a3.5 3.5 0 0 1 7 0v3"/>', 12),
  sync: icon('<path d="M20 11a8 8 0 0 0-14.3-4.9L4 8"/><path d="M4 3.5V8h4.5"/><path d="M4 13a8 8 0 0 0 14.3 4.9L20 16"/><path d="M20 20.5V16h-4.5"/>'),
  pick: icon('<circle cx="12" cy="12" r="8.5"/><path d="m8.5 12.2 2.4 2.4 4.6-5"/>'),
  theme: icon('<circle cx="12" cy="12" r="4"/><path d="M12 2.5v2.2M12 19.3v2.2M2.5 12h2.2M19.3 12h2.2M5.3 5.3l1.6 1.6M17.1 17.1l1.6 1.6M18.7 5.3l-1.6 1.6M6.9 17.1l-1.6 1.6"/>'),
};

const TEMPLATE = `
<div class="nd" data-pane="list">
  <section class="nd-list" aria-label="Notes">
    <header class="nd-head">
      <button type="button" class="nd-icon" data-act="notes" title="Back to Notes" aria-label="Back to Notes" hidden>${ICONS.back}</button>
      <div class="nd-title"><h1>Notes</h1><span class="nd-count"></span></div>
      <button type="button" class="nd-icon nd-sync" data-act="sync" title="Sync with Agentum" aria-label="Sync with Agentum">${ICONS.sync}</button>
      <button type="button" class="nd-icon" data-act="theme" title="Theme" aria-label="Change theme" aria-haspopup="menu" aria-expanded="false">${ICONS.theme}</button>
      <button type="button" class="nd-icon" data-act="pick" title="Select Notes" aria-label="Select Notes" aria-pressed="false">${ICONS.pick}</button>
      <button type="button" class="nd-icon" data-act="trash" title="Recently Deleted" aria-label="Recently Deleted">${ICONS.trash}</button>
      <button type="button" class="nd-icon nd-compose" data-act="new" title="New Note" aria-label="New Note">${ICONS.compose}</button>
    </header>
    <label class="nd-search">${ICONS.search}<input type="search" placeholder="Search" aria-label="Search notes"></label>
    <p class="nd-trash-note" hidden>Notes are kept here for 30 days, then deleted.</p>
    <div class="nd-rows" role="listbox" aria-label="Notes"></div>
    <footer class="nd-pickbar" hidden>
      <span class="nd-picked" role="status"></span>
      <button type="button" class="btn" data-act="pick-recover" hidden>Recover</button>
      <button type="button" class="btn danger" data-act="pick-delete">Delete</button>
      <button type="button" class="btn danger" data-act="pick-purge" hidden>Delete all</button>
      <button type="button" class="btn ghost" data-act="pick-done">Done</button>
    </footer>
    <footer class="nd-foot" hidden>
      <span class="nd-version"></span>
      <button type="button" class="btn ghost" data-act="update">Check for Updates</button>
    </footer>
  </section>
  <section class="nd-note" aria-label="Note">
    <header class="nd-bar">
      <button type="button" class="nd-icon nd-back" data-act="list" title="Back" aria-label="Back to the list">${ICONS.back}</button>
      <span class="nd-status" role="status"></span>
      <span class="nd-grow"></span>
      <button type="button" class="nd-icon" data-act="float" title="Float this note (the quick note window)" aria-label="Float this note">${ICONS.float}</button>
      <button type="button" class="nd-icon" data-act="delete" title="Delete note" aria-label="Delete note">${ICONS.trash}</button>
      <button type="button" class="btn danger" data-act="purge" hidden>Delete for good</button>
      <button type="button" class="btn" data-act="recover" hidden>${ICONS.recover}Recover</button>
    </header>
    <div class="nd-editor"></div>
    <div class="nd-deleted" hidden></div>
    <div class="nd-blank" hidden><p></p><button type="button" class="btn primary" data-act="new">New Note</button></div>
  </section>
  <div class="nd-theme" role="menu" aria-label="Theme" hidden>
    <div class="nd-theme-title">Theme</div>
    <div class="nd-theme-group">
      <span class="nd-theme-label">Look</span>
      ${THEMES.map(([id, name]) => `<button type="button" role="menuitemradio" data-look="${id}" aria-checked="false">${name}</button>`).join("")}
    </div>
    <div class="nd-theme-group">
      <span class="nd-theme-label">Mode</span>
      ${MODES.map(([id, name]) => `<button type="button" role="menuitemradio" data-mode="${id}" aria-checked="false">${name}</button>`).join("")}
    </div>
    <div class="nd-theme-group nd-theme-fonts">
      <span class="nd-theme-label">Font</span>
      ${FONTS.map(([id, name]) => `<button type="button" role="menuitemradio" data-font="${id}" aria-checked="false">${name}</button>`).join("")}
    </div>
  </div>
  <form class="nd-connect" aria-label="Connect to Agentum" hidden>
    <h2>Connect to Agentum</h2>
    <p>In Agentum, open <b>Plugins → Agentum Notes</b> and copy the connection code. Paste it here: your notes then sync both ways.</p>
    <input name="code" type="text" placeholder="Connection code" aria-label="Connection code" autocomplete="off" spellcheck="false">
    <p class="nd-connect-error" role="alert"></p>
    <div class="nd-connect-actions">
      <button type="button" class="btn ghost" data-act="connect-cancel">Cancel</button>
      <button type="submit" class="btn primary">Connect</button>
    </div>
  </form>
  <div class="nd-toast" role="status" hidden></div>
</div>`;

const LOOK_NAMES = Object.fromEntries(THEMES);
const MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAY_MS = 86_400_000;

/** Markdown marks off, for titles and previews. */
export function plain(text) {
  return (text || "")
    .replace(/^\s{0,3}(#{1,6}\s+|>\s?|[-*+]\s+\[[ xX]\]\s+|[-*+]\s+|\d+[.)]\s+(\[[ xX]\]\s+)?)/, "")
    .replace(/!\[[^\]]*\]\([^)]*\)/g, "")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/<\/?u>/g, "")
    .replace(/(\*\*|__|~~|==)(.+?)\1/g, "$2")
    .replace(/(^|[^*\w])[*_]([^*_\s][^*_]*?)[*_](?=[^*\w]|$)/g, "$1$2")
    .replace(/`([^`]*)`/g, "$1")
    .replace(/\\([\\`*_{}[\]()#+\-.!|~=<>])/g, "$1")
    .trim();
}

/** The first line with text, and a preview from the lines after it. */
export function describe(note) {
  // A locked note shows its title only.
  if (isLocked(note.body ?? note.md ?? "")) {
    const first = (note.body ?? note.md ?? "").split("\n").find((line) => line.trim()) || note.title || "";
    return { title: plain(first), preview: "Locked", locked: true };
  }
  const lines = (note.body ?? note.md ?? "").split("\n").map((line) => line.trim()).filter((line) => line && !/^```/.test(line));
  const title = plain((lines[0] || note.title || "").replace(/^\|\s*|\s*\|$/g, "").replace(/\s*\|\s*/g, " "));
  // Table rows aren't prose: the preview skips them, as Agentum's does.
  const preview = lines.slice(1).filter((line) => !line.startsWith("|")).map(plain).filter(Boolean).join(" ").slice(0, 140);
  return { title, preview };
}

function midnight(now = new Date()) {
  return new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
}

/** Apple Notes' date sections. */
export function section(mtime, today = midnight()) {
  const at = mtime * 1000;
  if (at >= today) return "Today";
  if (at >= today - DAY_MS) return "Yesterday";
  if (at >= today - 7 * DAY_MS) return "Previous 7 Days";
  if (at >= today - 30 * DAY_MS) return "Previous 30 Days";
  const date = new Date(at), year = new Date(today).getFullYear();
  return date.getFullYear() === year ? MONTHS[date.getMonth()] : String(date.getFullYear());
}

function when(mtime, today = midnight()) {
  const date = new Date(mtime * 1000);
  const at = date.getTime();
  if (at >= today) return date.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  if (at >= today - DAY_MS) return "Yesterday";
  if (at >= today - 6 * DAY_MS) return date.toLocaleDateString(undefined, { weekday: "long" });
  return date.toLocaleDateString(undefined, { day: "numeric", month: "numeric", year: "numeric" });
}

const escape = (text) => String(text).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);

/**
 * What Agentum's Plugins → Agentum Notes gives to copy, as {origin, key}: the connection code
 * (https://hub/#agentum-notes-key=KEY), the Terminal setup command, or the device.json. Null if not.
 */
export function parseConnectCode(text) {
  const raw = String(text || "").trim();
  if (!raw) return null;
  const keyOk = (key) => /^[A-Za-z0-9_-]{32,}$/.test(key || "");
  const originOf = (href) => {
    try {
      const url = new URL(href);
      return url.protocol === "https:" || url.protocol === "http:" ? url.origin : null;
    } catch {
      return null;
    }
  };
  // The connection code.
  const code = raw.match(/^(https?:\/\/[^\s#]+)#agentum-notes-key=([A-Za-z0-9_-]+)$/);
  if (code && originOf(code[1]) && keyOk(code[2])) return { origin: originOf(code[1]), key: code[2] };
  // The setup command: curl … -H 'Authorization: Bearer KEY' 'https://hub/api/floatnote-device/setup.sh?…' | sh
  const bearer = raw.match(/Bearer\s+([A-Za-z0-9_-]+)/);
  const address = raw.match(/https?:\/\/[^\s'"?]+\/api\/floatnote-device\//);
  if (bearer && address && keyOk(bearer[1]) && originOf(address[0])) return { origin: originOf(address[0]), key: bearer[1] };
  // device.json, or just its hub object.
  try {
    const json = JSON.parse(raw);
    const hub = json?.hub || json;
    if (keyOk(hub?.key) && originOf(hub?.origin)) return { origin: originOf(hub.origin), key: hub.key };
  } catch {
    // Not JSON.
  }
  return null;
}

export function mountNotesApp(root, { call, openUrl = (url) => call("openUrl", { url }), mac = /Mac/.test(navigator.platform), narrow, quietMs, maxWaitMs, getTheme, setTheme, syncNow, connect } = {}) {
  root.innerHTML = TEMPLATE;
  const app = root.querySelector(".nd");
  const $ = (selector) => app.querySelector(selector);
  const rowsEl = $(".nd-rows"), search = $(".nd-search input"), status = $(".nd-status"), toastEl = $(".nd-toast");
  const editorHost = $(".nd-editor"), deletedEl = $(".nd-deleted"), blank = $(".nd-blank");
  const themeButton = $('[data-act="theme"]'), themeMenu = $(".nd-theme"), syncButton = $('[data-act="sync"]');

  let notes = null; // [{id, title, sub, body, mtime}]
  let trash = [];
  let view = "notes"; // or "trash"
  let selected = null;
  // Picking several notes (Select Notes, Cmd/Ctrl-click, Shift-click) to delete or recover at once.
  let picking = false;
  const picked = new Set();
  let anchor = null;
  // The open note keeps its place in the list while you edit it (each save makes it the newest);
  // it moves up when you leave it, so the list doesn't jump while you work.
  let place = null; // {id, mtime}
  let created = null; // a new note, kept listed while it's still empty
  let query = "";
  let toastTimer = null;
  // Delete for good asks once more: the button says so, and its next click does it.
  let sure = null; // "purge" or "pick-purge"
  let sureTimer = null;

  editorHost.setAttribute("note", "");
  const editor = mountNoteEditor(editorHost, { call, openUrl, ...(quietMs ? { quietMs } : {}), ...(maxWaitMs ? { maxWaitMs } : {}) });
  narrow ??= () => app.clientWidth < 600;

  const closeTheme = () => {
    themeMenu.hidden = true;
    themeButton.setAttribute("aria-expanded", "false");
  };
  for (const b of themeMenu.querySelectorAll("[data-font]")) b.style.fontFamily = fontStack(b.dataset.font);
  const currentLook = () => normalLook(getTheme && getTheme());
  const markTheme = () => {
    const look = currentLook();
    for (const b of themeMenu.querySelectorAll("[data-look]")) b.setAttribute("aria-checked", String(b.dataset.look === look.theme));
    for (const b of themeMenu.querySelectorAll("[data-mode]")) b.setAttribute("aria-checked", String(b.dataset.mode === look.mode));
    for (const b of themeMenu.querySelectorAll("[data-font]")) b.setAttribute("aria-checked", String(b.dataset.font === look.font));
    themeButton.title = `Theme: ${LOOK_NAMES[look.theme]} · ${look.mode[0].toUpperCase()}${look.mode.slice(1)}`;
    themeButton.setAttribute("aria-label", themeButton.title);
  };
  const openTheme = () => {
    markTheme();
    themeMenu.hidden = false;
    themeButton.setAttribute("aria-expanded", "true");
    const at = themeButton.getBoundingClientRect();
    themeMenu.style.top = `${at.bottom + 6}px`;
    themeMenu.style.left = `${Math.max(8, Math.min(at.right - themeMenu.offsetWidth, window.innerWidth - themeMenu.offsetWidth - 8))}px`;
    themeMenu.querySelector("button")?.focus();
  };
  if (!syncNow) syncButton.hidden = true;
  if (!setTheme) themeButton.hidden = true;
  else markTheme();
  // The look also changes elsewhere (Agentum's Settings, the quick note): its name is asked for when it's about to show.
  for (const type of ["pointerenter", "focus"]) themeButton.addEventListener(type, markTheme);

  function toast(text, ms = 3200) {
    toastEl.textContent = text;
    toastEl.hidden = false;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => { toastEl.hidden = true; }, ms);
  }
  const report = (error) => toast(error?.message || String(error));

  function rows() {
    const q = query.trim().toLowerCase();
    const source = view === "trash" ? trash : (notes || []);
    return source.filter((note) => {
      // A locked note is found by its title only.
      const text = isLocked(note.body ?? "") ? note.title || describe(note).title : `${note.title}\n${note.body ?? ""}`;
      if (view === "notes" && !text.trim() && note.id !== selected && note.id !== created) return false;
      return !q || text.toLowerCase().includes(q);
    }).sort((a, b) => placed(b) - placed(a));
  }
  const placed = (note) => (place && note.id === place.id && view === "notes" ? place.mtime : note.mtime);
  /** Recently Deleted keeps a note 30 days from when it was deleted. */
  function daysLeft(note) {
    return Math.max(1, 30 - Math.floor((Date.now() / 1000 - note.mtime) / 86_400));
  }

  function render() {
    const list = rows();
    const trashView = view === "trash";
    $(".nd-title h1").textContent = query.trim() ? "Search" : trashView ? "Recently Deleted" : "Notes";
    $(".nd-count").textContent = `${list.length} ${list.length === 1 ? "note" : "notes"}`;
    $('[data-act="notes"]').hidden = !trashView;
    $('[data-act="trash"]').hidden = trashView;
    $('.nd-head [data-act="new"]').hidden = trashView;
    $('[data-act="trash"]').title = `Recently Deleted (${trash.length})`;
    $(".nd-trash-note").hidden = !trashView;
    if (notes === null) {
      rowsEl.innerHTML = `<div class="nd-empty">Loading notes…</div>`;
    } else if (!list.length) {
      rowsEl.innerHTML = `<div class="nd-empty">${query.trim() ? "No notes match your search." : trashView ? "Nothing deleted recently." : "No notes yet."}</div>`;
    } else {
      const today = midnight();
      let last = "";
      // Redrawing the rows must not scroll the list back to the top.
      const top = rowsEl.scrollTop;
      rowsEl.innerHTML = list.map((note) => {
        const at = placed(note);
        const head = section(at, today);
        const { title, preview, locked } = describe(note);
        const on = picking ? picked.has(note.id) : note.id === selected;
        const left = trashView ? daysLeft(note) : 0;
        const date = trashView ? `${left} ${left === 1 ? "day" : "days"}` : when(at, today);
        const out = `${head !== last ? `<h3 class="nd-sec">${escape(head)}</h3>` : ""}
          <button type="button" role="option" class="nd-row" data-id="${escape(note.id)}" aria-selected="${on}">
            ${picking ? `<span class="nd-check" aria-hidden="true"></span>` : ""}
            <span class="nd-row-title">${locked ? `<span class="nd-row-lock">${ICONS.lock}</span>` : ""}${escape(title || "New Note")}</span>
            <span class="nd-row-sub"><span class="nd-row-date"${trashView ? ` title="Deleted for good in ${escape(date)}"` : ""}>${escape(date)}</span><span class="nd-row-preview">${escape(preview || "No additional text")}</span></span>
          </button>`;
        last = head;
        return out;
      }).join("");
      rowsEl.scrollTop = top;
    }
    rowsEl.classList.toggle("picking", picking);
    $('[data-act="pick"]').setAttribute("aria-pressed", String(picking));
    $(".nd-pickbar").hidden = !picking;
    if (picking) {
      const n = picked.size;
      $(".nd-picked").textContent = n ? `${n} selected` : "Select notes";
      const del = $('[data-act="pick-delete"]'), rec = $('[data-act="pick-recover"]'), purge = $('[data-act="pick-purge"]');
      del.hidden = trashView;
      purge.hidden = !trashView;
      // The question takes Recover's room: the list is narrow.
      rec.hidden = !trashView || sure === "pick-purge";
      // Nothing picked: all of them (the ones the search shows).
      const all = n || list.length;
      purge.disabled = !all;
      purge.textContent = sure === "pick-purge" ? `Really delete ${all}?` : n ? `Delete ${n}` : "Delete all";
      purge.title = "Delete for good";
      del.disabled = rec.disabled = !n;
      del.textContent = n > 1 ? `Delete ${n}` : "Delete";
      rec.textContent = n > 1 ? `Recover ${n}` : "Recover";
    }
    const open = !picking && selected && (trashView ? trash : notes || []).find((note) => note.id === selected);
    const editing = !picking && !trashView && !!selected;
    editorHost.hidden = !editing;
    $('[data-act="float"]').hidden = !editing;
    $('[data-act="delete"]').hidden = !editing;
    status.hidden = !editing;
    $('[data-act="recover"]').hidden = $('[data-act="purge"]').hidden = !(trashView && open);
    $('[data-act="purge"]').textContent = sure === "purge" ? "Really delete it?" : "Delete for good";
    deletedEl.hidden = !(trashView && open);
    if (trashView && open) {
      const { title, locked } = describe(open);
      const body = locked ? "This note is locked. Recover it to open it." : (open.body || "").split("\n").slice(1).join("\n").trim();
      const left = daysLeft(open);
      deletedEl.innerHTML = `<p class="nd-deleted-head">Deleted ${escape(when(open.mtime).toLowerCase())}. Recover it to edit it. It's deleted for good in ${left} ${left === 1 ? "day" : "days"}.</p>
        <h2>${escape(title || "New Note")}</h2><div class="nd-deleted-body">${escape(body)}</div>`;
    }
    blank.hidden = !!open || editing;
    blank.querySelector("p").textContent = picking
      ? (picked.size ? `${picked.size} ${picked.size === 1 ? "note" : "notes"} selected` : "Select the notes to delete")
      : trashView ? "Pick a note to see it, or recover it." : (notes || []).some((note) => (note.body || "").trim()) ? "No note selected" : "No notes yet";
    blank.querySelector("button").hidden = trashView || picking;
  }

  function setPane(pane) { app.dataset.pane = pane; }

  const SYNC_TITLES = {
    synced: "Synced with Agentum", syncing: "Syncing with Agentum…", offline: "Can't reach Agentum: edits wait here",
    local: "Not connected to Agentum", conflict: "Synced; a note changed on both sides was kept as a copy",
  };
  /** "“Server log” is too big to sync and stays on this computer", for the notes the hub won't take. */
  function stuck(refused) {
    const names = refused.map(({ id }) => {
      const note = (notes || []).find((n) => n.id === id);
      return `“${(note && describe(note).title) || "New Note"}”`;
    });
    if (names.length === 1) return `${names[0]} is too big to sync and stays on this computer`;
    return `${names.slice(0, 2).join(", ")}${names.length > 2 ? ` and ${names.length - 2} more` : ""} are too big to sync and stay on this computer`;
  }
  function markSync(state, refused = []) {
    const title = state === "refused" && refused.length ? `${stuck(refused)}. The others are synced` : SYNC_TITLES[state];
    if (!title) return;
    syncButton.dataset.state = state;
    syncButton.title = `${title} · Sync now`;
  }

  // --- updates: the footer under the list ---------------------------------------------------------
  const foot = $(".nd-foot"), versionEl = $(".nd-version"), updateButton = $('[data-act="update"]');
  let release = null; // {running, installed}, once the host says
  const waiting = () => !!(release?.installed && release.installed !== release.running);
  function markVersion() {
    foot.hidden = !release;
    if (!release) return;
    versionEl.textContent = waiting() ? `${release.installed} ready` : release.running || "Agentum Notes";
    versionEl.title = waiting() ? `Agentum Notes ${release.installed} is installed; this is ${release.running || "an older copy"}` : `Agentum Notes ${release.running}`;
    updateButton.textContent = waiting() ? "Restart to Update" : "Check for Updates";
    updateButton.classList.toggle("primary", waiting());
    updateButton.classList.toggle("ghost", !waiting());
  }
  const isRelease = (value) => !!value && typeof value === "object" && typeof value.installed === "string";
  async function readVersion() {
    const value = await call("version").catch(() => null);
    release = isRelease(value) ? value : null;
    markVersion();
  }
  /** Check for Updates: install the newest release now; Restart to Update: switch to it. */
  async function update() {
    if (updateButton.disabled) return;
    updateButton.disabled = true;
    try {
      if (waiting()) {
        updateButton.textContent = "Restarting…";
        await editor.flush();
        await call("restart");
        return;
      }
      updateButton.textContent = "Updating…";
      const value = await call("update");
      if (isRelease(value)) release = value;
      toast(waiting() ? `${release.installed} is installed. Restart to use it.` : `Agentum Notes is up to date (${release?.running || "newest"}).`);
    } catch (error) {
      toast(`Couldn't update. ${error?.message || error}`, 8000);
    } finally {
      updateButton.disabled = false;
      markVersion();
    }
  }

  // --- connecting to Agentum, from here (no Terminal) ---------------------------------------------
  const connectForm = $(".nd-connect"), connectInput = connectForm.elements.namedItem("code");
  const connectError = $(".nd-connect-error"), connectSubmit = connectForm.querySelector('[type="submit"]');
  function openConnect(message = "") {
    if (!connect) return false;
    closeTheme();
    connectForm.hidden = false;
    connectError.textContent = message;
    connectInput.value = "";
    connectInput.focus();
    return true;
  }
  const closeConnect = () => { connectForm.hidden = true; };
  connectForm.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (connectSubmit.disabled) return;
    const parsed = parseConnectCode(connectInput.value);
    if (!parsed) {
      connectError.textContent = "That isn't a connection code. Copy it from Agentum: Plugins → Agentum Notes.";
      connectInput.select();
      return;
    }
    if (!parsed.origin.startsWith("https://")) {
      connectError.textContent = "Agentum Notes syncs over HTTPS only: copy the code from Agentum's https:// address.";
      return;
    }
    connectSubmit.disabled = true;
    connectSubmit.textContent = "Connecting…";
    connectError.textContent = "";
    try {
      await editor.flush().catch(() => {});
      await connect(parsed);
      closeConnect();
      markSync("syncing");
      toast(`Connected to ${new URL(parsed.origin).host}. Agentum Notes restarts and syncs now.`, 8000);
    } catch (error) {
      connectError.textContent = error?.message || String(error);
    } finally {
      connectSubmit.disabled = false;
      connectSubmit.textContent = "Connect";
    }
  });

  /** The Sync button: every note both ways and this computer's theme, now; says why when it can't. */
  async function syncAll() {
    if (syncButton.disabled) return;
    // Not connected yet: connect here instead.
    if (syncButton.dataset.state === "local" && openConnect()) return;
    syncButton.disabled = true;
    syncButton.classList.add("busy");
    try {
      await editor.flush().catch(() => {});
      const { ids = [], conflicts = 0, refused = [] } = (await syncNow()) || {};
      await load();
      const changed = ids.length ? `${ids.length} ${ids.length === 1 ? "note" : "notes"} updated` : "everything was up to date";
      const left = refused.length ? ` ${stuck(refused)}.` : "";
      toast(`Synced notes and theme: ${changed}${conflicts ? `, ${conflicts} kept as a copy` : ""}.${left}`, left ? 8000 : undefined);
    } catch (error) {
      if ((error?.message || "") === NOT_CONNECTED && openConnect()) return;
      toast(`Couldn't sync. ${error?.message || error}`, 8000);
    } finally {
      syncButton.disabled = false;
      syncButton.classList.remove("busy");
    }
  }

  /** Open a note in the editor (it saves the one before). */
  function select(id, { pane = true } = {}) {
    if (id !== place?.id) {
      const note = id && (notes || []).find((n) => n.id === id);
      place = id ? { id, mtime: note?.mtime ?? Date.now() / 1000 } : null;
    }
    selected = id;
    if (view === "notes") {
      editorHost.setAttribute("note", id || "");
      editor.attribute("note", id || "");
    }
    if (pane && id) setPane("note");
    render();
  }

  async function load() {
    try {
      const [listed, deleted] = await Promise.all([call("list"), call("deleted").catch(() => trash)]);
      notes = listed;
      trash = deleted;
      if (created && notes.some((note) => note.id === created && (note.body || "").trim())) created = null;
    } catch (error) {
      report(error);
      return;
    }
    if (view === "notes") {
      const open = selected && notes.find((note) => note.id === selected);
      if (!open && selected !== created) select(narrow() ? null : rows()[0]?.id ?? null, { pane: false });
      // The open note changed elsewhere (the floating note, another computer): the editor takes it
      // unless you're typing in it.
      else if (open) editor.attribute("mtime", String(open.mtime));
    }
    render();
  }

  async function newNote() {
    try {
      if (view === "trash") { view = "notes"; }
      query = "";
      search.value = "";
      const id = await call("create");
      created = id;
      notes = [{ id, title: "", sub: "", body: "", mtime: Date.now() / 1000 }, ...(notes || [])];
      select(id);
      editor.focus();
    } catch (error) {
      report(error);
    }
  }

  async function deleteNote() {
    const id = selected;
    if (!id) return;
    const list = rows();
    const at = list.findIndex((note) => note.id === id);
    const next = list.filter((note) => note.id !== id)[Math.min(at, list.length - 2)]?.id ?? null;
    try {
      await editor.trash();
      notes = (notes || []).filter((note) => note.id !== id);
      selected = null;
      select(narrow() ? null : next, { pane: false });
      if (narrow()) setPane("list");
      toast("Moved to Recently Deleted");
      load();
    } catch (error) {
      report(error);
    }
  }

  // --- several notes at once --------------------------------------------------------------------
  function startPicking() {
    if (picking) return;
    picking = true;
    picked.clear();
    if (selected) picked.add(selected);
    anchor = selected;
    render();
  }
  function stopPicking() {
    if (!picking) return;
    picking = false;
    picked.clear();
    // Back to the open note, or the first one.
    if (view === "notes") select(selected && (notes || []).some((n) => n.id === selected) ? selected : narrow() ? null : rows()[0]?.id ?? null, { pane: false });
    else render();
  }
  /** A row clicked while picking: toggle it, or with Shift everything from the last one to it. */
  function pickRow(id, { range = false } = {}) {
    const list = rows().map((n) => n.id);
    if (range && anchor && list.includes(anchor)) {
      const [a, b] = [list.indexOf(anchor), list.indexOf(id)].sort((x, y) => x - y);
      for (const each of list.slice(a, b + 1)) picked.add(each);
    } else if (picked.has(id)) picked.delete(id);
    else picked.add(id);
    anchor = id;
    render();
  }
  /** Delete the picked notes: they go to Recently Deleted for 30 days. */
  async function deletePicked() {
    const ids = [...picked].filter((id) => (notes || []).some((n) => n.id === id));
    if (!ids.length) return;
    let failed = 0;
    if (selected && ids.includes(selected)) {
      // The open one goes through the editor, so a pending save can't bring it back.
      try { await editor.trash(); } catch { failed++; }
    }
    for (const id of ids) {
      if (id === selected) continue;
      const note = (notes || []).find((n) => n.id === id);
      try { await call("delete", { id, ...(note?.mtime ? { mtime: note.mtime } : {}) }); } catch { failed++; }
    }
    const done = ids.length - failed;
    if (ids.includes(selected)) selected = null;
    picking = false;
    picked.clear();
    await load();
    if (!selected) select(narrow() ? null : rows()[0]?.id ?? null, { pane: false });
    setPane("list");
    toast(failed
      ? `Moved ${done} of ${ids.length} notes to Recently Deleted; ${failed} changed elsewhere and stayed.`
      : `Moved ${done} ${done === 1 ? "note" : "notes"} to Recently Deleted (kept 30 days).`);
  }
  async function recoverPicked() {
    const ids = [...picked];
    let failed = 0;
    for (const id of ids) {
      try { await call("restore", { id }); } catch { failed++; }
    }
    picking = false;
    picked.clear();
    await load();
    toast(failed ? `Recovered ${ids.length - failed} of ${ids.length} notes.` : `Recovered ${ids.length} ${ids.length === 1 ? "note" : "notes"}.`);
  }

  function unsure() {
    clearTimeout(sureTimer);
    sure = null;
  }
  /** Delete for good: the open note in Recently Deleted, or the picked ones (all, with none
   *  picked). The first click only asks. */
  async function purge(act) {
    if (sure !== act) {
      unsure();
      sure = act;
      sureTimer = setTimeout(() => { sure = null; render(); }, 5000);
      render();
      return;
    }
    unsure();
    const ids = act === "purge" ? [selected] : picked.size ? [...picked] : rows().map((n) => n.id);
    let failed = 0;
    for (const id of ids) {
      try { await call("purge", { id }); } catch { failed++; }
    }
    if (ids.includes(selected)) selected = null;
    picking = false;
    picked.clear();
    await load();
    setPane("list");
    const done = ids.length - failed;
    toast(failed ? `Deleted ${done} of ${ids.length} notes for good.` : `Deleted ${done} ${done === 1 ? "note" : "notes"} for good.`);
  }

  async function recover() {
    try {
      const id = await call("restore", { id: selected });
      view = "notes";
      selected = null;
      await load();
      select(id);
      toast("Note recovered");
    } catch (error) {
      report(error);
    }
  }

  async function float() {
    if (!selected) return;
    try {
      await editor.flush();
      await call("float", { id: selected });
    } catch (error) {
      report(error);
    }
  }

  function showView(next) {
    view = next;
    query = "";
    search.value = "";
    if (next === "trash") {
      editorHost.setAttribute("note", "");
      editor.attribute("note", "");
      selected = null;
    } else {
      selected = null;
      select(narrow() ? null : rows()[0]?.id ?? null, { pane: false });
    }
    setPane("list");
    render();
  }

  app.addEventListener("click", (event) => {
    const themeOpt = event.target.closest(".nd-theme button");
    if (themeOpt) {
      const look = currentLook();
      const { look: theme = look.theme, mode = look.mode, font = look.font } = themeOpt.dataset;
      closeTheme();
      Promise.resolve(setTheme({ theme, mode, font }))
        .then((ok) => { if (ok === false) toast("Couldn't change the theme."); else markTheme(); })
        .catch(() => toast("Couldn't change the theme."));
      return;
    }
    const row = event.target.closest(".nd-row");
    if (sure && !event.target.closest(`[data-act="${sure}"]`)) { unsure(); render(); }
    if (row) {
      const id = row.dataset.id;
      const toggle = event.metaKey || event.ctrlKey, range = event.shiftKey;
      if ((toggle || range) && !picking) {
        startPicking();
        if (!range) anchor = null;
      }
      if (picking) { pickRow(id, { range }); return; }
      if (view === "trash") { selected = id; setPane("note"); render(); }
      else select(id);
      return;
    }
    const act = event.target.closest("[data-act]")?.dataset.act;
    if (act === "sync") syncAll();
    else if (act === "update") update();
    else if (act === "connect-cancel") closeConnect();
    else if (act === "pick") { if (picking) stopPicking(); else startPicking(); }
    else if (act === "pick-done") stopPicking();
    else if (act === "pick-delete") deletePicked().catch(report);
    else if (act === "pick-recover") recoverPicked().catch(report);
    else if (act === "purge" || act === "pick-purge") purge(act).catch(report);
    else if (act === "theme") { if (themeMenu.hidden) openTheme(); else closeTheme(); }
    else if (act === "new") newNote();
    else if (act === "trash") showView("trash");
    else if (act === "notes") showView("notes");
    else if (act === "list") setPane("list");
    else if (act === "delete") deleteNote();
    else if (act === "recover") recover();
    else if (act === "float") float();
  });
  document.addEventListener("mousedown", (event) => {
    if (!themeMenu.hidden && !themeMenu.contains(event.target) && !themeButton.contains(event.target)) closeTheme();
  });
  search.addEventListener("input", () => { query = search.value; render(); });
  rowsEl.addEventListener("keydown", (event) => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    const list = [...rowsEl.querySelectorAll(".nd-row")];
    const at = list.indexOf(document.activeElement);
    const next = list[Math.max(0, Math.min(list.length - 1, at + (event.key === "ArrowDown" ? 1 : -1)))];
    if (!next) return;
    event.preventDefault();
    next.focus();
    next.click();
  });
  // Cmd/Ctrl+N: a new note (on a Mac the File menu sends it, as `new`); Cmd/Ctrl+F: search.
  document.addEventListener("keydown", (event) => {
    if (picking && !event.target.closest?.("input, textarea, [contenteditable]")) {
      if (event.key === "Escape") { event.preventDefault(); stopPicking(); return; }
      if ((event.key === "Backspace" || event.key === "Delete") && picked.size && view === "notes") { event.preventDefault(); deletePicked().catch(report); return; }
      if (event.key.toLowerCase() === "a" && (event.metaKey || event.ctrlKey)) { event.preventDefault(); for (const n of rows()) picked.add(n.id); render(); return; }
    }
    if (event.key === "Escape" && !connectForm.hidden) {
      event.preventDefault();
      closeConnect();
      syncButton.focus();
      return;
    }
    if (event.key === "Escape" && !themeMenu.hidden) {
      event.preventDefault();
      closeTheme();
      themeButton.focus();
      return;
    }
    if (!(event.metaKey || event.ctrlKey) || event.altKey || event.shiftKey) return;
    const key = event.key.toLowerCase();
    if (key === "n" && !mac) { event.preventDefault(); newNote(); }
    else if (key === "f") { event.preventDefault(); setPane("list"); search.focus(); search.select(); }
    else if (key === "backspace" && selected && view === "notes" && document.activeElement?.closest(".nd-rows")) { event.preventDefault(); deleteNote(); }
  });

  editorHost.addEventListener("notestate", (event) => {
    const { state, id, mtime, md, message } = event.detail || {};
    if (state === "saving") status.textContent = "Saving…";
    else if (state === "unsaved") status.textContent = "Edited";
    else if (state === "saved") {
      status.textContent = "Saved";
      const note = (notes || []).find((n) => n.id === id);
      if (note && typeof md === "string") {
        Object.assign(note, { body: md.slice(0, 4000), title: describe({ body: md }).title });
        if (Number.isFinite(mtime)) note.mtime = mtime;
        render();
      }
    } else if (state === "error") { status.textContent = "Not saved"; toast(message || "Couldn't save this note."); }
    else if (state === "copied") toast("Also edited elsewhere: that version is kept as its own note.");
    else if (state === "removed") {
      notes = (notes || []).filter((n) => n.id !== id);
      if (created === id) created = null;
      render();
    } else if (state === "stuck") {
      if (id) { selected = id; editorHost.setAttribute("note", id); }
      toast("This note isn't saved yet. It stays open until it saves.");
      render();
    }
  });

  readVersion();
  const ready = load().then(() => { if (!narrow() && !selected) select(rows()[0]?.id ?? null, { pane: false }); });
  render();

  return {
    ready,
    event(name, data) {
      if (name === "sync") markSync(data?.state, data?.refused);
      // A sync pass reports its state often; only changed notes need a new list.
      if (name === "sync" && !data?.ids?.length) return undefined;
      if (name === "shown") readVersion();
      if (name === "sync" || name === "shown") return load();
      if (name === "new") return newNote();
      return undefined;
    },
    refresh: load,
    sync: syncAll,
    connect: openConnect,
    flush: () => editor.flush(),
  };
}
