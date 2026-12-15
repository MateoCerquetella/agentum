// The Notes app's editor: one note at a time, rich text over the same Markdown files the desktop app edits.
// It lives in the page's DOM (no shadow root) so the app's theme styles it (notes.css).
//
// In Agentum it is <agentum-note-editor note="<id>" mtime="<list mtime>"> (browser.js defines
// the element and loads this module on first use), over the hub's API; in the desktop Notes app
// (app.js) it talks to the host's bridge instead. Both answer the same commands (`call`). It saves
// once typing pauses, settles a note changed elsewhere without asking (merge.js), and reports what
// it's doing as `notestate` events:
//   saved {mtime, md after a write} | saving | unsaved | error {message} | copied {copy} |
//   removed {id} | stuck {id}
// A note can be locked (lock.js): it's encrypted here before it's written, and opens with the notes
// password, or Touch ID: the Mac app's Keychain (its `biometry`/`secretGet` commands), or in Agentum a
// passkey on this device (touch.js).
import { makeEditor } from "./editor.js";
import { NeedsClick, webTouch } from "./touch.js";
import { copyId, settle } from "./merge.js";
import { WrongPassword, isLocked, parseLock, seal, unseal, vault } from "./lock.js";
import { EditorState } from "@tiptap/pm/state";

const API = "/api/floatnotes";
const QUIET_MS = 800;
const MAX_WAIT_MS = 4000;

async function request(path, method = "GET", data, { keepalive = false } = {}) {
  const response = await fetch(path, {
    method,
    credentials: "same-origin",
    keepalive,
    ...(data === undefined ? {} : { headers: { "Content-Type": "application/json" }, body: JSON.stringify(data) }),
  });
  const payload = await response.json().catch(() => ({}));
  if (response.status === 409 && payload.note) return { conflict: payload.note };
  if (!response.ok) throw new Error(payload.error || `Notes request failed (${response.status}).`);
  return payload;
}

let touch = null;

/** The hub's notes API, as the desktop hosts' bridge commands (and Touch ID through this browser). */
export function hubCall(command, args = {}) {
  if (["biometry", "secretGet", "secretSet", "secretClear"].includes(command)) {
    touch ??= webTouch();
    return touch[command](args);
  }
  const note = `${API}/${encodeURIComponent(args.id ?? "")}`;
  const options = { keepalive: !!args.keepalive };
  switch (command) {
    case "list": return request(API);
    case "read": return request(note);
    case "create": return request(API, "POST", { md: args.md ?? "" }, options).then((made) => made.id);
    case "write": return request(note, "PUT", { md: args.md, mtime: args.mtime }, options);
    case "delete": return request(args.mtime == null ? note : `${note}?mtime=${encodeURIComponent(args.mtime)}`, "DELETE", undefined, options);
    default: return Promise.reject(new Error(`Unsupported notes command ${command}.`));
  }
}

function openInBrowser(href) {
  const url = new URL(href, location.origin);
  if (["https:", "http:", "mailto:"].includes(url.protocol)) window.open(url, "_blank", "noopener,noreferrer");
}

const icon = (path) => `<svg viewBox="0 0 24 24" aria-hidden="true">${path}</svg>`;
const ICONS = {
  check: icon('<circle cx="12" cy="12" r="8.5"/><path d="m8.5 12.2 2.4 2.4 4.6-5"/>'),
  bullets: icon('<path d="M9 6.5h11M9 12h11M9 17.5h11"/><circle cx="4.6" cy="6.5" r="1.1"/><circle cx="4.6" cy="12" r="1.1"/><circle cx="4.6" cy="17.5" r="1.1"/>'),
  numbers: icon('<path d="M10 6.5h10M10 12h10M10 17.5h10M4 5l1.5-1v5M3.8 14.2c.3-.6 2.5-.9 2.4.5-.1 1-2.4 2-2.4 3.3h2.6"/>'),
  table: icon('<rect x="3.5" y="4.5" width="17" height="15" rx="2"/><path d="M3.5 9.5h17M3.5 14.5h17M9.5 9.5v10M15 9.5v10"/>'),
  link: icon('<path d="M10 13.5a4.5 4.5 0 0 0 6.6.4l2.6-2.6a4.5 4.5 0 0 0-6.4-6.4l-1.4 1.4M14 10.5a4.5 4.5 0 0 0-6.6-.4l-2.6 2.6a4.5 4.5 0 0 0 6.4 6.4l1.4-1.4"/>'),
  marker: icon('<path d="m14.5 4.5 5 5-8.5 8.5H6v-5z"/><path d="M4 20.5h16"/>'),
  quote: icon('<path d="M6 7h4v4c0 3-1.5 5-4 6M14 7h4v4c0 3-1.5 5-4 6"/>'),
  code: icon('<path d="m9 7-5 5 5 5M15 7l5 5-5 5"/>'),
  undo: icon('<path d="M9 14 4 9l5-5"/><path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11"/>'),
  redo: icon('<path d="m15 14 5-5-5-5"/><path d="M20 9H9.5a5.5 5.5 0 0 0 0 11H13"/>'),
  lock: icon('<rect x="5" y="10.5" width="14" height="10" rx="2.2"/><path d="M8.5 10.5V7.5a3.5 3.5 0 0 1 7 0v3"/>'),
  unlocked: icon('<rect x="5" y="10.5" width="14" height="10" rx="2.2"/><path d="M8.5 10.5V7.5a3.5 3.5 0 0 1 6.8-1.2"/>'),
};

// A paragraph style replaces the block, including a list's: choosing Title on a checklist item
// makes a title, as in Apple Notes, instead of leaving the heading inside the list.
const setHeading = (e, level) => e.chain().focus().clearNodes().setHeading({ level }).run();

