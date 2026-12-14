import { afterEach, beforeAll, expect, test } from "bun:test";
import { Window } from "happy-dom";

// The Notes app's editor against a fake /api/floatnotes.
const w = new Window({ url: "https://agentum.test/notes" });
Object.assign(globalThis, {
  window: w, document: w.document, navigator: w.navigator, location: w.location, Node: w.Node, HTMLElement: w.HTMLElement,
  getComputedStyle: w.getComputedStyle.bind(w), MutationObserver: w.MutationObserver, DOMParser: w.DOMParser, Element: w.Element,
  Text: w.Text, DocumentFragment: w.DocumentFragment, CustomEvent: w.CustomEvent, requestAnimationFrame: (f) => setTimeout(f, 0),
});
let mountNoteEditor;
beforeAll(async () => {
  ({ mountNoteEditor } = await import("../src/notes.js"));
});

let mounted = [];
afterEach(() => {
  for (const instance of mounted) instance.dispose();
  mounted = [];
  document.body.innerHTML = "";
});

async function until(predicate, what = "the editor") {
  for (let tries = 0; tries < 200; tries++) {
    const value = predicate();
    if (value) return value;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  throw new Error(`Timed out waiting for ${what}`);
}

function hub(initial) {
  const notes = new Map(Object.entries(initial).map(([id, md]) => [id, { id, md, mtime: 10 }]));
  const calls = [];
  let clock = 10;
  globalThis.fetch = async (url, options = {}) => {
    const { pathname, searchParams } = new URL(url, "https://agentum.test");
    const method = options.method || "GET";
    const body = options.body ? JSON.parse(options.body) : undefined;
    calls.push([method, decodeURIComponent(pathname), body]);
    const reply = (status, data) => new w.Response(JSON.stringify(data), { status });
    if (pathname === "/api/floatnotes") return reply(200, [...notes.values()].map((n) => ({ id: n.id, title: n.md, body: n.md, mtime: n.mtime })));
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
  return { notes, calls, touch: (id, md) => notes.set(id, { id, md, mtime: ++clock }) };
}

function mount(id) {
  const host = document.createElement("div");
  host.setAttribute("note", id);
  const states = [];
  host.addEventListener("notestate", (event) => states.push(event.detail));
  document.body.append(host);
  const instance = mountNoteEditor(host, { quietMs: 20, maxWaitMs: 200 });
  mounted.push(instance);
  const editor = () => host.querySelector(".tiptap")?.editor;
  return { host, instance, states, editor };
}

test("a note opens as rich text and saves once typing pauses", async () => {
  const h = hub({ groceries: "# Groceries\n\n- [ ] milk\n\n| a | b |\n| --- | --- |\n| 1 | 2 |" });
  const { host, editor, states } = mount("groceries");
  await until(() => host.querySelector(".ne-body h1"));
  expect(host.querySelector(".ne-body table")).not.toBeNull();
  expect(host.querySelector('.ne-body ul[data-type="taskList"]')).not.toBeNull();
  expect(host.querySelector(".ne-date").textContent).toContain(" at ");
  for (const word of [" eggs", " bread", " jam"]) editor().commands.insertContentAt(editor().state.doc.content.size - 1, word);
  await until(() => states.at(-1)?.state === "saved" && h.notes.get("groceries").md.includes("jam"), "the save");
  expect(h.calls.filter(([method]) => method === "PUT")).toHaveLength(1);
  expect(h.notes.get("groceries").md).toContain("| 1   | 2   |");
});

test("a note changed elsewhere meanwhile keeps both versions, with no dialog", async () => {
  const h = hub({ shared: "Plan" });
  const { host, editor, states } = mount("shared");
  await until(() => host.querySelector(".ne-body p")?.textContent === "Plan");
  h.touch("shared", "Plan from my phone");
  editor().commands.setContent("Plan, typed here", { contentType: "markdown" });
  await until(() => states.some((s) => s.state === "copied") && states.at(-1).state === "saved", "the settled save");
  expect(h.notes.get("shared").md).toContain("Plan, typed here");
  const copy = [...h.notes.keys()].find((id) => id.startsWith("shared conflict "));
  expect(h.notes.get(copy).md).toBe("Plan from my phone");
});

test("a newer copy from sync replaces an untouched note in place", async () => {
  const h = hub({ synced: "Before" });
  const { host, instance } = mount("synced");
  await until(() => host.querySelector(".ne-body p")?.textContent === "Before");
  h.touch("synced", "After, from the desktop app");
  instance.attribute("mtime", String(h.notes.get("synced").mtime));
  await until(() => host.querySelector(".ne-body p")?.textContent === "After, from the desktop app", "the reload");
  expect(h.calls.filter(([method]) => method === "PUT")).toHaveLength(0);
});

test("leaving an empty note removes it; leaving a written one saves it first", async () => {
  const h = hub({ blank: "", other: "Other" });
  const { host, instance, editor, states } = mount("blank");
  await until(() => states.some((s) => s.state === "saved"));
  host.setAttribute("note", "other");
  instance.attribute("note", "other");
  await until(() => host.querySelector(".ne-body p")?.textContent === "Other", "the next note");
  expect(h.notes.has("blank")).toBe(false);
  expect(states.some((s) => s.state === "removed" && s.id === "blank")).toBe(true);

  editor().commands.insertContentAt(editor().state.doc.content.size - 1, " and more");
  host.setAttribute("note", "");
  instance.attribute("note", "");
  await until(() => h.notes.get("other").md.includes("and more"), "the save on leave");
  expect(editor().isEditable).toBe(false);
});

function click(host, selector) {
  const element = host.querySelector(selector);
  element.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  return element;
}

/** Put the caret in the text block that starts with `text`. */
function caretIn(editor, text) {
  let at = null;
  editor.state.doc.descendants((node, pos) => {
    if (at === null && node.isTextblock && node.textContent.startsWith(text)) at = pos + 2;
    return at === null;
  });
  if (at === null) throw new Error(`No text block starts with ${text}`);
  editor.commands.setTextSelection(at);
}

test("Apple Notes' shortcuts set paragraph styles", async () => {
  hub({ styled: "line" });
  const { host, editor } = mount("styled");
  await until(() => host.querySelector(".ne-body p")?.textContent === "line");
  editor().commands.focus("end");
  const press = (key) => host.querySelector(".ProseMirror").dispatchEvent(new w.KeyboardEvent("keydown", { key, ctrlKey: true, shiftKey: true, bubbles: true }));
  press("T");
  expect(editor().isActive("heading", { level: 1 })).toBe(true);
  press("J");
  expect(editor().isActive("heading", { level: 3 })).toBe(true);
  press("L");
  expect(editor().isActive("taskList")).toBe(true);
});

test("the Aa button opens the text styles menu, not the lock menu", async () => {
  hub({ styled: "line" });
  const { host } = mount("styled");
  await until(() => host.querySelector(".ne-body p")?.textContent === "line");
  click(host, '[data-cmd="styles"]');
  expect(host.querySelector(".ne-styles-menu").hidden).toBe(false);
  expect(host.querySelector(".ne-lock-menu").hidden).toBe(true);
  // The paragraph on screen is highlighted in the menu.
  expect(host.querySelector('.ne-styles-menu [data-style="body"]').getAttribute("aria-checked")).toBe("true");
});

test("a paragraph style takes the line out of a checklist", async () => {
  hub({ list: "Groceries\n\n- [ ] milk\n- [x] eggs" });
  const { host, editor } = mount("list");
  await until(() => host.querySelector('.ne-body ul[data-type="taskList"]'));
  caretIn(editor(), "milk");
  click(host, '[data-cmd="styles"]');
  click(host, '.ne-styles-menu [data-style="title"]');
  expect(editor().isActive("heading", { level: 1 })).toBe(true);
  expect(editor().isActive("taskList")).toBe(false);
  expect(host.querySelectorAll('.ne-body ul[data-type="taskList"] li')).toHaveLength(1);
  expect(host.querySelector(".ne-body h1").textContent).toBe("milk");
});

test("the link form takes a bare domain", async () => {
  hub({ links: "See this" });
  const { host, editor } = mount("links");
  await until(() => host.querySelector(".ne-body p")?.textContent === "See this");
  click(host, '[data-cmd="link"]');
  const form = host.querySelector(".ne-link");
  expect(form.hidden).toBe(false);
  // A bare domain is valid here (the code adds https:). A url input would refuse to submit it.
  expect(form.querySelector("input").type).toBe("text");
  form.querySelector("input").value = "example.com";
  form.requestSubmit();
  await until(() => host.querySelector('.ne-body a[href="https://example.com"]'), "the link");
  expect(form.hidden).toBe(true);
  expect(editor().getAttributes("link").href).toBe("https://example.com");
});
