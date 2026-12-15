import { afterEach, beforeAll, expect, test } from "bun:test";
import { Window } from "happy-dom";

// Locked notes: the format (lock.js) and the editor's lock, unlock and save paths (notes.js),
// against a fake /api/floatnotes.
const w = new Window({ url: "https://agentum.test/notes" });
Object.assign(globalThis, {
  window: w, document: w.document, navigator: w.navigator, location: w.location, Node: w.Node, HTMLElement: w.HTMLElement,
  getComputedStyle: w.getComputedStyle.bind(w), MutationObserver: w.MutationObserver, DOMParser: w.DOMParser, Element: w.Element,
  Text: w.Text, DocumentFragment: w.DocumentFragment, CustomEvent: w.CustomEvent, requestAnimationFrame: (f) => setTimeout(f, 0),
});
let mountNoteEditor, hubCall, NeedsClick, lock, makeEditor;
beforeAll(async () => {
  ({ mountNoteEditor, hubCall } = await import("../src/notes.js"));
  ({ NeedsClick } = await import("../src/touch.js"));
  lock = await import("../src/lock.js");
  ({ makeEditor } = await import("../src/editor.js"));
});

let mounted = [];
afterEach(async () => {
  for (const instance of mounted) instance.dispose();
  mounted = [];
  document.body.innerHTML = "";
  await lock.vault.lock();
});

