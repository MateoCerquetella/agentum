import { makeEditor } from "./editor.js";
import { copyId, settle } from "./merge.js";
import { isLocked, parseLock } from "./lock.js";

import template from "./editor.html";
import { FONTS, MODES, THEMES, fetchLook, isDark, normalLook, pageLook, quickNoteColors, saveLook, savedLook, tokens } from "./look.js";

function mountEditor(host, bridge) {
  const shadow = host.shadowRoot;
  shadow.innerHTML = template;
  const styleReady = new Promise((resolve) => {
    if (!host.stylesheet) {
      resolve();
      return;
    }
    const link = document.createElement("link");
    link.rel = "stylesheet";
    link.addEventListener("load", resolve, { once: true });
    link.addEventListener("error", resolve, { once: true });
    link.href = host.stylesheet;
    shadow.prepend(link);
  });
  const { call, native = false, storeDraft, readDraft } = bridge;
  const handlers = {};
  const run = (action) => (...args) => Promise.resolve().then(() => action(...args)).catch((err) => toast(err.message));
  const $ = (id) => shadow.getElementById(id);
  const app = $("app"), titleEl = $("title"), statusEl = $("status"), toastEl = $("toast");
  const overlay = $("overlay"), palInput = $("palette-input"), palList = $("palette-list"), palFooter = $("palette-footer");
  const formatbar = $("formatbar");

  let state = { current: null, history: [], historyPos: -1, formatbar: false, counter: true, pinned: [], zoom: 1 };
  const STATE_KEYS = ["history", "historyPos", "formatbar", "counter", "pinned", "zoom"];
  let notes = [];
  let current = null;      // { id, mtime }
  let lastSaved = "";
  let saveTimer = null;
  let writing = null;
  let notesDir = "";
  let loginEnabled = false;
  let syncState = native ? "syncing" : "local";

  const editor = makeEditor($("editor"), {
    onUpdate: () => { refreshChromeSoon(); scheduleSave(); },
    onSelection: () => refreshFormatbar(),
  });

  // --- helpers ---------------------------------------------------------------
  function titleOf(text) {
    for (let line of (text || "").split("\n")) {
      line = line.replace(/^\s*(#{1,6}\s+|[-*+]\s+(\[[ xX]\]\s+)?|\d+[.)]\s+|>\s*)/, "").replace(/[*_~`]/g, "").trim();
      if (line) return line.slice(0, 120);
    }
    return "";
  }
  function editorTitle() {
    let t = "";
    editor.state.doc.descendants((node) => {
      if (t) return false;
      if (node.isTextblock && node.textContent.trim()) { t = node.textContent.trim(); return false; }
      return true;
    });
    return t;
  }
  function isEmpty() { return editor.state.doc.textContent.trim() === "" && !/\S/.test(editor.getMarkdown()); }
  // A locked note opens only in the Notes window (with its password): here it's a read-only notice,
  // and no note is current, so nothing can write over it.
  function showLocked(md) {
    clearTimeout(saveTimer);
    saveTimer = null;
    current = null;
    const title = parseLock(md)?.title || "This note";
    editor.commands.setContent(`🔒 ${title.replace(/[\\`*_[\]#]/g, "")} is locked.\n\nOpen it in the Notes window to read it.`, { contentType: "markdown", emitUpdate: false });
    editor.setEditable(false);
    lastSaved = editor.getMarkdown();
    refreshChrome();
  }
  function ago(sec) {
    const d = Date.now() / 1000 - sec;
    if (d < 45) return "Just now";
    if (d < 3600) return `${Math.round(d / 60)}m ago`;
    if (d < 86400) return `${Math.round(d / 3600)}h ago`;
    if (d < 86400 * 7) return `${Math.round(d / 86400)}d ago`;
    return new Date(sec * 1000).toLocaleDateString(undefined, { month: "short", day: "numeric" });
  }
  function esc(s) { return s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c])); }
  let toastTimer = null;
  function toast(msg) {
    toastEl.textContent = msg; toastEl.hidden = false;
    clearTimeout(toastTimer); toastTimer = setTimeout(() => (toastEl.hidden = true), 1600);
  }
  function persist() {
    const out = { current: current && current.id };
    for (const k of STATE_KEYS) out[k] = state[k];
    run(() => call("state", { state: out }))();
  }
  const isPinned = (id) => state.pinned.includes(id);
  function togglePin(id) {
    if (!id) return;
    if (isPinned(id)) { state.pinned = state.pinned.filter((p) => p !== id); toast("Unpinned"); }
    else { state.pinned = [...state.pinned, id].slice(-9); toast(`Pinned · Ctrl ${state.pinned.length}`); }
    persist();
  }
  function setZoom(z) {
    state.zoom = Math.round(Math.max(0.7, Math.min(2, z)) * 10) / 10;
    run(() => call("zoom", { level: state.zoom }))(); persist();
  }

  function renderTitle() {
    titleEl.innerHTML = `<span class="kana">ノート</span><span class="k">NOTE</span><span class="sep">//</span><span class="v">${esc(editorTitle() || "Untitled")}</span>`;
  }
  function renderWords() {
    if (state.counter) {
      const text = editor.state.doc.textContent;
      const words = (text.match(/\S+/g) || []).length;
      statusEl.innerHTML = words ? `<span class="k">WORDS</span> ${words}` : "";
    } else statusEl.textContent = "";
    if (native) {
      const label = { synced: "SYNCED", syncing: "SYNCING", offline: "OFFLINE", local: "LOCAL", conflict: "CONFLICT", refused: "NOT ALL SYNCED" }[syncState];
      if (label) statusEl.innerHTML += `<span class="sync ${syncState}">${label}</span>`;
    }
  }
  function refreshChrome() {
    renderTitle();
    renderWords();
    refreshFormatbar();
  }
  // While typing, both renderTitle and renderWords walk the whole document on
  // every keystroke. Coalesce title/formatbar to one paint per frame and let
  // the word count settle on an idle debounce instead.
  let chromeFrame = 0;
  let wordsTimer = null;
  function refreshChromeSoon() {
    if (!chromeFrame) {
      chromeFrame = requestAnimationFrame(() => { chromeFrame = 0; renderTitle(); refreshFormatbar(); });
    }
    clearTimeout(wordsTimer);
    wordsTimer = setTimeout(renderWords, 150);
  }
  function refreshFormatbar() {
    formatbar.hidden = !state.formatbar;
    app.classList.toggle("formatbar-on", !!state.formatbar);
    if (!state.formatbar) return;
    const on = {
      h1: editor.isActive("heading", { level: 1 }), h2: editor.isActive("heading", { level: 2 }), h3: editor.isActive("heading", { level: 3 }),
      bold: editor.isActive("bold"), italic: editor.isActive("italic"), strike: editor.isActive("strike"), code: editor.isActive("code"),
      link: editor.isActive("link"), bullet: editor.isActive("bulletList"), ordered: editor.isActive("orderedList"),
      task: editor.isActive("taskList"), quote: editor.isActive("blockquote"), codeblock: editor.isActive("codeBlock"),
    };
    for (const b of formatbar.querySelectorAll("button")) b.classList.toggle("on", !!on[b.dataset.cmd]);
  }

  // --- saving ----------------------------------------------------------------
  function scheduleSave() { clearTimeout(saveTimer); saveTimer = setTimeout(run(flush), 150); }
  function flushNow() { clearTimeout(saveTimer); saveTimer = null; run(flush)(); }
  async function flush() {
    clearTimeout(saveTimer);
    saveTimer = null;
    while (writing) {
      if (!(await writing)) return false;
    }
    if (!current) return true;
    const note = current;
    const md = editor.getMarkdown();
    if (md === lastSaved) return true;
    writing = (async () => {
      let base = note.mtime;
      for (let tries = 0; tries < 4; tries++) {
        const result = await call("write", { id: note.id, md, mtime: base });
        if (disposed) return false;
        if (!result.conflict) {
          note.mtime = result.mtime;
          lastSaved = md;
          rememberDraft();
          return true;
        }
        // The file moved under us (sync, another window). Settle it without a dialog:
        // the version that contains the other wins; real divergence keeps both.
        const remote = result.conflict;
        const theirs = remote.md ?? "";
        if (isLocked(theirs)) {
          // Locked in the Notes window meanwhile: what's typed here becomes its own note.
          await call("write", { id: await copyId(call, note.id), md });
          toast("That note was locked: kept this text as its own note");
          showLocked(theirs);
          return true;
        }
        const outcome = remote.mtime === 0 ? { keep: "mine", copy: false } : settle(md, theirs, true);
        // Taking theirs is only safe while nothing was typed since `md`; otherwise
        // the typing wins and theirs is kept as its own note.
        if (outcome.keep === "theirs" && editor.getMarkdown() === md) {
          note.mtime = remote.mtime;
          const at = editor.state.selection.from;
          editor.commands.setContent(theirs, { contentType: "markdown", emitUpdate: false });
          editor.commands.setTextSelection(Math.min(at, editor.state.doc.content.size));
          lastSaved = editor.getMarkdown();
          refreshChrome();
          rememberDraft();
          return true;
        }
        if ((outcome.copy || outcome.keep === "theirs") && theirs.trim()) {
          await call("write", { id: await copyId(call, note.id), md: theirs });
          toast("Also edited elsewhere: kept that version as its own note");
        }
        base = remote.mtime;
      }
      toast("Couldn't save: the note keeps changing elsewhere.");
      return false;
    })();
    try {
      const saved = await writing;
      if (!saved) return false;
    } finally {
      writing = null;
    }
    return editor.getMarkdown() === lastSaved || flush();
  }

  function rememberDraft() {
    if (!current || !storeDraft) return;
    const md = editor.getMarkdown();
    storeDraft(current.id, md === lastSaved ? null : { md, mtime: current.mtime });
  }

  // --- notes -----------------------------------------------------------------
  async function refreshList() { notes = await call("list"); return notes; }

  async function leaveCurrent() {
    if (!(await flush())) return false;
    if (current && isEmpty()) { await call("delete", { id: current.id, mtime: current.mtime }); }
    return true;
  }

  async function openNote(id, { record = true, focus = true } = {}) {
    if (current && current.id === id) { if (focus) editor.commands.focus(); return; }
    if (!(await leaveCurrent())) return;
    const note = await call("read", { id });
    if (disposed) return;
    if (isLocked(note.md)) {
      showLocked(note.md);
      persist();
      return;
    }
    const draft = readDraft?.(id);
    current = { id, mtime: draft?.mtime ?? note.mtime };
    editor.commands.setContent(note.md, { contentType: "markdown", emitUpdate: false });
    lastSaved = editor.getMarkdown();
    if (draft?.md === lastSaved) {
      storeDraft?.(id, null);
      current.mtime = note.mtime;
    } else if (draft) {
      editor.commands.setContent(draft.md, { contentType: "markdown", emitUpdate: false });
    }
    editor.commands.setTextSelection(editor.state.doc.content.size);
    if (record) {
      state.history = state.history.slice(0, state.historyPos + 1).filter((h) => h !== id);
      state.history.push(id);
      state.history = state.history.slice(-50);
      state.historyPos = state.history.length - 1;
    }
    refreshChrome();
    persist();
    editor.setEditable(true);
    if (focus) editor.commands.focus("end");
    if (draft) scheduleSave();
  }

  async function newNote() {
    if (current && isEmpty()) { editor.commands.focus(); return; }
    if (!(await leaveCurrent())) return;
    const id = await call("create");
    current = null;
    await openNote(id);
  }

  async function deleteCurrent() {
    if (!current) return;
    const id = current.id;
    clearTimeout(saveTimer);
    if (writing) await writing;
    await call("delete", { id, mtime: current.mtime });
    storeDraft?.(id, null);
    current = null;
    state.history = state.history.filter((h) => h !== id);
    state.historyPos = state.history.length - 1;
    state.pinned = state.pinned.filter((p) => p !== id);
    await refreshList();
    const next = notes.find((n) => n.id !== id && n.body.trim());
    if (next) await openNote(next.id, { record: false });
    else { const nid = await call("create"); await openNote(nid); }
    toast("Moved to Recently Deleted");
  }

  async function goHistory(delta) {
    await refreshList();
    const exists = new Set(notes.map((n) => n.id));
    state.history = state.history.filter((h) => exists.has(h));
    let pos = state.historyPos + delta;
    if (pos < 0 || pos >= state.history.length) return;
    state.historyPos = pos;
    await openNote(state.history[pos], { record: false });
  }

  // --- palette ---------------------------------------------------------------
  const pal = { mode: null, items: [], sel: 0, onEnter: null };

  function closePalette({ focus = true } = {}) {
    overlay.hidden = true; pal.mode = null;
    if (focus) editor.commands.focus();
  }

  function renderPalette() {
    const q = palInput.value.trim().toLowerCase();
    let items = pal.source(q);
    pal.items = items.filter((i) => !i.section);
    if (pal.sel >= pal.items.length) pal.sel = Math.max(0, pal.items.length - 1);
    if (!items.length) { palList.innerHTML = `<li class="empty">${pal.emptyText(q)}</li>`; return; }
    let idx = 0;
    palList.innerHTML = items.map((it) => {
      if (it.section) return `<li class="section">${esc(it.section)}</li>`;
      const i = idx++;
      return `<li data-i="${i}" class="${i === pal.sel ? "sel" : ""} ${it.danger ? "danger" : ""}">
        ${it.dot === undefined ? "" : it.dot ? '<span class="dot"></span>' : '<span class="nodot"></span>'}
        <span class="main"><span class="label">${it.pinned ? '<svg class="pin" viewBox="0 0 24 24"><path d="M12 17v5M9 3h6l-1 7 4 3H6l4-3z"/></svg>' : ""}${esc(it.label)}</span>${it.sub ? `<span class="sub">${esc(it.sub)}</span>` : ""}</span>
        ${it.meta ? `<span class="meta">${esc(it.meta)}</span>` : ""}${it.kbd ? `<kbd>${esc(it.kbd)}</kbd>` : ""}
      </li>`;
    }).join("");
    const selEl = palList.querySelector("li.sel");
    if (selEl) {
      // Scroll only the list, vertically: scrollIntoView also drags ancestors
      // sideways, which at a large zoom hides the palette's left edge.
      const item = selEl.getBoundingClientRect(), box = palList.getBoundingClientRect();
      if (item.top < box.top) palList.scrollTop -= box.top - item.top;
      else if (item.bottom > box.bottom) palList.scrollTop += item.bottom - box.bottom;
    }
  }

  function openPalette(mode, cfg) {
    pal.mode = mode; pal.sel = 0;
    pal.source = cfg.source; pal.emptyText = cfg.emptyText || (() => "No results");
    pal.onEnter = cfg.onEnter;
    palInput.value = cfg.value || "";
    palInput.placeholder = cfg.placeholder;
    palFooter.innerHTML = cfg.footer || "";
    overlay.hidden = false;
    renderPalette();
    palInput.focus(); palInput.select();
  }

  function scoreLower(hay, q) {
    if (!q) return 1;
    const at = hay.indexOf(q);
    if (at >= 0) return 100 - Math.min(at, 90);
    let p = 0;
    for (const ch of q) { p = hay.indexOf(ch, p); if (p < 0) return 0; p++; }
    return 1;
  }
  function score(hay, q) { return scoreLower(hay.toLowerCase(), q); }

  // Lowercased body + subtitle, computed once per note version so a search
  // keystroke doesn't lowercase and re-split every note again.
  const noteIndex = new Map();
  function secondLineTitle(text) {
    const lines = (text || "").split("\n").map((l) => l.trim()).filter(Boolean);
    return lines.length > 1 ? titleOf(lines[1]) : "";
  }
  function indexOf(n) {
    let ix = noteIndex.get(n.id);
    if (!ix || ix.mtime !== n.mtime) {
      ix = { mtime: n.mtime, body: (n.body || "").toLowerCase(),
             sub: n.sub !== undefined ? n.sub : secondLineTitle(n.body) };
      noteIndex.set(n.id, ix);
    }
    return ix;
  }

  async function browseNotes() {
    await flush();
    await refreshList();
    openPalette("notes", {
      placeholder: "Search notes…",
      footer: "<span>Open<kbd>↵</kbd></span><span>Pin<kbd>Ctrl ⇧ P</kbd></span><span>New<kbd>Ctrl N</kbd></span>",
      emptyText: (q) => (q ? "No matching notes" : "No notes yet"),
      source: (q) => {
        const rows = notes
          .filter((n) => n.body.trim() || (current && n.id === current.id))
          .map((n) => {
            const title = (current && n.id === current.id ? editorTitle() : n.title) || "Untitled";
            const ix = indexOf(n);
            const s = Math.max(scoreLower(title.toLowerCase(), q) * 2, scoreLower(ix.body, q));
            const pin = state.pinned.indexOf(n.id);
            return { label: title, sub: ix.sub, meta: pin >= 0 ? `Ctrl ${pin + 1}` : ago(n.mtime), dot: !!(current && n.id === current.id), pinned: pin >= 0, pin, s, id: n.id };
          })
          .filter((r) => r.s > 0);
        if (q) { rows.sort((a, b) => b.s - a.s); return rows; }
        const pinned = rows.filter((r) => r.pinned).sort((a, b) => a.pin - b.pin);
        const rest = rows.filter((r) => !r.pinned);
        return [
          ...(pinned.length ? [{ section: "Pinned" }, ...pinned] : []),
          ...(rest.length ? [{ section: pinned.length ? "Recent" : "Notes" }, ...rest] : []),
        ];
      },
      onEnter: (it) => { closePalette({ focus: false }); openNote(it.id); },
    });
  }

  function actionList() {
    return [
      { section: "Note" },
      { label: "New Note", kbd: "Ctrl N", run: newNote },
      { label: "Browse Notes", kbd: "Ctrl P", list: true, run: browseNotes },
      { label: "Copy Note as Markdown", kbd: "Ctrl ⇧ C", run: copyMarkdown },
      { label: "Copy Note as Plain Text", run: copyPlain },
      { label: "Previous Note", kbd: "Ctrl [", run: () => goHistory(-1) },
      { label: "Next Note", kbd: "Ctrl ]", run: () => goHistory(1) },
      { label: current && isPinned(current.id) ? "Unpin Note" : "Pin Note", kbd: "Ctrl ⇧ P", run: () => current && togglePin(current.id) },
      { label: "Delete Note", danger: true, run: deleteCurrent },
      { label: "Show Recently Deleted Notes", list: true, run: showDeleted },
      { section: "View" },
      { label: state.formatbar ? "Hide Format Bar" : "Show Format Bar", kbd: "Ctrl ⇧ F", run: toggleFormatbar },
      { label: state.counter ? "Hide Word Count" : "Show Word Count", run: () => { state.counter = !state.counter; refreshChrome(); persist(); } },
      { label: "Zoom In", kbd: "Ctrl +", run: () => setZoom(state.zoom + 0.1) },
      { label: "Zoom Out", kbd: "Ctrl −", run: () => setZoom(state.zoom - 0.1) },
      { label: "Actual Size", kbd: "Ctrl 0", run: () => setZoom(1) },
      ...(native ? [
        { label: "Change Theme", sub: lookName(), list: true, run: () => showThemes() },
        { label: "Change Font", sub: FONTS.find(([id]) => id === look.font)?.[1], list: true, run: () => showThemes("font") },
        { label: "Open Notes", sub: "The Notes window", run: async () => { if (await flush()) await call("showNotes"); } },
        { label: "Open Notes Folder", sub: notesDir, run: () => call("openFolder") },
        { label: "Quit Agentum Notes", run: async () => { if (await flush()) await call("quit"); } },
        { label: loginEnabled ? "Disable Start at Login" : "Start at Login", run: async () => {
          await call(loginEnabled ? "disableAutostart" : "enableAutostart");
          loginEnabled = !loginEnabled;
          toast(loginEnabled ? "Agentum Notes will start at login." : "Start at login disabled.");
        } },
      ] : []),
      { label: "Close Window", kbd: "Esc", run: hideWindow },
    ];
  }
  function showActions() {
    openPalette("actions", {
      placeholder: "Search actions…",
      footer: "<span>Run<kbd>↵</kbd></span><span>Close<kbd>Esc</kbd></span>",
      source: (q) => {
        const list = actionList();
        if (!q) return list;
        return list.filter((a) => !a.section && score(a.label, q) > 0);
      },
      // One that opens another list keeps the focus from the note: it takes it a frame later, and
      // what's typed next would land in the note.
      onEnter: (it) => { closePalette({ focus: !it.list }); return it.run(); },
    });
  }
  function lookName() {
    return `${THEMES.find(([id]) => id === look.theme)?.[1]} · ${MODES.find(([id]) => id === look.mode)?.[1]}`;
  }
  /** Every look, mode and font; Enter wears one and the list stays, to try the next. */
  function showThemes(from = "theme") {
    openPalette("themes", {
      placeholder: "Search themes and fonts…",
      footer: "<span>Wear<kbd>↵</kbd></span><span>Done<kbd>Esc</kbd></span>",
      emptyText: () => "No matching theme or font",
      source: (q) => {
        const rows = (list, key) => list.filter(([, name]) => score(name, q) > 0).map(([id, name]) => ({ label: name, dot: look[key] === id, pick: { [key]: id } }));
        return [["Look", rows(THEMES, "theme")], ["Mode", rows(MODES, "mode")], ["Font", rows(FONTS, "font")]]
          .flatMap(([section, list]) => (list.length ? [{ section }, ...list] : []));
      },
      onEnter: async (it) => {
        const next = { ...look, ...it.pick };
        handlers.look(next);
        renderPalette();
        // The Notes window wears it too, and the app's own menus and title bars its light or dark.
        call("broadcast", { name: "look", data: next }).catch(() => {});
        call("state", { state: { appearance: next.mode } }).catch(() => {});
        await saveLook(call, next);
      },
    });
    // On the one it wears.
    pal.sel = from === "font" ? THEMES.length + MODES.length + FONTS.findIndex(([id]) => id === look.font) : THEMES.findIndex(([id]) => id === look.theme);
    renderPalette();
  }
  async function showDeleted() {
    const deleted = await call("deleted");
    openPalette("deleted", {
      placeholder: "Search recently deleted notes…",
      footer: "<span>Restore<kbd>↵</kbd></span><span>Kept 30 days</span>",
      emptyText: (q) => (q ? "No matching notes" : "No recently deleted notes"),
      source: (q) => deleted
        .map((n) => ({ label: n.title || "Untitled", sub: `Deleted ${ago(n.mtime).toLowerCase()}`, id: n.id, s: Math.max(score(n.title, q) * 2, score(n.body, q)) }))
        .filter((r) => r.s > 0),
      onEnter: async (it) => {
        closePalette({ focus: false });
        const id = await call("restore", { id: it.id });
        await refreshList();
        await openNote(id);
        toast("Note restored");
      },
    });
  }

  const BLOCKS = [
    { label: "Heading 1", kbd: "#", run: () => editor.chain().focus().setHeading({ level: 1 }).run() },
    { label: "Heading 2", kbd: "##", run: () => editor.chain().focus().setHeading({ level: 2 }).run() },
    { label: "Heading 3", kbd: "###", run: () => editor.chain().focus().setHeading({ level: 3 }).run() },
    { label: "Checklist", kbd: "[ ]", run: () => editor.chain().focus().toggleTaskList().run() },
    { label: "Bulleted List", kbd: "-", run: () => editor.chain().focus().toggleBulletList().run() },
    { label: "Numbered List", kbd: "1.", run: () => editor.chain().focus().toggleOrderedList().run() },
    { label: "Quote", kbd: ">", run: () => editor.chain().focus().toggleBlockquote().run() },
    { label: "Code Block", kbd: "```", run: () => editor.chain().focus().toggleCodeBlock().run() },
    { label: "Divider", kbd: "---", run: () => editor.chain().focus().setHorizontalRule().run() },
  ];
  function slashMenu() {
    openPalette("insert", {
      placeholder: "Insert block…",
      footer: "<span>Insert<kbd>↵</kbd></span><span>Close<kbd>Esc</kbd></span>",
      emptyText: () => "No matching block · ↵ types it as text",
      source: (q) => BLOCKS.filter((b) => score(b.label, q) > 0),
      onEnter: (it) => {
        const q = palInput.value;
        closePalette();
        if (it) it.run(); else editor.chain().focus().insertContent("/" + q).run();
      },
    });
  }

  function toggleTask() {
    const { $from } = editor.state.selection;
    for (let d = $from.depth; d > 0; d--) {
      const node = $from.node(d);
      if (node.type.name === "taskItem") {
        const pos = $from.before(d);
        editor.view.dispatch(editor.state.tr.setNodeMarkup(pos, undefined, { ...node.attrs, checked: !node.attrs.checked }));
        return true;
      }
    }
    return false;
  }

  function editLink() {
    const prev = editor.getAttributes("link").href || "";
    openPalette("link", {
      placeholder: "Paste or type a link, then press Enter",
      value: prev,
      footer: prev ? "<span>Remove link<kbd>empty ↵</kbd></span><span>Apply<kbd>↵</kbd></span>" : "<span>Apply<kbd>↵</kbd></span>",
      emptyText: () => "Enter a URL",
      source: (q) => (q ? [{ label: palInput.value.trim(), sub: "Apply link" }] : []),
      onEnter: () => {
        let url = palInput.value.trim();
        closePalette();
        const chain = editor.chain().focus().extendMarkRange("link");
        if (!url) { chain.unsetLink().run(); return; }
        if (!/^[a-z][a-z0-9+.-]*:/i.test(url)) url = "https://" + url;
        if (editor.state.selection.empty && !editor.isActive("link")) {
          editor.chain().focus().insertContent({ type: "text", text: url, marks: [{ type: "link", attrs: { href: url } }] }).run();
        } else chain.setLink({ href: url }).run();
      },
    });
    if (prev) renderPalette();
  }

  palInput.addEventListener("input", () => { pal.sel = 0; renderPalette(); });
  palInput.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown" || (e.ctrlKey && e.key === "n" && pal.mode !== "notes")) { e.preventDefault(); pal.sel = Math.min(pal.sel + 1, pal.items.length - 1); renderPalette(); }
    else if (e.key === "ArrowUp") { e.preventDefault(); pal.sel = Math.max(pal.sel - 1, 0); renderPalette(); }
    else if (e.key === "Enter") {
      e.preventDefault();
      const it = pal.items[pal.sel];
      if (pal.mode === "link" || pal.mode === "insert" || it) run(pal.onEnter)(it);
    }
  });
  palList.addEventListener("mousemove", (e) => {
    // Hover changes only the highlighted row's class; a full re-render here
    // would rebuild every row on each mousemove pixel.
    const li = e.target.closest("li[data-i]");
    if (!li || +li.dataset.i === pal.sel) return;
    const prev = palList.querySelector("li.sel");
    if (prev) prev.classList.remove("sel");
    pal.sel = +li.dataset.i;
    li.classList.add("sel");
  });
  palList.addEventListener("click", (e) => {
    const li = e.target.closest("li[data-i]");
    if (li) run(pal.onEnter)(pal.items[+li.dataset.i]);
  });
  overlay.addEventListener("mousedown", (e) => { if (e.target === overlay) { e.preventDefault(); closePalette(); } });

  // --- actions -----------------------------------------------------------------
  async function copyMarkdown() { await call("copy", { text: editor.getMarkdown() }); toast("Copied as Markdown"); }
  async function copyPlain() { await call("copy", { text: editor.getText({ blockSeparator: "\n" }) }); toast("Copied as plain text"); }
  function toggleFormatbar() { state.formatbar = !state.formatbar; refreshChrome(); persist(); }
  async function hideWindow() { if (await flush()) await call("hide"); }

  const fmt = {
    h1: () => editor.chain().focus().toggleHeading({ level: 1 }).run(),
    h2: () => editor.chain().focus().toggleHeading({ level: 2 }).run(),
    h3: () => editor.chain().focus().toggleHeading({ level: 3 }).run(),
    bold: () => editor.chain().focus().toggleBold().run(),
    italic: () => editor.chain().focus().toggleItalic().run(),
    strike: () => editor.chain().focus().toggleStrike().run(),
    code: () => editor.chain().focus().toggleCode().run(),
    link: editLink,
    bullet: () => editor.chain().focus().toggleBulletList().run(),
    ordered: () => editor.chain().focus().toggleOrderedList().run(),
    task: () => editor.chain().focus().toggleTaskList().run(),
    quote: () => editor.chain().focus().toggleBlockquote().run(),
    codeblock: () => editor.chain().focus().toggleCodeBlock().run(),
  };
  formatbar.addEventListener("mousedown", (e) => e.preventDefault());
  formatbar.addEventListener("click", (e) => { const b = e.target.closest("button"); if (b) fmt[b.dataset.cmd](); });

  $("btn-browse").addEventListener("click", run(browseNotes));
  $("btn-new").addEventListener("click", run(newNote));
  $("btn-actions").addEventListener("click", showActions);
  for (const b of shadow.querySelectorAll("#titlebar button")) b.addEventListener("mousedown", (e) => e.stopPropagation());

  // Drag the window by the title bar.
  $("titlebar").addEventListener("mousedown", (e) => { if (native && e.button === 0) { e.preventDefault(); run(() => call("drag"))(); } });

  // Clicking empty space below the text focuses the end of the note.
  $("scroller").addEventListener("mousedown", (e) => {
    if (e.target === $("scroller") || e.target === $("editor")) { e.preventDefault(); editor.commands.focus("end"); }
  });

  // Ctrl+click opens links.
  $("editor").addEventListener("click", (e) => {
    const a = e.target.closest("a[href]");
    if (a && (e.ctrlKey || e.metaKey)) { e.preventDefault(); call("openUrl", { url: a.getAttribute("href") }); }
  });

  shadow.addEventListener("keydown", (e) => {
    const k = e.key.toLowerCase();
    const ctrl = e.ctrlKey || e.metaKey;
    if (e.key === "Escape") {
      e.preventDefault();
      if (pal.mode) closePalette(); else run(hideWindow)();
      return;
    }
    if (!ctrl && !e.altKey && e.key === "/" && !pal.mode && editor.isFocused) {
      const { $from, empty } = editor.state.selection;
      const before = $from.parent.textBetween(0, $from.parentOffset);
      if (empty && $from.parent.isTextblock && !editor.isActive("codeBlock") && (before === "" || /\s$/.test(before))) {
        e.preventDefault(); slashMenu(); return;
      }
    }
    if (!ctrl) return;
    let handled = true;
    const digit = /^Digit([1-9])$/.exec(e.code);
    if (digit && !e.shiftKey && !e.altKey) {
      const id = state.pinned[+digit[1] - 1];
      if (id) { if (pal.mode) closePalette({ focus: false }); run(openNote)(id); } else toast(`No note pinned to Ctrl ${digit[1]}`);
    }
    else if ((k === "p" && e.shiftKey) || (e.key === "." && pal.mode === "notes")) {
      if (pal.mode === "notes") { const it = pal.items[pal.sel]; if (it) { togglePin(it.id); renderPalette(); } }
      else if (current) togglePin(current.id);
    }
    else if (e.key === "Enter" && !pal.mode) { if (!toggleTask()) handled = false; }
    else if ((e.key === "=" || e.key === "+") && !pal.mode) setZoom(state.zoom + 0.1);
    else if (e.key === "-" && !pal.mode) setZoom(state.zoom - 0.1);
    else if (e.code === "Digit0" && !pal.mode) setZoom(1);
    else if (k === "n" && !e.shiftKey && !e.altKey) { if (pal.mode) closePalette({ focus: false }); run(newNote)(); }
    else if (k === "p" && !e.shiftKey) pal.mode === "notes" ? closePalette() : run(browseNotes)();
    else if (k === "k" && !e.shiftKey) pal.mode === "actions" ? closePalette() : showActions();
    else if (k === "w") run(hideWindow)();
    else if (k === "l" && !e.shiftKey && !pal.mode) editLink();
    else if (k === "c" && e.shiftKey) run(copyMarkdown)();
    else if (k === "f" && e.shiftKey) toggleFormatbar();
    else if (e.key === "[") run(goHistory)(-1);
    else if (e.key === "]") run(goHistory)(1);
    else if (k === "c" && e.altKey && !pal.mode) fmt.codeblock();
    else handled = false;
    if (handled) { e.preventDefault(); e.stopPropagation(); }
  }, true);

  // --- theme: Agentum's look (look.js) ----------------------------------------
  function applyTheme(t) {
    if (!t) return;
    const root = host.style;
    for (const [k, hex] of Object.entries(t.colors || {})) {
      root.setProperty(`--${k}`, hex);
      const n = parseInt(hex.slice(1), 16);
      root.setProperty(`--${k}-rgb`, `${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}`);
    }
    if (t.font) {
      root.setProperty("--font", `"${t.font.family}", "JetBrains Mono", monospace`);
      root.setProperty("--font-px", `${t.font.px}px`);
    }
  }

  // --- host events -----------------------------------------------------------
  handlers.refresh = async () => {
    const active = current;
    if (active && !writing && editor.getMarkdown() === lastSaved) {
      const note = await call("read", { id: active.id });
      if (!disposed && active === current && !writing && editor.getMarkdown() === lastSaved && isLocked(note.md)) {
        showLocked(note.md);
        return;
      }
      if (!disposed && active === current && !writing && editor.getMarkdown() === lastSaved && note.mtime !== active.mtime) {
        active.mtime = note.mtime;
        editor.commands.setContent(note.md, { contentType: "markdown", emitUpdate: false });
        lastSaved = editor.getMarkdown();
        refreshChrome();
      }
    }
  };
  handlers.sync = async (payload) => {
    syncState = payload?.state || syncState;
    refreshChromeSoon();
    if (!payload?.ids?.length) return;
    await refreshList();
    if (current && payload.ids.includes(current.id)) {
      if (!writing && editor.getMarkdown() === lastSaved) {
        await handlers.refresh();
      } else {
        toast("This note changed on another device");
      }
    }
  };
  handlers.shown = async () => {
    refreshLook();
    // The window maps instantly (Hyprland no_anim); replay the quick pop-in.
    app.style.opacity = "";
    app.classList.remove("pop");
    void app.offsetWidth; // restart the CSS animation
    app.classList.add("pop");
    if (pal.mode) { palInput.focus(); return; }
    editor.commands.focus();
    await handlers.refresh();
  };
  handlers.hiding = () => {
    // Blank the last frame so the next open starts from transparent, not a
    // stale full-opacity buffer.
    app.style.opacity = "0";
    run(flush)();
  };
  const flushOnBlur = () => flushNow();
  const refreshOnShow = () => {
    if (document.hidden) { flushNow(); return; }
    run(refreshList)();
    run(handlers.refresh)();
  };
  window.addEventListener("blur", flushOnBlur);
  document.addEventListener("visibilitychange", refreshOnShow);

  // Light or dark: the note's own choice (the app's Appearance menu), else Agentum's (or the
  // device's, when Agentum follows the system). In Agentum the page's look; in the app, this computer's.
  let appearance = "system";
  let look = (!native && pageLook()) || savedLook();
  const systemScheme = matchMedia("(prefers-color-scheme: dark)");
  const applyScheme = () => {
    if (!native) look = pageLook() || look;
    // The desktop app follows Agentum's look, mode included (the host's Appearance menu is only
    // the native chrome); in Agentum the page itself already has the resolved scheme.
    const dark = native ? isDark(look, systemScheme.matches) : appearance === "dark" || (appearance !== "light" && isDark(look, systemScheme.matches));
    host.toggleAttribute("dark", dark);
    const colors = quickNoteColors(look, dark);
    applyTheme({ colors });
    const { font, mono } = tokens(look, dark);
    host.style.setProperty("--font", font);
    host.style.setProperty("--font-mono", mono);
    // The app's window behind the note, in the same colour (an older app doesn't know "look").
    if (native) Promise.resolve().then(() => call("look", { ground: colors.ground })).catch(() => {});
  };
  systemScheme.addEventListener("change", applyScheme);
  applyScheme();
  // Agentum's page switching look, or the hub's look changing.
  const lookWatch = !native && typeof MutationObserver !== "undefined" ? new MutationObserver(applyScheme) : null;
  lookWatch?.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme", "data-scheme", "data-font"] });
  const refreshLook = () => {
    if (!native) return;
    fetchLook(call).then((l) => {
      if (l && !disposed) { look = l; applyScheme(); }
    }, () => {});
  };

  // --- boot --------------------------------------------------------------------
  let disposed = false;
  const booted = (async () => {
    const boot = await call("ready");
    if (disposed) return;
    notesDir = boot.notesDir;
    loginEnabled = !!boot.loginEnabled;
    appearance = boot.appearance || "system";
    applyScheme();
    refreshLook();
    for (const k of STATE_KEYS) if (boot.state && boot.state[k] !== undefined) state[k] = boot.state[k];
    if (!Array.isArray(state.pinned)) state.pinned = [];
    if (state.zoom && state.zoom !== 1) call("zoom", { level: state.zoom });
    await refreshList();
    if (disposed) return;
    state.pinned = state.pinned.filter((id) => notes.some((n) => n.id === id));
    const want = boot.state && boot.state.current && notes.find((n) => n.id === boot.state.current);
    const target = host.getAttribute("note");
    const pick = notes.find((n) => n.id === target) || want || notes.find((n) => n.body.trim() && !isLocked(n.body)) || notes[0];
    if (pick) await openNote(pick.id, { record: !want });
    else if (native) await openNote(await call("create"));
    else toast("Create a note to start writing.");
    editor.setEditable(!!current);
    refreshChrome();
  })();
  handlers.close = hideWindow;
  // The Notes window changed this computer's theme: the quick note wears it too.
  handlers.look = (payload) => {
    if (!payload?.theme) return;
    look = normalLook(payload);
    applyScheme();
  };
  // The Notes window asked to float one of its notes here.
  handlers.open = async (payload) => { if (payload?.id) await openNote(payload.id); };
  handlers.preferences = (prefs) => {
    appearance = prefs.appearance || "system";
    applyScheme();
    for (const key of ["pinned", "zoom", "formatbar", "counter"]) {
      if (prefs.state?.[key] !== undefined) state[key] = prefs.state[key];
    }
    run(() => call("zoom", { level: state.zoom }))();
    refreshChrome();
  };
  const report = (err) => { if (!disposed) toast(err.message); };
  window.addEventListener("pagehide", rememberDraft);
  booted.catch(report);
  return {
    ready: Promise.all([booted.catch(report), styleReady]),
    event: (name, payload) => booted.then(() => !disposed && handlers[name]?.(payload)).catch(report),
    dispose() {
      rememberDraft();
      disposed = true;
      window.removeEventListener("pagehide", rememberDraft);
      window.removeEventListener("blur", flushOnBlur);
      document.removeEventListener("visibilitychange", refreshOnShow);
      systemScheme.removeEventListener("change", applyScheme);
      lookWatch?.disconnect();
      clearTimeout(saveTimer);
      clearTimeout(toastTimer);
      clearTimeout(wordsTimer);
      cancelAnimationFrame(chromeFrame);
      editor.destroy();
    },
  };
}

export class AgentumFloatnote extends HTMLElement {
  connectedCallback() {
    if (this.instance || !this.bridge) return;
    if (!this.shadowRoot) this.attachShadow({ mode: "open" });
    this.instance = mountEditor(this, this.bridge);
  }
  disconnectedCallback() {
    this.instance?.dispose();
    this.instance = null;
  }
  whenReady() { return this.instance?.ready; }
  hostEvent(name, payload) { return this.instance?.event(name, payload); }
}

customElements.define("agentum-floatnote", AgentumFloatnote);