// The Aa menu, as in Apple Notes: paragraph styles, then lists.
const STYLES = [
  { key: "title", label: "Title", kbd: "⇧⌘T", run: (e) => setHeading(e, 1), on: (e) => e.isActive("heading", { level: 1 }) },
  { key: "heading", label: "Heading", kbd: "⇧⌘H", run: (e) => setHeading(e, 2), on: (e) => e.isActive("heading", { level: 2 }) },
  { key: "subheading", label: "Subheading", kbd: "⇧⌘J", run: (e) => setHeading(e, 3), on: (e) => e.isActive("heading", { level: 3 }) },
  { key: "body", label: "Body", kbd: "⇧⌘B", run: (e) => e.chain().focus().clearNodes().setParagraph().run(), on: (e) => e.isActive("paragraph") && !e.isActive("bulletList") && !e.isActive("orderedList") && !e.isActive("taskList") && !e.isActive("blockquote") },
  { key: "mono", label: "Monostyled", run: (e) => e.chain().focus().clearNodes().setCodeBlock().run(), on: (e) => e.isActive("codeBlock") },
  { sep: true },
  { key: "bullets", label: "• Bulleted List", kbd: "⇧⌘7", run: (e) => e.chain().focus().toggleBulletList().run(), on: (e) => e.isActive("bulletList") },
  { key: "numbers", label: "1. Numbered List", kbd: "⇧⌘9", run: (e) => e.chain().focus().toggleOrderedList().run(), on: (e) => e.isActive("orderedList") },
  { key: "checklist", label: "Checklist", kbd: "⇧⌘L", run: (e) => e.chain().focus().toggleTaskList().run(), on: (e) => e.isActive("taskList") },
  { key: "quote", label: "Block Quote", kbd: "⌘'", run: (e) => e.chain().focus().clearNodes().setBlockquote().run(), on: (e) => e.isActive("blockquote") },
];

const MARKS = [
  { key: "bold", label: "Bold", kbd: "⌘B", html: "<b>B</b>", run: (e) => e.chain().focus().toggleBold().run() },
  { key: "italic", label: "Italic", kbd: "⌘I", html: "<i>I</i>", run: (e) => e.chain().focus().toggleItalic().run() },
  { key: "underline", label: "Underline", kbd: "⌘U", html: "<u>U</u>", run: (e) => e.chain().focus().toggleUnderline().run() },
  { key: "strike", label: "Strikethrough", kbd: "⇧⌘X", html: "<s>S</s>", run: (e) => e.chain().focus().toggleStrike().run() },
];

const TABLE = [
  { key: "row-after", label: "Add row", run: (e) => e.chain().focus().addRowAfter().run() },
  { key: "col-after", label: "Add column", run: (e) => e.chain().focus().addColumnAfter().run() },
  { key: "row-del", label: "Delete row", run: (e) => e.chain().focus().deleteRow().run() },
  { key: "col-del", label: "Delete column", run: (e) => e.chain().focus().deleteColumn().run() },
  { key: "table-del", label: "Delete table", run: (e) => e.chain().focus().deleteTable().run() },
];

const btn = (cmd, title, html, extra = "") => `<button type="button" data-cmd="${cmd}" title="${title}" aria-label="${title}" ${extra}>${html}</button>`;

const TEMPLATE = `
  <div class="ne-toolbar" role="toolbar" aria-label="Formatting">
    <div class="ne-group">
      ${btn("styles", "Text styles", '<span class="ne-aa">Aa</span>', 'aria-haspopup="menu" aria-expanded="false"')}
      ${MARKS.map((m) => btn(m.key, `${m.label} (${m.kbd})`, m.html, `aria-pressed="false"`)).join("")}
    </div>
    <div class="ne-group">
      ${btn("checklist", "Checklist (⇧⌘L)", ICONS.check, `aria-pressed="false"`)}
      ${btn("bullets", "Bulleted list", ICONS.bullets, `aria-pressed="false"`)}
      ${btn("numbers", "Numbered list", ICONS.numbers, `aria-pressed="false"`)}
      ${btn("table", "Table", ICONS.table, `aria-pressed="false"`)}
      ${btn("link", "Link (⌘K)", ICONS.link, `aria-pressed="false"`)}
      ${btn("highlight", "Highlight", ICONS.marker, `aria-pressed="false"`)}
    </div>
    <div class="ne-group ne-table-tools" hidden>
      ${TABLE.map((t) => btn(t.key, t.label, t.label)).join("")}
    </div>
    <div class="ne-group ne-end">
      ${btn("undo", "Undo (⌘Z)", ICONS.undo)}
      ${btn("redo", "Redo (⇧⌘Z)", ICONS.redo)}
      ${btn("lock", "Lock note", ICONS.lock, 'aria-haspopup="menu" aria-expanded="false"')}
    </div>
    <div class="ne-menu ne-lock-menu" role="menu" hidden>
      <button type="button" role="menuitem" data-lockact="lock-now">Lock Now</button>
      <button type="button" role="menuitem" data-lockact="remove">Remove Lock</button>
    </div>
    <div class="ne-menu ne-styles-menu" role="menu" hidden>
      <div class="ne-menu-marks">${MARKS.map((m) => btn(m.key, m.label, m.html, 'role="menuitemcheckbox"')).join("")}</div>
      ${STYLES.map((s) => s.sep ? '<hr>' : `<button type="button" role="menuitemradio" data-style="${s.key}"><span class="ne-tick">✓</span><span class="ne-style-${s.key}">${s.label}</span>${s.kbd ? `<kbd>${s.kbd}</kbd>` : ""}</button>`).join("")}
    </div>
  </div>
  <form class="ne-link" hidden>
    <input type="text" inputmode="url" placeholder="Paste or type a link" aria-label="Link address" spellcheck="false" autocomplete="off">
    <button type="submit" class="btn primary">Apply</button>
    <button type="button" class="btn" data-link="remove">Remove</button>
    <button type="button" class="btn ghost" data-link="cancel">Cancel</button>
  </form>
  <div class="ne-touch-offer" role="status" hidden>
    <span></span>
    <button type="button" class="btn primary" data-touch="on"></button>
    <button type="button" class="btn ghost" data-touch="later">Not Now</button>
  </div>
  <div class="ne-scroll">
    <div class="ne-date" aria-live="off"></div>
    <div class="ne-body"></div>
  </div>
  <div class="ne-locked" hidden>
    <form class="ne-unlock" autocomplete="off">
      <div class="ne-locked-icon">${ICONS.lock}</div>
      <h2 class="ne-locked-title">This note is locked.</h2>
      <p class="ne-locked-sub"></p>
      <input type="password" name="password" placeholder="Password" aria-label="Notes password" autocomplete="current-password" spellcheck="false">
      <input type="password" name="confirm" placeholder="Verify password" aria-label="Verify password" autocomplete="new-password" spellcheck="false" hidden>
      <input type="text" name="hint" placeholder="Hint (recommended)" aria-label="Password hint" spellcheck="false" hidden>
      <label class="ne-locked-touch" hidden><input type="checkbox" name="touch" checked> <span>Use Touch ID</span></label>
      <p class="ne-locked-error" role="alert"></p>
      <div class="ne-locked-actions">
        <button type="button" class="btn ghost" data-unlock="cancel" hidden>Cancel</button>
        <button type="button" class="btn" data-unlock="touch" hidden>Use Touch ID</button>
        <button type="submit" class="btn primary">Unlock</button>
      </div>
      <button type="button" class="ne-locked-hintbtn" data-unlock="hint" hidden>Show hint</button>
      <p class="ne-locked-hint" hidden></p>
    </form>
  </div>`;

