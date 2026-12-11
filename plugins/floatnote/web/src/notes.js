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
import { makeEditor } from "./editor.js";
import { copyId, settle } from "./merge.js";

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

/** The hub's notes API, as the desktop hosts' bridge commands. */
export function hubCall(command, args = {}) {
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
};

// The Aa menu, as in Apple Notes: paragraph styles, then lists.
const STYLES = [
  { key: "title", label: "Title", kbd: "⇧⌘T", run: (e) => e.chain().focus().setHeading({ level: 1 }).run(), on: (e) => e.isActive("heading", { level: 1 }) },
  { key: "heading", label: "Heading", kbd: "⇧⌘H", run: (e) => e.chain().focus().setHeading({ level: 2 }).run(), on: (e) => e.isActive("heading", { level: 2 }) },
  { key: "subheading", label: "Subheading", kbd: "⇧⌘J", run: (e) => e.chain().focus().setHeading({ level: 3 }).run(), on: (e) => e.isActive("heading", { level: 3 }) },
  { key: "body", label: "Body", kbd: "⇧⌘B", run: (e) => e.chain().focus().setParagraph().run(), on: (e) => e.isActive("paragraph") && !e.isActive("bulletList") && !e.isActive("orderedList") && !e.isActive("taskList") && !e.isActive("blockquote") },
  { key: "mono", label: "Monostyled", run: (e) => e.chain().focus().toggleCodeBlock().run(), on: (e) => e.isActive("codeBlock") },
  { sep: true },
  { key: "bullets", label: "• Bulleted List", kbd: "⇧⌘7", run: (e) => e.chain().focus().toggleBulletList().run(), on: (e) => e.isActive("bulletList") },
  { key: "numbers", label: "1. Numbered List", kbd: "⇧⌘9", run: (e) => e.chain().focus().toggleOrderedList().run(), on: (e) => e.isActive("orderedList") },
  { key: "checklist", label: "Checklist", kbd: "⇧⌘L", run: (e) => e.chain().focus().toggleTaskList().run(), on: (e) => e.isActive("taskList") },
  { key: "quote", label: "Block Quote", kbd: "⌘'", run: (e) => e.chain().focus().toggleBlockquote().run(), on: (e) => e.isActive("blockquote") },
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
    </div>
    <div class="ne-menu" role="menu" hidden>
      <div class="ne-menu-marks">${MARKS.map((m) => btn(m.key, m.label, m.html, 'role="menuitemcheckbox"')).join("")}</div>
      ${STYLES.map((s) => s.sep ? '<hr>' : `<button type="button" role="menuitemradio" data-style="${s.key}"><span class="ne-tick">✓</span><span class="ne-style-${s.key}">${s.label}</span>${s.kbd ? `<kbd>${s.kbd}</kbd>` : ""}</button>`).join("")}
    </div>
  </div>
  <form class="ne-link" hidden>
    <input type="url" placeholder="Paste or type a link" aria-label="Link address" spellcheck="false" autocomplete="off">
    <button type="submit" class="btn primary">Apply</button>
    <button type="button" class="btn" data-link="remove">Remove</button>
    <button type="button" class="btn ghost" data-link="cancel">Cancel</button>
  </form>
  <div class="ne-scroll">
    <div class="ne-date" aria-live="off"></div>
    <div class="ne-body"></div>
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
  const toolbar = $(".ne-toolbar"), menu = $(".ne-menu"), stylesButton = toolbar.querySelector('[data-cmd="styles"]');
  const tableTools = $(".ne-table-tools"), linkForm = $(".ne-link"), linkInput = linkForm.querySelector("input");
  const dateEl = $(".ne-date"), scroll = $(".ne-scroll");

  let current = null; // { id, mtime }
  let lastSaved = "";
  let timer = null;
  let firstDirty = 0;
  let writing = null;
  let disposed = false;
  let queue = Promise.resolve();

  const editor = makeEditor($(".ne-body"), {
    placeholder: "Start typing…",
    onUpdate: () => { refreshToolbar(); dirty(); },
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
    undo.disabled = !editor.can().undo();
    redo.disabled = !editor.can().redo();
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
    if (!button || !current) return;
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
    if (!(event.metaKey || event.ctrlKey) || event.altKey || !current) return;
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
    if (current && (event.target === scroll || event.target === dateEl.nextElementSibling)) {
      event.preventDefault();
      editor.commands.focus("end");
    }
  });

  // --- saving --------------------------------------------------------------------------------
  function dirty() {
    if (!current) return;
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

  async function flush({ keepalive = false } = {}) {
    clearTimeout(timer);
    timer = null;
    while (writing) await writing;
    if (!current) return true;
    const note = current;
    const md = editor.getMarkdown();
    if (md === lastSaved) {
      emit("saved");
      return true;
    }
    emit("saving");
    writing = (async () => {
      let base = note.mtime;
      for (let tries = 0; tries < 4; tries++) {
        const result = await call("write", { id: note.id, md, mtime: base, keepalive });
        if (!result.conflict) {
          note.mtime = result.mtime;
          if (note === current) lastSaved = md;
          return;
        }
        // Changed elsewhere since it was opened (the desktop app, another tab): settle without asking.
        const remote = result.conflict;
        const theirs = remote.md ?? "";
        const outcome = remote.mtime === 0 ? { keep: "mine", copy: false } : settle(md, theirs, true);
        if (outcome.keep === "theirs" && note === current && editor.getMarkdown() === md) {
          note.mtime = remote.mtime;
          replace(theirs);
          return;
        }
        if ((outcome.copy || outcome.keep === "theirs") && theirs.trim()) {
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
    if (note !== current) return true;
    dateEl.textContent = dateLine(note.mtime);
    if (editor.getMarkdown() !== lastSaved) return flush({ keepalive });
    // The text too, so the list can show the new title and preview at once.
    emit("saved", { mtime: note.mtime, md: lastSaved });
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
    if (current && isEmpty()) {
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
    if (!id) {
      editor.commands.clearContent();
      editor.setEditable(false);
      dateEl.textContent = "";
      lastSaved = editor.getMarkdown();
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
    current = { id, mtime: note.mtime };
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
    note.mtime = fresh.mtime;
    replace(fresh.md);
    dateEl.textContent = dateLine(fresh.mtime);
    emit("saved", { mtime: fresh.mtime });
  }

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
        if (!current) return;
        editor.commands.setContent(md, { contentType: "markdown" });
        await flush();
      });
    },
    get markdown() { return editor.getMarkdown(); },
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
    focus() { editor.commands.focus("end"); },
    dispose() {
      // Leaving the page: save what's typed, or drop the note if it's still empty.
      const left = current;
      const md = editor.getMarkdown();
      const pending = left && md !== lastSaved;
      const empty = left && isEmpty();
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
          const result = await call("write", { id: left.id, md, mtime: left.mtime, keepalive });
          // Changed elsewhere in the meantime: keep this text as its own note rather than lose it.
          if (!result.conflict) return;
          const outcome = settle(md, result.conflict.md, true);
          if (outcome.copy) {
            const copy = await copyId(call, left.id);
            await call("write", { id: copy, md, keepalive });
          } else if (outcome.keep === "mine") {
            await call("write", { id: left.id, md, mtime: result.conflict.mtime, keepalive });
          }
        }).catch(() => {});
      }
      window.removeEventListener("pagehide", onPageHide);
      document.removeEventListener("visibilitychange", onHidden);
      host.ownerDocument.removeEventListener("mousedown", closeMenuOutside);
      editor.destroy();
    },
  };
}