async function until(predicate, what = "the editor") {
  for (let tries = 0; tries < 400; tries++) {
    const value = await predicate();
    if (value) return value;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  throw new Error(`Timed out waiting for ${what}`);
}

function hub(initial) {
  const notes = new Map(Object.entries(initial).map(([id, md]) => [id, { id, md, mtime: 10 }]));
  let clock = 10;
  globalThis.fetch = async (url, options = {}) => {
    const { pathname, searchParams } = new URL(url, "https://agentum.test");
    const method = options.method || "GET";
    const body = options.body ? JSON.parse(options.body) : undefined;
    const reply = (status, data) => new w.Response(JSON.stringify(data), { status });
    if (pathname === "/api/floatnotes") {
      if (method === "POST") {
        const id = `n${++clock}`;
        notes.set(id, { id, md: body.md, mtime: clock });
        return reply(200, { id });
      }
      return reply(200, [...notes.values()].map((n) => ({ id: n.id, title: n.md, body: n.md, mtime: n.mtime })));
    }
    const id = decodeURIComponent(pathname.slice("/api/floatnotes/".length));
    const note = notes.get(id);
    if (method === "GET") return note ? reply(200, { ...note }) : reply(200, { id, md: "", mtime: 0 });
    if (method === "PUT") {
      if (body.mtime !== undefined && note && note.mtime !== body.mtime) return reply(409, { error: "changed", note: { ...note } });
      notes.set(id, { id, md: body.md, mtime: ++clock });
      return reply(200, { mtime: clock });
    }
    if (method === "DELETE") {
      const mtime = searchParams.get("mtime");
      if (mtime && note && Number(mtime) !== note.mtime) return reply(409, { error: "changed" });
      notes.delete(id);
      return reply(200, { ok: true });
    }
    return reply(400, {});
  };
  return { notes, touch: (id, md) => notes.set(id, { id, md, mtime: ++clock }) };
}

function mount(id, { call } = {}) {
  const host = document.createElement("div");
  host.setAttribute("note", id);
  document.body.append(host);
  const instance = mountNoteEditor(host, { quietMs: 20, maxWaitMs: 200, ...(call ? { call } : {}) });
  mounted.push(instance);
  const editor = () => host.querySelector(".tiptap")?.editor;
  const pane = () => host.querySelector(".ne-locked");
  const form = () => host.querySelector(".ne-unlock");
  const submit = (fields) => {
    for (const [name, value] of Object.entries(fields)) form().elements.namedItem(name).value = value;
    form().dispatchEvent(new w.Event("submit", { cancelable: true, bubbles: true }));
  };
  return { host, instance, editor, pane, form, submit };
}

// --- the format ----------------------------------------------------------------------------------

test("a sealed note keeps its title readable and its text encrypted", async () => {
  const md = "# Bank\n\nPIN 4321\n\n- [ ] call them";
  const sealed = await lock.seal(md, "hunter2", { hint: "the usual" });
  expect(lock.isLocked(sealed)).toBe(true);
  expect(lock.isLocked(md)).toBe(false);
  expect(sealed.startsWith("# Bank\n")).toBe(true);
  expect(sealed).not.toContain("4321");
  expect(sealed).not.toContain("call them");
  const parsed = lock.parseLock(sealed);
  expect(parsed.title).toBe("Bank");
  expect(parsed.meta.hint).toBe("the usual");
  expect(await lock.unseal(sealed, "hunter2")).toBe(md);
  expect(lock.unseal(sealed, "Hunter2")).rejects.toBeInstanceOf(lock.WrongPassword);
});

test("without WebCrypto (Agentum over plain http) the JS fallback opens the same notes", async () => {
  const withSubtle = await lock.seal("# Bank\n\nPIN 4321", "pw");
  globalThis.isSecureContext = false;
  try {
    expect(await lock.unseal(withSubtle, "pw")).toBe("# Bank\n\nPIN 4321");
    const withoutSubtle = await lock.seal("# Diary\n\nentry", "pw2");
    expect(lock.unseal(withoutSubtle, "nope")).rejects.toBeInstanceOf(lock.WrongPassword);
    delete globalThis.isSecureContext;
    expect(await lock.unseal(withoutSubtle, "pw2")).toBe("# Diary\n\nentry");
  } finally {
    delete globalThis.isSecureContext;
  }
}, 30_000);

test("notes locked together share a salt, so one key opens them all", async () => {
  const first = await lock.seal("one", "pw");
  const second = await lock.seal("two", "pw", { like: first });
  expect(lock.parseLock(second).meta.salt).toBe(lock.parseLock(first).meta.salt);
  expect(lock.parseLock(second).meta.iv).not.toBe(lock.parseLock(first).meta.iv);
  expect(await lock.unseal(second, "pw")).toBe("two");
});

test("an editor that doesn't know about locks keeps the locked text intact", async () => {
  const sealed = await lock.seal("# Diary\n\nsecret", "pw");
  const el = document.createElement("div");
  document.body.append(el);
  const ed = makeEditor(el, { onUpdate() {} });
  ed.commands.setContent(sealed, { contentType: "markdown" });
  ed.commands.setTextSelection(3);
  ed.commands.insertContent("x");
  const kept = ed.getMarkdown();
  expect(await lock.unseal(kept, "pw")).toBe("# Diary\n\nsecret");
  ed.destroy();
});

// --- the editor ----------------------------------------------------------------------------------

test("locking a note asks for a new password, then saves it encrypted", async () => {
  const h = hub({ bank: "# Bank\n\nPIN 4321" });
  const { host, editor, pane, submit } = mount("bank");
  await until(() => host.querySelector(".ne-body h1"));
  host.querySelector('[data-cmd="lock"]').click();
  await until(() => !pane().hidden, "the password screen");
  expect(host.querySelector(".ne-locked-title").textContent).toContain("Create a password");
  submit({ password: "pw1", confirm: "pw2" });
  await until(() => host.querySelector(".ne-locked-error").textContent, "the mismatch");
  expect(lock.isLocked(h.notes.get("bank").md)).toBe(false);
  submit({ password: "pw1", confirm: "pw1", hint: "one" });
  await until(() => lock.isLocked(h.notes.get("bank").md), "the locked save");
  const file = h.notes.get("bank").md;
  expect(file).not.toContain("4321");
  expect(lock.parseLock(file).meta.hint).toBe("one");
  expect(await lock.unseal(file, "pw1")).toContain("PIN 4321");
  // Still open here, with the text.
  expect(pane().hidden).toBe(true);
  expect(editor().getMarkdown()).toContain("PIN 4321");
});

test("Lock Now closes the note, leaving it doesn't delete it, the password opens it", async () => {
  const sealed = await lock.seal("# Bank\n\nPIN 4321", "pw");
  const h = hub({ bank: sealed, other: "# Other" });
  const { host, instance, editor, pane, submit } = mount("bank");
  await until(() => !pane().hidden, "the locked note");
  expect(editor().getText()).toBe("");
  expect(host.querySelector('[data-cmd="bold"]').disabled).toBe(true);
  // Leaving a closed locked note: it is not "empty", so it stays.
  host.setAttribute("note", "other");
  instance.attribute("note", "other");
  await until(() => host.querySelector(".ne-body h1"));
  expect(h.notes.get("bank").md).toBe(sealed);
  host.setAttribute("note", "bank");
  instance.attribute("note", "bank");
  await until(() => !pane().hidden, "the locked note again");
  submit({ password: "nope" });
  await until(() => host.querySelector(".ne-locked-error").textContent, "the wrong password");
  expect(h.notes.get("bank").md).toBe(sealed);
  submit({ password: "pw" });
  await until(() => editor().getMarkdown().includes("PIN 4321"), "the open note");
  // Typing saves it locked.
  editor().commands.insertContentAt(editor().state.doc.content.size, " and 9");
  await until(async () => (await lock.unseal(h.notes.get("bank").md, "pw")).includes("and 9"), "the locked save");
  await lock.vault.lock();
  await until(() => !pane().hidden, "Lock Now");
  expect(editor().getText()).toBe("");
  // Undo can't bring the text back on screen.
  editor().commands.undo();
  editor().commands.undo();
  expect(editor().getText()).toBe("");
  expect(await lock.unseal(h.notes.get("bank").md, "pw")).toContain("and 9");
});

test("locking another note checks the password against the locked ones", async () => {
  const sealed = await lock.seal("# Bank\n\nPIN", "pw");
  const h = hub({ bank: sealed, diary: "# Diary\n\ntoday" });
  const { host, pane, submit } = mount("diary");
  await until(() => host.querySelector(".ne-body h1"));
  host.querySelector('[data-cmd="lock"]').click();
  await until(() => !pane().hidden, "the password screen");
  expect(host.querySelector(".ne-locked-title").textContent).toBe("Lock this note");
  submit({ password: "wrong" });
  await until(() => host.querySelector(".ne-locked-error").textContent, "the wrong password");
  expect(lock.isLocked(h.notes.get("diary").md)).toBe(false);
  submit({ password: "pw" });
  await until(() => lock.isLocked(h.notes.get("diary").md), "the locked save");
  expect(lock.parseLock(h.notes.get("diary").md).meta.salt).toBe(lock.parseLock(sealed).meta.salt);
});

test("Remove Lock saves the note as plain text again", async () => {
  const h = hub({ bank: await lock.seal("# Bank\n\nPIN", "pw") });
  const { host, pane, submit } = mount("bank");
  await until(() => !pane().hidden, "the locked note");
  submit({ password: "pw" });
  await until(() => pane().hidden, "the open note");
  host.querySelector('[data-cmd="lock"]').click();
  await until(() => !host.querySelector(".ne-lock-menu").hidden, "the lock menu");
  host.querySelector('[data-lockact="remove"]').click();
  await until(() => !lock.isLocked(h.notes.get("bank").md), "the plain save");
  expect(h.notes.get("bank").md).toContain("PIN");
});

test("a note locked elsewhere is never overwritten with plain text", async () => {
  const h = hub({ plan: "# Plan\n\nstep one" });
  const { host, editor } = mount("plan");
  await until(() => host.querySelector(".ne-body h1"));
  // Locked on another device, with a password this session doesn't have…
  const theirs = await lock.seal("# Plan\n\nstep one\n\nsecret step", "elsewhere");
  h.touch("plan", theirs);
  // …while this one types.
  editor().commands.insertContentAt(editor().state.doc.content.size, " typed here");
  await until(() => [...h.notes.keys()].length === 2, "the copy");
  expect(h.notes.get("plan").md).toBe(theirs);
  const copy = [...h.notes.values()].find((n) => n.id !== "plan");
  expect(copy.md).toContain("typed here");
  await until(() => !host.querySelector(".ne-locked").hidden, "their locked note");
});

test("in Agentum, Touch ID that needs a click is finished from a bar above the note, then opens the note", async () => {
  const sealed = await lock.seal("# Bank\n\nPIN 4321", "pw");
  hub({ bank: sealed });
  let stored = null;
  const sets = [];
  // Agentum's bridge with a browser passkey: the first save can't prompt (the click is long gone).
  const call = (command, args = {}) => {
    if (command === "biometry") return Promise.resolve({ available: true, stored: !!stored, label: "Touch ID" });
    if (command === "secretSet") {
      sets.push(args.password);
      if (sets.length === 1) return Promise.reject(new NeedsClick());
      stored = args.password;
      return Promise.resolve(true);
    }
    if (command === "secretGet") return Promise.resolve(stored);
    return hubCall(command, args);
  };
  const { host, editor, pane, submit } = mount("bank", { call });
  await until(() => !pane().hidden, "the locked note");
  await until(() => !host.querySelector(".ne-locked-touch").hidden, "the Touch ID checkbox");
  submit({ password: "pw" });
  await until(() => editor().getMarkdown().includes("PIN 4321"), "the open note");
  const bar = host.querySelector(".ne-touch-offer");
  await until(() => !bar.hidden, "the Touch ID bar");
  expect(bar.querySelector("span").textContent).toBe("Open locked notes with Touch ID next time?");
  bar.querySelector('[data-touch="on"]').dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  await until(() => stored === "pw", "Touch ID on");
  expect(bar.hidden).toBe(true);
  // Next time: the Touch ID button opens it.
  await lock.vault.lock();
  await until(() => !pane().hidden, "locked again");
  const touch = host.querySelector('[data-unlock="touch"]');
  await until(() => !touch.hidden, "the Use Touch ID button");
  touch.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  await until(() => editor().getMarkdown().includes("PIN 4321"), "opened with Touch ID");
});