function dateLine(mtime) {
  if (!mtime) return "";
  const date = new Date(mtime * 1000);
  const day = date.toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric" });
  const time = date.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  return `${day} at ${time}`;
}

export function mountNoteEditor(host, { call = hubCall, openUrl = openInBrowser, quietMs = QUIET_MS, maxWaitMs = MAX_WAIT_MS } = {}) {
  host.innerHTML = TEMPLATE;
  host.classList.add("ne");
  const $ = (selector) => host.querySelector(selector);
  const toolbar = $(".ne-toolbar"), menu = $(".ne-styles-menu"), stylesButton = toolbar.querySelector('[data-cmd="styles"]');
  const tableTools = $(".ne-table-tools"), linkForm = $(".ne-link"), linkInput = linkForm.querySelector("input");
  const dateEl = $(".ne-date"), scroll = $(".ne-scroll");
  const lockButton = toolbar.querySelector('[data-cmd="lock"]'), lockMenu = $(".ne-lock-menu");
  const lockedPane = $(".ne-locked"), unlockForm = $(".ne-unlock");
  const field = (name) => unlockForm.elements.namedItem(name);

  // { id, mtime, locked (a locked note), meta (its lock: salt…), closed (locked and not opened yet) }
  let current = null;
  let lastSaved = "";
  let timer = null;
  let firstDirty = 0;
  let writing = null;
  let disposed = false;
  let queue = Promise.resolve();

  const editor = makeEditor($(".ne-body"), {
    placeholder: "Start typing…",
    onUpdate: () => { refreshToolbar(); dirty(); if (current?.locked) vault.touch(); },
    onSelection: () => refreshToolbar(),
  });
  editor.setEditable(false);

  function emit(state, detail = {}) {
    if (disposed && state !== "error") return;
    host.dataset.state = state;
    host.dispatchEvent(new CustomEvent("notestate", { bubbles: true, detail: { state, id: current?.id ?? null, ...detail } }));
  }
  const report = (error) => emit("error", { message: error?.message || String(error) });

  function isEmpty() {
    return editor.state.doc.textContent.trim() === "" && !/\S/.test(editor.getMarkdown());
  }

  // --- toolbar -------------------------------------------------------------------------------
  function refreshToolbar() {
    const on = {
      bold: editor.isActive("bold"), italic: editor.isActive("italic"), underline: editor.isActive("underline"), strike: editor.isActive("strike"),
      checklist: editor.isActive("taskList"), bullets: editor.isActive("bulletList"), numbers: editor.isActive("orderedList"),
      table: editor.isActive("table"), link: editor.isActive("link"), highlight: editor.isActive("highlight"),
    };
    for (const b of toolbar.querySelectorAll("button[data-cmd]")) {
      if (b.hasAttribute("aria-pressed")) b.setAttribute("aria-pressed", String(!!on[b.dataset.cmd]));
      if (b.getAttribute("role") === "menuitemcheckbox") b.setAttribute("aria-checked", String(!!on[b.dataset.cmd]));
    }
    tableTools.hidden = !on.table;
    if (!menu.hidden) {
      for (const b of menu.querySelectorAll("[data-style]")) {
        const style = STYLES.find((s) => s.key === b.dataset.style);
        b.setAttribute("aria-checked", String(!!style.on(editor)));
      }
    }
    const undo = toolbar.querySelector('[data-cmd="undo"]'), redo = toolbar.querySelector('[data-cmd="redo"]');
    undo.disabled = !!current?.closed || !editor.can().undo();
    redo.disabled = !!current?.closed || !editor.can().redo();
    const locked = !!current?.locked;
    lockButton.innerHTML = locked && !current.closed ? ICONS.unlocked : ICONS.lock;
    lockButton.title = !locked ? "Lock note" : current.closed ? "Locked" : "Locked note: open";
    lockButton.setAttribute("aria-label", lockButton.title);
    lockButton.setAttribute("aria-pressed", String(locked));
    lockButton.disabled = !current || !!current.closed;
    for (const b of toolbar.querySelectorAll(".ne-group:not(.ne-end) button")) b.disabled = !!current?.closed;
  }

  function toggleMenu(open = menu.hidden) {
    menu.hidden = !open;
    stylesButton.setAttribute("aria-expanded", String(open));
    if (open) {
      // Fixed, below the Aa button: the toolbar scrolls sideways and would clip it.
      const at = stylesButton.getBoundingClientRect();
      menu.style.top = `${at.bottom}px`;
      menu.style.left = `${Math.max(8, Math.min(at.left, window.innerWidth - 250))}px`;
      refreshToolbar();
      (menu.querySelector('[data-style][aria-checked="true"]') || menu.querySelector("[data-style]")).focus();
    }
  }

  function editLink() {
    linkInput.value = editor.getAttributes("link").href || "";
    linkForm.querySelector('[data-link="remove"]').hidden = !editor.isActive("link");
    linkForm.hidden = false;
    linkInput.focus();
    linkInput.select();
  }
  function closeLink() {
    linkForm.hidden = true;
    editor.commands.focus();
  }

  const commands = {
    styles: () => toggleMenu(),
    checklist: () => editor.chain().focus().toggleTaskList().run(),
    bullets: () => editor.chain().focus().toggleBulletList().run(),
    numbers: () => editor.chain().focus().toggleOrderedList().run(),
    table: () => editor.isActive("table") ? editor.chain().focus().deleteTable().run()
      : editor.chain().focus().insertTable({ rows: 3, cols: 3, withHeaderRow: true }).run(),
    link: editLink,
    lock: () => lockClicked(),
    highlight: () => editor.chain().focus().toggleHighlight().run(),
    undo: () => editor.chain().focus().undo().run(),
    redo: () => editor.chain().focus().redo().run(),
  };
  for (const m of MARKS) commands[m.key] = () => m.run(editor);
  for (const t of TABLE) commands[t.key] = () => t.run(editor);

  // Buttons keep the editor's selection: no focus steal on mousedown.
  toolbar.addEventListener("mousedown", (event) => {
    if (event.target.closest("button")) event.preventDefault();
  });
  toolbar.addEventListener("click", (event) => {
    const style = event.target.closest("[data-style]");
    if (style) {
      STYLES.find((s) => s.key === style.dataset.style).run(editor);
      toggleMenu(false);
      return;
    }
    const button = event.target.closest("button[data-cmd]");
    if (!button || !current || current.closed) return;
    commands[button.dataset.cmd]?.();
    if (button.dataset.cmd !== "styles" && menu.contains(button)) refreshToolbar();
  });
  menu.addEventListener("keydown", (event) => {
    const items = [...menu.querySelectorAll("button")];
    const at = items.indexOf(host.ownerDocument.activeElement);
    if (event.key === "Escape") { event.preventDefault(); toggleMenu(false); editor.commands.focus(); }
    else if (event.key === "ArrowDown") { event.preventDefault(); items[(at + 1) % items.length].focus(); }
    else if (event.key === "ArrowUp") { event.preventDefault(); items[(at - 1 + items.length) % items.length].focus(); }
  });
  host.ownerDocument.addEventListener("mousedown", closeMenuOutside);
  function closeMenuOutside(event) {
    if (!menu.hidden && !menu.contains(event.target) && event.target !== stylesButton && !stylesButton.contains(event.target)) toggleMenu(false);
  }

  linkForm.addEventListener("submit", (event) => {
    event.preventDefault();
    let url = linkInput.value.trim();
    closeLink();
    const chain = editor.chain().focus().extendMarkRange("link");
    if (!url) { chain.unsetLink().run(); return; }
    if (!/^[a-z][a-z0-9+.-]*:/i.test(url)) url = `https://${url}`;
    if (editor.state.selection.empty && !editor.isActive("link")) {
      editor.chain().focus().insertContent({ type: "text", text: url, marks: [{ type: "link", attrs: { href: url } }] }).run();
    } else chain.setLink({ href: url }).run();
  });
  linkForm.addEventListener("click", (event) => {
    const action = event.target.closest("[data-link]")?.dataset.link;
    if (action === "remove") { linkForm.hidden = true; editor.chain().focus().extendMarkRange("link").unsetLink().run(); }
    else if (action === "cancel") closeLink();
  });
  linkForm.addEventListener("keydown", (event) => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); closeLink(); } });

  // Apple Notes' shortcuts (Cmd on a Mac, Ctrl elsewhere).
  host.addEventListener("keydown", (event) => {
    if (!(event.metaKey || event.ctrlKey) || event.altKey || !current || current.closed) return;
    const key = event.key.toLowerCase();
    const style = (k) => STYLES.find((s) => s.key === k).run(editor);
    let handled = true;
    if (event.shiftKey && key === "t") style("title");
    else if (event.shiftKey && key === "h") style("heading");
    else if (event.shiftKey && key === "j") style("subheading");
    else if (event.shiftKey && key === "b") style("body");
    else if (event.shiftKey && key === "l") style("checklist");
    else if (event.shiftKey && key === "x") commands.strike();
    else if (event.shiftKey && key === "u") toggleChecked();
    else if (!event.shiftKey && key === "k") editLink();
    else if (!event.shiftKey && key === "'") style("quote");
    else handled = false;
    if (handled) { event.preventDefault(); event.stopPropagation(); }
  }, true);

  function toggleChecked() {
    const { $from } = editor.state.selection;
    for (let depth = $from.depth; depth > 0; depth--) {
      const node = $from.node(depth);
      if (node.type.name === "taskItem") {
        editor.view.dispatch(editor.state.tr.setNodeMarkup($from.before(depth), undefined, { ...node.attrs, checked: !node.attrs.checked }));
        return;
      }
    }
  }

  // Links open with Cmd/Ctrl+click, in a new tab.
  host.addEventListener("click", (event) => {
    const anchor = event.target.closest(".ne-body a[href]");
    if (!anchor || !(event.metaKey || event.ctrlKey)) return;
    event.preventDefault();
    openUrl(anchor.getAttribute("href"));
  });
  // A click below the text puts the caret at the end, like a sheet of paper.
  scroll.addEventListener("mousedown", (event) => {
    if (current && !current.closed && (event.target === scroll || event.target === dateEl.nextElementSibling)) {
      event.preventDefault();
      editor.commands.focus("end");
    }
  });

  // --- saving --------------------------------------------------------------------------------
  function dirty() {
    if (!current || current.closed) return;
    emit("unsaved");
    const now = Date.now();
    if (!timer) firstDirty = now;
    clearTimeout(timer);
    timer = setTimeout(() => {
      timer = null;
      flush().catch(report);
    }, Math.max(0, Math.min(quietMs, firstDirty + maxWaitMs - now)));
  }

  function replace(md) {
    const at = editor.state.selection.from;
    editor.commands.setContent(md, { contentType: "markdown", emitUpdate: false });
    if (editor.isFocused) editor.commands.setTextSelection(Math.min(at, editor.state.doc.content.size));
    lastSaved = editor.getMarkdown();
    refreshToolbar();
  }

  /** What goes in the file for `md`: the text, or for a locked note the text encrypted. */
  async function payloadOf(note, md, password = vault.password) {
    if (!note.locked) return md;
    // Never write a locked note's text in the clear.
    if (password === null) throw new Error("Unlock the note to save it.");
    return seal(md, password, { like: note.meta || vault.like });
  }

  async function flush({ keepalive = false, force = false } = {}) {
    clearTimeout(timer);
    timer = null;
    while (writing) await writing;
    if (!current || current.closed) return true;
    const note = current;
    const md = editor.getMarkdown();
    if (md === lastSaved && !force) {
      emit("saved");
      return true;
    }
    emit("saving");
    let written = md;
    writing = (async () => {
      let base = note.mtime;
      for (let tries = 0; tries < 4; tries++) {
        const payload = await payloadOf(note, md);
        const result = await call("write", { id: note.id, md: payload, mtime: base, keepalive });
        if (!result.conflict) {
          note.mtime = result.mtime;
          if (note.locked) note.meta = parseLock(payload)?.meta || note.meta;
          written = payload;
          if (note === current) lastSaved = md;
          return;
        }
        // Changed elsewhere since it was opened (the desktop app, another tab): settle without asking.
        const remote = result.conflict;
        const theirs = remote.md ?? "";
        const theirsLocked = isLocked(theirs);
        // Their text, opened with the notes password when it's locked (null: it can't be).
        const plain = !theirsLocked ? theirs : vault.unlocked ? await unseal(theirs, vault.password).catch(() => null) : null;
        if (plain === null) {
          // Locked elsewhere, with a password this session doesn't have: keep this text as its own
          // note (locked too, if it was) and show theirs.
          const copy = await copyId(call, note.id);
          await call("write", { id: copy, md: await payloadOf(note, md).catch(() => md) });
          emit("copied", { copy });
          if (note === current) {
            lastSaved = md;
            note.mtime = remote.mtime;
            showLocked(note, theirs);
          }
          return;
        }
        // Locked there since: so is this one from now on.
        if (theirsLocked && !note.locked) {
          note.locked = true;
          note.meta = parseLock(theirs)?.meta;
        }
        const outcome = remote.mtime === 0 ? { keep: "mine", copy: false } : settle(md, plain, true);
        if (outcome.keep === "theirs" && note === current && editor.getMarkdown() === md) {
          note.mtime = remote.mtime;
          replace(plain);
          written = theirs;
          return;
        }
        if ((outcome.copy || outcome.keep === "theirs") && plain.trim()) {
          const copy = await copyId(call, note.id);
          await call("write", { id: copy, md: theirs });
          emit("copied", { copy });
        }
        base = remote.mtime;
      }
      throw new Error("Couldn't save: this note keeps changing on another device.");
    })();
    try {
      await writing;
    } catch (error) {
      emit("error", { message: error.message });
      throw error;
    } finally {
      writing = null;
    }
    if (note !== current || note.closed) return true;
    dateEl.textContent = dateLine(note.mtime);
    if (editor.getMarkdown() !== lastSaved) return flush({ keepalive });
    // What's in the file too, so the list can show the new title and preview at once (for a
    // locked note, the locked text: lists never show what's in it).
    emit("saved", { mtime: note.mtime, md: note.locked ? written : lastSaved });
    refreshToolbar();
    return true;
  }

  /** Save the open note; an empty one is removed (as Apple Notes does). False: still unsaved. */
  async function leave() {
    if (!current) return true;
    try {
      await flush();
    } catch {
      return false;
    }
    if (current && !current.closed && isEmpty()) {
      const { id, mtime } = current;
      await call("delete", { id, mtime }).catch(() => {});
      emit("removed", { id });
    }
    return true;
  }

  async function open(id) {
    if ((current?.id ?? "") === id || disposed) return;
    const from = current?.id;
    if (!(await leave())) {
      // Unsaved (offline?): stay on it rather than lose the text.
      emit("stuck", { id: from });
      return;
    }
    current = null;
    linkForm.hidden = true;
    toggleMenu(false);
    showLockMenu(false);
    lockedPane.hidden = true;
    scroll.hidden = false;
    if (!id) {
      editor.commands.clearContent();
      editor.setEditable(false);
      dateEl.textContent = "";
      lastSaved = editor.getMarkdown();
      refreshToolbar();
      return;
    }
    let note;
    try {
      note = await call("read", { id });
    } catch (error) {
      report(error);
      return;
    }
    if (disposed || (host.getAttribute("note") || "") !== id) return;
    if (isLocked(note.md)) {
      const locked = { id, mtime: note.mtime, locked: true, meta: parseLock(note.md)?.meta, closed: true };
      current = locked;
      dateEl.textContent = dateLine(note.mtime);
      // Unlocked this session: open it straight away, as Apple Notes does.
      const plain = vault.unlocked ? await unseal(note.md, vault.password).catch(() => null) : null;
      if (disposed || current !== locked) return;
      if (plain === null) {
        showLocked(locked, note.md, { prompt: true });
        return;
      }
      showOpen(locked, plain);
      emit("saved", { mtime: note.mtime });
      return;
    }
    current = { id, mtime: note.mtime, locked: false };
    editor.setEditable(true);
    editor.commands.setContent(note.md, { contentType: "markdown", emitUpdate: false });
    editor.commands.setTextSelection(1);
    // Loading isn't typing (TipTap may still normalise the document, which reports an update).
    clearTimeout(timer);
    timer = null;
    lastSaved = editor.getMarkdown();
    dateEl.textContent = dateLine(note.mtime);
    scroll.scrollTop = 0;
    refreshToolbar();
    emit("saved", { mtime: note.mtime });
    if (!note.md.trim()) editor.commands.focus("end");
  }

  /** The list saw a newer copy of the open note: take it when nothing is typed here. */
  async function external(mtime) {
    const note = current;
    if (!note || !Number.isFinite(mtime) || Math.abs(mtime - note.mtime) < 0.000001) return;
    if (writing || editor.getMarkdown() !== lastSaved) return;
    const fresh = await call("read", { id: note.id }).catch(() => null);
    if (!fresh || note !== current || writing || editor.getMarkdown() !== lastSaved) return;
    if (isLocked(fresh.md)) {
      note.locked = true;
      note.meta = parseLock(fresh.md)?.meta;
      const plain = !note.closed && vault.unlocked ? await unseal(fresh.md, vault.password).catch(() => null) : null;
      if (note !== current || writing || editor.getMarkdown() !== lastSaved) return;
      note.mtime = fresh.mtime;
      if (plain === null) showLocked(note, fresh.md);
      else replace(plain);
    } else {
      // The lock was removed elsewhere.
      if (note.closed) showOpen(note, fresh.md);
      note.locked = false;
      note.meta = null;
      note.mtime = fresh.mtime;
      replace(fresh.md);
    }
    dateEl.textContent = dateLine(fresh.mtime);
    emit("saved", { mtime: fresh.mtime });
  }

  // --- locking -------------------------------------------------------------------------------
  let lockedMd = ""; // the locked note on screen, as it is in the file
  let mode = "unlock"; // unlock | set (the first locked note) | enter (lock one, notes locked)
  let lockOther = null; // in "enter": a locked note to check the password against

  /** Show `note` closed: its title and the password field (Touch ID on a Mac). */
  function showLocked(note, md, { prompt = false } = {}) {
    note.closed = true;
    lockedMd = md;
    clearTimeout(timer);
    timer = null;
    editor.commands.clearContent(false);
    forgetHistory();
    editor.setEditable(false);
    lastSaved = editor.getMarkdown();
    emit("saved", { mtime: note.mtime });
    showPane("unlock", parseLock(md), { prompt });
    refreshToolbar();
  }

  /** Show `note` open with its text. */
  function showOpen(note, plain) {
    note.closed = false;
    lockedPane.hidden = true;
    scroll.hidden = false;
    editor.setEditable(true);
    editor.commands.setContent(plain, { contentType: "markdown", emitUpdate: false });
    editor.commands.setTextSelection(1);
    forgetHistory();
    clearTimeout(timer);
    timer = null;
    lastSaved = editor.getMarkdown();
    scroll.scrollTop = 0;
    refreshToolbar();
    emit("saved", { mtime: note.mtime });
  }

  /** Start undo afresh: a closed note's text must not come back with Undo. */
  function forgetHistory() {
    const { doc, plugins, selection } = editor.state;
    editor.view.updateState(EditorState.create({ doc, plugins, selection }));
  }

  function showPane(next, lock = null, { prompt = false } = {}) {
    mode = next;
    scroll.hidden = true;
    lockedPane.hidden = false;
    const setting = mode === "set";
    $(".ne-locked-title").textContent = mode === "unlock" ? "This note is locked." : setting ? "Create a password for locked notes" : "Lock this note";
    $(".ne-locked-sub").textContent = mode === "unlock" ? "Enter the notes password to view locked notes."
      : setting ? "The same password locks and opens notes on every device. If you forget it, locked notes can't be opened."
      : "Enter the notes password to lock this note.";
    unlockForm.querySelector('[type="submit"]').textContent = mode === "unlock" ? "Unlock" : "Lock Note";
    field("confirm").hidden = !setting;
    field("hint").hidden = !setting;
    unlockForm.querySelector('[data-unlock="cancel"]').hidden = mode === "unlock";
    const hint = lock?.meta?.hint || "";
    const hintButton = unlockForm.querySelector('[data-unlock="hint"]'), hintText = $(".ne-locked-hint");
    hintButton.hidden = !hint;
    hintText.hidden = true;
    hintText.textContent = hint ? `Hint: ${hint}` : "";
    for (const name of ["password", "confirm", "hint"]) field(name).value = "";
    $(".ne-locked-error").textContent = "";
    refreshToolbar();
    offerTouch(prompt).catch(() => {});
    field("password").focus();
  }

  // Touch ID, where the host has it: the Mac app keeps the password in the Keychain and asks for a
  // fingerprint before giving it back.
  let biometry = null;
  async function offerTouch(prompt) {
    biometry ??= await Promise.resolve(call("biometry")).then((b) => b || {}).catch(() => ({}));
    const touch = unlockForm.querySelector('[data-unlock="touch"]');
    const label = biometry.label || "Touch ID";
    touch.textContent = `Use ${label}`;
    $(".ne-locked-touch span").textContent = `Use ${label}`;
    $(".ne-locked-touch").hidden = !biometry.available;
    touch.hidden = !(biometry.available && biometry.stored);
    if (prompt && mode === "unlock" && !touch.hidden) useTouch();
  }
  async function useTouch() {
    const note = current;
    let password;
    try {
      password = await call("secretGet", { reason: "open your locked notes" });
    } catch {
      return; // Cancelled, or no fingerprint: the password field is right there.
    }
    if (!password || note !== current) return;
    const done = await tryPassword(password, { remember: false });
    if (!done) {
      // The notes password changed since it was saved: forget it, type the new one.
      call("secretClear").catch(() => {});
      biometry = { ...biometry, stored: false };
      unlockForm.querySelector('[data-unlock="touch"]').hidden = true;
    }
  }

  /** A locked note (other than the open one) to check a typed password against, or null. */
  async function findLocked() {
    const notes = await call("list").catch(() => []);
    for (const n of notes || []) {
      if (n.id === current?.id || !isLocked(n.body ?? n.md ?? "")) continue;
      const full = await call("read", { id: n.id }).catch(() => null);
      if (full && parseLock(full.md)) return full.md;
    }
    return null;
  }

  async function tryPassword(password, { remember = true } = {}) {
    const note = current;
    const error = $(".ne-locked-error");
    error.textContent = "";
    try {
      if (mode === "unlock") {
        const plain = await unseal(lockedMd, password);
        vault.like = parseLock(lockedMd)?.meta || vault.like;
        if (vault.password !== password) await vault.open(password);
        if (note === current) showOpen(note, plain);
      } else if (mode === "enter") {
        await unseal(lockOther, password);
        vault.like = parseLock(lockOther)?.meta || vault.like;
        await vault.open(password);
        await lockCurrent();
      } else {
        if (password !== field("confirm").value) {
          error.textContent = "The passwords don't match.";
          return false;
        }
        vault.like = { hint: field("hint").value.trim() };
        await vault.open(password);
        await lockCurrent();
      }
    } catch (failure) {
      error.textContent = failure instanceof WrongPassword ? failure.message : failure?.message || String(failure);
      field("password").select();
      return false;
    }
    if (remember && biometry?.available && field("touch").checked) rememberTouch(password);
    return true;
  }

  // Keeping the password for Touch ID. A browser only shows its prompt after a click, and the
  // password check before it can outlast that click: then a bar above the note finishes it.
  const touchOffer = $(".ne-touch-offer");
  let offeredPassword = "";
  function rememberTouch(password) {
    touchOffer.hidden = true;
    return Promise.resolve(call("secretSet", { password })).then(() => {
      biometry = { ...biometry, stored: true };
      offeredPassword = "";
    }, (error) => {
      const label = biometry?.label || "Touch ID";
      offeredPassword = password;
      touchOffer.querySelector("span").textContent = error instanceof NeedsClick || error?.name === "NeedsClick"
        ? `Open locked notes with ${label} next time?`
        : `${label} didn't turn on: ${error?.message || error}`;
      touchOffer.querySelector('[data-touch="on"]').textContent = `Turn On ${label}`;
      // A cancelled prompt (NotAllowedError) is a "not now", not something to offer again.
      touchOffer.hidden = error?.name === "NotAllowedError";
    });
  }
  touchOffer.addEventListener("click", (event) => {
    const action = event.target.closest("[data-touch]")?.dataset.touch;
    if (action === "on" && offeredPassword) rememberTouch(offeredPassword);
    else if (action === "later") { touchOffer.hidden = true; offeredPassword = ""; }
  });

  unlockForm.addEventListener("submit", (event) => {
    event.preventDefault();
    const password = field("password").value;
    if (!password) {
      field("password").focus();
      return;
    }
    tryPassword(password).catch(report);
  });
  unlockForm.addEventListener("click", (event) => {
    const action = event.target.closest("[data-unlock]")?.dataset.unlock;
    if (action === "touch") useTouch().catch(report);
    else if (action === "hint") { event.target.hidden = true; $(".ne-locked-hint").hidden = false; }
    else if (action === "cancel") {
      lockedPane.hidden = true;
      scroll.hidden = false;
      refreshToolbar();
      editor.commands.focus();
    }
  });
  unlockForm.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && mode !== "unlock") unlockForm.querySelector('[data-unlock="cancel"]').click();
  });

  /** Lock the open note with the session's password, and save it locked. */
  async function lockCurrent() {
    const note = current;
    if (!note || note.locked || !vault.unlocked) return;
    note.locked = true;
    note.meta = vault.like?.salt ? vault.like : null;
    lockedPane.hidden = true;
    scroll.hidden = false;
    editor.setEditable(true);
    await flush({ force: true });
    if (note.meta?.salt) vault.like = note.meta;
    refreshToolbar();
  }

  async function lockClicked() {
    if (!current || current.closed) return;
    if (current.locked) {
      showLockMenu(lockMenu.hidden);
      return;
    }
    if (vault.unlocked) {
      await lockCurrent();
      return;
    }
    // The notes password: checked against a locked note when there is one, made up otherwise.
    lockOther = await findLocked();
    showPane(lockOther ? "enter" : "set", lockOther ? parseLock(lockOther) : null);
  }

  function showLockMenu(open) {
    lockMenu.hidden = !open;
    lockButton.setAttribute("aria-expanded", String(open));
    if (!open) return;
    const at = lockButton.getBoundingClientRect();
    lockMenu.style.top = `${at.bottom}px`;
    lockMenu.style.left = `${Math.max(8, Math.min(at.right - 200, window.innerWidth - 220))}px`;
    lockMenu.querySelector("button").focus();
  }
  lockMenu.addEventListener("mousedown", (event) => event.preventDefault());
  lockMenu.addEventListener("click", (event) => {
    const action = event.target.closest("[data-lockact]")?.dataset.lockact;
    showLockMenu(false);
    if (action === "lock-now") vault.lock().catch(report);
    else if (action === "remove") enqueue(async () => {
      if (!current?.locked || current.closed) return;
      current.locked = false;
      current.meta = null;
      await flush({ force: true });
    });
  });
  lockMenu.addEventListener("keydown", (event) => {
    if (event.key === "Escape") { event.preventDefault(); showLockMenu(false); lockButton.focus(); }
  });
  const closeLockMenu = (event) => {
    if (!lockMenu.hidden && !lockMenu.contains(event.target) && !lockButton.contains(event.target)) showLockMenu(false);
  };
  host.ownerDocument.addEventListener("mousedown", closeLockMenu);

  // Locking (Lock Now, or the vault timing out): save the open locked note first, then close it.
  // Unlocking elsewhere (another note) opens this one too.
  const offVault = vault.on(async (event) => {
    if (event === "locked") { touchOffer.hidden = true; offeredPassword = ""; }
    if (event === "locking" && current?.locked && !current.closed) {
      await queue;
      await flush().catch(() => {});
    } else if (event === "locked" && current?.locked && !current.closed) {
      const note = current;
      const fresh = await call("read", { id: note.id }).catch(() => null);
      if (note === current) showLocked(note, fresh?.md && isLocked(fresh.md) ? fresh.md : lockedMd);
    } else if (event === "unlocked" && current?.locked && current.closed) {
      const note = current;
      const plain = await unseal(lockedMd, vault.password).catch(() => null);
      if (plain !== null && note === current) showOpen(note, plain);
    }
  });

  function enqueue(work) {
    queue = queue.then(work).catch(report);
    return queue;
  }

  const onPageHide = () => { flush({ keepalive: true }).catch(() => {}); };
  const onHidden = () => { if (document.hidden) flush().catch(report); };
  window.addEventListener("pagehide", onPageHide);
  document.addEventListener("visibilitychange", onHidden);

  enqueue(() => open(host.getAttribute("note") || ""));

  return {
    attribute(name, value) {
      if (name === "note") enqueue(() => open(value || ""));
      else if (name === "mtime") enqueue(() => external(Number(value)));
    },
    flush: () => queue.then(() => flush()),
    /** Replace the whole note (an accepted Tidy) and save it. */
    setMarkdown(md) {
      return enqueue(async () => {
        if (!current || current.closed) return;
        editor.commands.setContent(md, { contentType: "markdown" });
        await flush();
      });
    },
    get markdown() { return editor.getMarkdown(); },
    /** The open note is locked (Agentum hides Tidy for it: its text stays on this device). */
    get locked() { return !!current?.locked; },
    /** Delete the open note (it goes to Recently Deleted) without saving what's pending. */
    trash() {
      return queue.then(async () => {
        if (!current) return;
        clearTimeout(timer);
        timer = null;
        while (writing) await writing.catch(() => {});
        const { id } = current;
        current = null;
        lastSaved = editor.getMarkdown();
        editor.setEditable(false);
        await call("delete", { id });
        emit("removed", { id });
      });
    },
    focus() { if (current?.closed) field("password").focus(); else editor.commands.focus("end"); },
    dispose() {
      // Leaving the page: save what's typed, or drop the note if it's still empty.
      const left = current?.closed ? null : current;
      const md = editor.getMarkdown();
      const pending = left && md !== lastSaved;
      const empty = left && isEmpty();
      const password = vault.password;
      disposed = true;
      current = null;
      clearTimeout(timer);
      if (left && (pending || empty)) {
        const keepalive = true;
        Promise.resolve(writing).catch(() => {}).then(async () => {
          if (empty) {
            await call("delete", { id: left.id, mtime: left.mtime, keepalive });
            return;
          }
          const payload = await payloadOf(left, md, password);
          const result = await call("write", { id: left.id, md: payload, mtime: left.mtime, keepalive });
          // Changed elsewhere in the meantime: keep this text as its own note rather than lose it.
          if (!result.conflict) return;
          const theirs = result.conflict.md ?? "";
          const plain = isLocked(theirs) ? (password === null ? null : await unseal(theirs, password).catch(() => null)) : theirs;
          const outcome = plain === null ? { copy: true } : settle(md, plain, true);
          if (outcome.copy) {
            const copy = await copyId(call, left.id);
            await call("write", { id: copy, md: payload, keepalive });
          } else if (outcome.keep === "mine") {
            await call("write", { id: left.id, md: payload, mtime: result.conflict.mtime, keepalive });
          }
        }).catch(() => {});
      }
      window.removeEventListener("pagehide", onPageHide);
      document.removeEventListener("visibilitychange", onHidden);
      host.ownerDocument.removeEventListener("mousedown", closeMenuOutside);
      host.ownerDocument.removeEventListener("mousedown", closeLockMenu);
      offVault();
      editor.destroy();
    },
  };
}
