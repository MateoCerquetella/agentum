import { afterEach, beforeAll, expect, test } from "bun:test";
import { Window } from "happy-dom";

// The desktop Notes app (app.js) against a fake host bridge, as the Agentum Notes Mac and Linux hosts answer it.
const w = new Window({ url: "file:///agentum-notes/notes.html" });
Object.assign(globalThis, {
  window: w, document: w.document, navigator: w.navigator, location: w.location, Node: w.Node, HTMLElement: w.HTMLElement,
  getComputedStyle: w.getComputedStyle.bind(w), MutationObserver: w.MutationObserver, DOMParser: w.DOMParser, Element: w.Element,
  Text: w.Text, DocumentFragment: w.DocumentFragment, CustomEvent: w.CustomEvent, requestAnimationFrame: (f) => setTimeout(f, 0),
});
let mountNotesApp, section, plain, describe;
beforeAll(async () => {
  ({ mountNotesApp, section, plain, describe } = await import("../src/app.js"));
});

afterEach(() => { document.body.innerHTML = ""; });

async function until(predicate, what) {
  for (let tries = 0; tries < 300; tries++) {
    const value = predicate();
    if (value) return value;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  throw new Error(`Timed out waiting for ${what}`);
}

const now = Date.now() / 1000;
function host(initial) {
  const notes = new Map(initial.map(([id, md, age = 0]) => [id, { md, mtime: now - age }]));
  const trash = new Map();
  const calls = [];
  let made = 0;
  const entry = (id, n) => ({ id, title: n.md.split("\n")[0], sub: "", body: n.md, mtime: n.mtime });
  async function call(cmd, args = {}) {
    calls.push([cmd, args]);
    switch (cmd) {
      case "list": return [...notes].map(([id, n]) => entry(id, n));
      case "deleted": return [...trash].map(([id, n]) => entry(id, n));
      case "read": { const n = notes.get(args.id); return { id: args.id, md: n?.md ?? "", mtime: n?.mtime ?? 0 }; }
      case "write": {
        const n = notes.get(args.id);
        if (args.mtime !== undefined && n && n.mtime !== args.mtime) return { conflict: { id: args.id, md: n.md, mtime: n.mtime } };
        const mtime = Math.max(Date.now() / 1000, (n?.mtime ?? 0) + 1);
        notes.set(args.id, { md: args.md, mtime });
        return { id: args.id, mtime };
      }
      case "create": { const id = `new ${++made}`; notes.set(id, { md: "", mtime: Date.now() / 1000 }); return id; }
      case "delete": { trash.set(args.id, notes.get(args.id)); notes.delete(args.id); return true; }
      case "purge": { if (!trash.delete(args.id)) throw new Error("no such deleted note"); return true; }
      case "restore": { notes.set(args.id, trash.get(args.id)); trash.delete(args.id); return args.id; }
      default: return true;
    }
  }
  return { notes, trash, calls, call, edit: (id, md) => notes.set(id, { md, mtime: notes.get(id).mtime + 5 }) };
}

function mount(fake, options = {}) {
  const root = document.createElement("div");
  document.body.append(root);
  const app = mountNotesApp(root, { call: fake.call, narrow: () => false, mac: false, quietMs: 20, maxWaitMs: 200, ...options });
  const titles = () => [...root.querySelectorAll(".nd-row-title")].map((el) => el.textContent);
  const editorText = () => root.querySelector(".ne-body .tiptap")?.textContent ?? "";
  const editor = () => root.querySelector(".ne-body .tiptap")?.editor;
  const click = (selector) => root.querySelector(selector).dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  return { root, app, titles, editorText, editor, click };
}

test("lists the notes newest first under Apple Notes' date sections and opens the newest", async () => {
  const fake = host([["groceries", "# Groceries\n\n- [ ] milk", 60], ["trip", "Trip to Mendoza\n\nBook the **bus**", 3 * 86400], ["old", "Ideas", 400 * 86400]]);
  const { root, titles, editorText } = mount(fake);
  await until(() => titles().length === 3, "the list");
  expect(titles()).toEqual(["Groceries", "Trip to Mendoza", "Ideas"]);
  expect([...root.querySelectorAll(".nd-sec")].map((el) => el.textContent)[0]).toBe("Today");
  expect(root.querySelector(".nd-row-preview").textContent).toBe("milk");
  await until(() => editorText().includes("milk"), "the newest note open");
  expect(root.querySelector('.nd-row[aria-selected="true"]').dataset.id).toBe("groceries");
});

test("typing saves once you pause, and the list shows the new title", async () => {
  const fake = host([["a", "First", 10]]);
  const { titles, editor } = mount(fake);
  await until(() => editor()?.isEditable && editor().getText().includes("First"), "the note");
  fake.calls.length = 0;
  editor().commands.setContent("Renamed\n\nmore", { contentType: "markdown" });
  await until(() => titles()[0] === "Renamed", "the new title");
  expect(fake.calls.filter(([cmd]) => cmd === "write").length).toBe(1);
  expect(fake.notes.get("a").md).toContain("Renamed");
});

test("a new note is created on the host, and dropped again if you leave it empty", async () => {
  const fake = host([["a", "First", 10]]);
  const { root, titles, editor, click } = mount(fake);
  await until(() => titles().length === 1, "the list");
  click('.nd-head [data-act="new"]');
  await until(() => titles()[0] === "New Note", "the new note listed");
  expect(fake.notes.has("new 1")).toBe(true);
  await until(() => editor()?.isEditable && root.querySelector('.nd-row[aria-selected="true"]')?.dataset.id === "new 1", "the new note open");
  root.querySelector('.nd-row[data-id="a"]').dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  await until(() => !fake.notes.has("new 1"), "the empty note deleted");
  expect(titles()).toEqual(["First"]);
});

test("delete sends the note to Recently Deleted, and Recover brings it back", async () => {
  const fake = host([["a", "Keep me", 10], ["b", "Bin me", 5]]);
  const { root, titles, editorText, click } = mount(fake);
  await until(() => editorText().includes("Bin me"), "the newest note");
  click('[data-act="delete"]');
  await until(() => fake.trash.has("b"), "the delete");
  await until(() => titles().join() === "Keep me", "the list without it");
  click('[data-act="trash"]');
  await until(() => root.querySelector(".nd-title h1").textContent === "Recently Deleted" && titles().join() === "Bin me", "the trash");
  click('.nd-row[data-id="b"]');
  expect(root.querySelector(".nd-deleted").hidden).toBe(false);
  click('[data-act="recover"]');
  await until(() => fake.notes.has("b") && root.querySelector(".nd-title h1").textContent === "Notes", "the recovery");
  await until(() => editorText().includes("Bin me"), "the recovered note open");
});

test("a note changed by the floating note or the hub reloads when you're not typing in it", async () => {
  const fake = host([["a", "Version one", 10]]);
  const { app, editorText } = mount(fake);
  await until(() => editorText().includes("Version one"), "the note");
  fake.edit("a", "Version two");
  app.event("sync", { ids: ["a"] });
  await until(() => editorText().includes("Version two"), "the newer version");
});

test("Float saves the note first, then hands it to the floating window", async () => {
  const fake = host([["a", "Float me", 10]]);
  const { click, editorText } = mount(fake);
  await until(() => editorText().includes("Float me"), "the note");
  click('[data-act="float"]');
  await until(() => fake.calls.some(([cmd]) => cmd === "float"), "the float call");
  expect(fake.calls.find(([cmd]) => cmd === "float")[1]).toEqual({ id: "a" });
});

test("the theme menu offers every look and font, and changes them and the mode", async () => {
  const fake = host([["a", "First", 10]]);
  let look = { theme: "glance", mode: "system" };
  const chosen = [];
  const mounted = mount(fake, {
    getTheme: () => look,
    setTheme: async (picked) => {
      look = picked;
      chosen.push([picked.theme, picked.mode, picked.font]);
      return true;
    },
  });
  await until(() => mounted.titles().length === 1, "the list");
  const button = mounted.root.querySelector('[data-act="theme"]');
  const menu = mounted.root.querySelector(".nd-theme");
  expect(button.hidden).toBe(false);
  expect(menu.hidden).toBe(true);
  button.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  expect(menu.hidden).toBe(false);
  expect(menu.querySelector('[data-look="glance"]').getAttribute("aria-checked")).toBe("true");
  expect(menu.querySelector('[data-mode="system"]').getAttribute("aria-checked")).toBe("true");
  menu.querySelector('[data-look="studio"]').dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  await until(() => chosen.length === 1, "the look change");
  expect(chosen[0]).toEqual(["studio", "system", ""]);
  expect(menu.hidden).toBe(true);
  button.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  expect(menu.querySelector('[data-look="studio"]').getAttribute("aria-checked")).toBe("true");
  menu.querySelector('[data-mode="dark"]').dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  await until(() => chosen.length === 2, "the mode change");
  expect(chosen[1]).toEqual(["studio", "dark", ""]);
  expect(button.title).toBe("Theme: Studio · Dark");
  button.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  expect([...menu.querySelectorAll("[data-look]")].map((b) => b.textContent)).toEqual(["Glance", "Studio", "Lavender", "Ember", "Forest", "Notes", "Paperlike"]);
  menu.querySelector('[data-look="ember"]').dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  await until(() => chosen.length === 3, "Ember");
  expect(chosen[2]).toEqual(["ember", "dark", ""]);
  button.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  const fonts = [...menu.querySelectorAll("[data-font]")];
  expect(fonts.map((b) => b.textContent)).toEqual(["Look’s own", "Geist", "Inter", "System", "JetBrains Mono", "Geist Mono"]);
  expect(fonts[0].getAttribute("aria-checked")).toBe("true");
  expect(fonts[2].style.fontFamily).toContain("Inter");
  fonts[2].dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  await until(() => chosen.length === 4, "the font change");
  expect(chosen[3]).toEqual(["ember", "dark", "inter"]);
  // And back to the look's own.
  button.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  expect(fonts[2].getAttribute("aria-checked")).toBe("true");
  fonts[0].dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  await until(() => chosen.length === 5, "the look's own font");
  expect(chosen[4]).toEqual(["ember", "dark", ""]);
  expect(button.title).toBe("Theme: Ember · Dark");
});

test("the Sync button syncs now, lists what came in, and says why when it can't", async () => {
  const fake = host([["a", "First", 10]]);
  let fail = null;
  let runs = 0;
  const mounted = mount(fake, {
    syncNow: async () => {
      runs++;
      if (fail) throw new Error(fail);
      fake.notes.set("b", { md: "From mars", mtime: now });
      return { ids: ["b"], conflicts: 0 };
    },
  });
  await until(() => mounted.titles().length === 1, "the list");
  const button = mounted.root.querySelector('[data-act="sync"]');
  const toast = mounted.root.querySelector(".nd-toast");
  expect(button.hidden).toBe(false);
  button.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  await until(() => mounted.titles().includes("From mars"), "the pulled note");
  await until(() => !toast.hidden, "the toast");
  expect(toast.textContent).toBe("Synced notes and theme: 1 note updated.");
  expect(button.disabled).toBe(false);
  fail = "The hub refused this device key.";
  button.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  await until(() => toast.textContent.startsWith("Couldn't"), "the error");
  expect(toast.textContent).toBe("Couldn't sync. The hub refused this device key.");
  expect(runs).toBe(2);
  mounted.app.event("sync", { state: "offline" });
  expect(button.dataset.state).toBe("offline");
  expect(button.title).toContain("Can't reach Agentum");
});

test("the Sync button names the note that is too large to sync", async () => {
  const fake = host([["a", "Trip photos", 10], ["b", "Second", 9]]);
  const mounted = mount(fake, { syncNow: async () => ({ ids: [], conflicts: 0, refused: [{ id: "a", why: "This note is too large to sync." }] }) });
  await until(() => mounted.titles().length === 2, "the list");
  const toast = mounted.root.querySelector(".nd-toast");
  const button = mounted.root.querySelector('[data-act="sync"]');
  button.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  await until(() => !toast.hidden && toast.textContent.includes("only stays"), "the toast");
  expect(toast.textContent).toBe("Synced, but “Trip photos” only stays on this computer: This note is too large to sync.");
  mounted.app.event("sync", { state: "partial" });
  expect(button.title).toContain("except for a large note");
});

test("without a sync the Sync button is hidden", async () => {
  const fake = host([["a", "First", 10]]);
  const { root, titles } = mount(fake);
  await until(() => titles().length === 1, "the list");
  expect(root.querySelector('[data-act="sync"]').hidden).toBe(true);
});

test("Check for Updates installs the newest release, then Restart to Update switches to it", async () => {
  const fake = host([["a", "First", 10]]);
  let onDisk = "notes-19";
  let next = null;
  const commands = [];
  const call = async (cmd, args) => {
    if (cmd === "version") return { running: "notes-19", installed: onDisk };
    if (cmd === "update") {
      commands.push(cmd);
      if (next instanceof Error) throw next;
      if (next) onDisk = next;
      return { running: "notes-19", installed: onDisk };
    }
    if (cmd === "restart") { commands.push(cmd); return true; }
    return fake.call(cmd, args);
  };
  const { root, titles } = mount({ ...fake, call });
  await until(() => titles().length === 1, "the list");
  const foot = root.querySelector(".nd-foot");
  const button = root.querySelector('[data-act="update"]');
  const toast = root.querySelector(".nd-toast");
  const press = () => button.dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  await until(() => !foot.hidden, "the footer");
  expect(root.querySelector(".nd-version").textContent).toBe("notes-19");
  expect(button.textContent).toBe("Check for Updates");

  press();
  await until(() => !toast.hidden, "the up-to-date toast");
  expect(toast.textContent).toBe("Agentum Notes is up to date (notes-19).");

  next = new Error("Couldn't reach GitHub.");
  press();
  await until(() => toast.textContent.startsWith("Couldn't"), "the error");
  expect(toast.textContent).toBe("Couldn't update. Couldn't reach GitHub.");

  next = "notes-20";
  press();
  await until(() => button.textContent === "Restart to Update", "the restart offer");
  expect(toast.textContent).toBe("notes-20 is installed. Restart to use it.");
  expect(root.querySelector(".nd-version").textContent).toBe("notes-20 ready");
  press();
  await until(() => commands.includes("restart"), "the restart");
  expect(commands).toEqual(["update", "update", "update", "restart"]);
});

test("an update the hourly job installed offers the restart right away; old hosts hide the footer", async () => {
  const fake = host([["a", "First", 10]]);
  const call = async (cmd, args) => cmd === "version" ? { running: "notes-19", installed: "notes-21" } : fake.call(cmd, args);
  const { root, titles } = mount({ ...fake, call });
  await until(() => titles().length === 1, "the list");
  await until(() => root.querySelector('[data-act="update"]').textContent === "Restart to Update", "the restart offer");
  document.body.innerHTML = "";
  const old = mount(host([["a", "First", 10]]));
  await until(() => old.titles().length === 1, "the list");
  expect(old.root.querySelector(".nd-foot").hidden).toBe(true);
});

test("search looks in the text, and titles lose their Markdown", async () => {
  const fake = host([["a", "Shopping\n\nbuy **bread**", 10], ["b", "Work", 20]]);
  const { root, titles } = mount(fake);
  await until(() => titles().length === 2, "the list");
  const input = root.querySelector(".nd-search input");
  input.value = "bread";
  input.dispatchEvent(new w.Event("input", { bubbles: true }));
  expect(titles()).toEqual(["Shopping"]);
  expect(root.querySelector(".nd-title h1").textContent).toBe("Search");
  expect(plain("## A **bold** [link](https://x.test) ==mark==")).toBe("A bold link mark");
  expect(section(now - 2 * 86400)).toBe("Previous 7 Days");
  expect(describe({ body: "Trip\n\nBook it.\n\n| Day | Plan |\n| --- | --- |\n| Fri | Bus |" })).toEqual({ title: "Trip", preview: "Book it." });
});

test("a connection code, the setup command or device.json all give the hub and key", async () => {
  const { parseConnectCode } = await import("../src/app.js");
  const key = "a".repeat(64);
  const want = { origin: "https://dash.cerq.lan", key };
  expect(parseConnectCode(`https://dash.cerq.lan/#agentum-notes-key=${key}`)).toEqual(want);
  expect(parseConnectCode(`  https://dash.cerq.lan#agentum-notes-key=${key}\n`)).toEqual(want);
  expect(parseConnectCode(`curl -fsSL -H 'Authorization: Bearer ${key}' 'https://dash.cerq.lan/api/floatnote-device/setup.sh?origin=https://dash.cerq.lan' | sh`)).toEqual(want);
  expect(parseConnectCode(JSON.stringify({ hub: { origin: "https://dash.cerq.lan", key } }))).toEqual(want);
  expect(parseConnectCode("https://dash.cerq.lan")).toBeNull();
  expect(parseConnectCode(`https://dash.cerq.lan/#agentum-notes-key=short`)).toBeNull();
  expect(parseConnectCode("hello")).toBeNull();
});

test("Sync when not connected opens Connect to Agentum, which connects with the pasted code", async () => {
  const fake = host([["a", "First", 10]]);
  const key = "b".repeat(64);
  const connected = [];
  let refuse = true;
  const mounted = mount(fake, {
    syncNow: async () => { throw new Error((await import("../src/sync.js")).NOT_CONNECTED); },
    connect: async (hub) => {
      if (refuse) { refuse = false; throw new Error("Agentum refused that code. Copy it again from Agentum (Plugins → Agentum Notes)."); }
      connected.push(hub);
    },
  });
  await until(() => mounted.titles().length === 1, "the list");
  const sheet = mounted.root.querySelector(".nd-connect");
  const input = sheet.querySelector('[name="code"]');
  const error = sheet.querySelector(".nd-connect-error");
  const submit = () => sheet.dispatchEvent(new w.Event("submit", { bubbles: true, cancelable: true }));
  mounted.app.event("sync", { state: "local" });
  mounted.click('[data-act="sync"]');
  expect(sheet.hidden).toBe(false);
  input.value = "not a code";
  submit();
  expect(error.textContent).toContain("isn't a connection code");
  input.value = `https://dash.cerq.lan/#agentum-notes-key=${key}`;
  submit();
  await until(() => error.textContent.includes("refused"), "the hub's refusal");
  expect(sheet.hidden).toBe(false);
  submit();
  await until(() => sheet.hidden, "connected");
  expect(connected).toEqual([{ origin: "https://dash.cerq.lan", key }]);
  expect(mounted.root.querySelector(".nd-toast").textContent).toContain("Connected to dash.cerq.lan");
  // A sync that finds no hub (the state wasn't known yet) opens it too.
  mounted.app.event("sync", { state: "synced" });
  mounted.click('[data-act="sync"]');
  await until(() => !sheet.hidden, "the sheet again");
});

test("editing a note low in the list keeps it in place; it moves up once you leave it", async () => {
  const fake = host([["new", "Newest", 10], ["mid", "Middle", 3600], ["old", "Oldest", 7200]]);
  const { root, titles, editor, click } = mount(fake);
  await until(() => titles().length === 3, "the list");
  click('.nd-row[data-id="old"]');
  await until(() => editor()?.isEditable && editor().getText().includes("Oldest"), "the old note open");
  editor().commands.setContent("Oldest, edited", { contentType: "markdown" });
  await until(() => fake.notes.get("old").md.includes("edited"), "the save");
  await until(() => titles()[2] === "Oldest, edited", "the new title in place");
  expect(titles()).toEqual(["Newest", "Middle", "Oldest, edited"]);
  click('.nd-row[data-id="mid"]');
  await until(() => titles()[0] === "Oldest, edited", "the edited note moved up");
});

test("Select Notes deletes several at once into Recently Deleted, and recovers them", async () => {
  const fake = host([["a", "Alpha", 10], ["b", "Bravo", 20], ["c", "Charlie", 30], ["d", "Delta", 40]]);
  const { root, titles, click } = mount(fake);
  await until(() => titles().length === 4, "the list");
  const rowClick = (id, init = {}) => root.querySelector(`.nd-row[data-id="${id}"]`).dispatchEvent(new w.MouseEvent("click", { bubbles: true, ...init }));
  click('[data-act="pick"]');
  expect(root.querySelector(".nd-pickbar").hidden).toBe(false);
  // The open note (Alpha) starts picked; Ctrl-click and Shift-click as in Apple Notes.
  rowClick("a");
  expect(root.querySelector(".nd-picked").textContent).toBe("Select notes");
  rowClick("b");
  rowClick("d", { shiftKey: true });
  expect(root.querySelector(".nd-picked").textContent).toBe("3 selected");
  expect([...root.querySelectorAll('.nd-row[aria-selected="true"]')].map((r) => r.dataset.id)).toEqual(["b", "c", "d"]);
  click('[data-act="pick-delete"]');
  await until(() => titles().length === 1, "three deleted");
  expect(titles()).toEqual(["Alpha"]);
  expect([...fake.trash.keys()].sort()).toEqual(["b", "c", "d"]);
  expect(root.querySelector(".nd-toast").textContent).toBe("Moved 3 notes to Recently Deleted (kept 30 days).");
  expect(root.querySelector(".nd-pickbar").hidden).toBe(true);
  // Recently Deleted shows how long each is kept, and recovers several too.
  click('[data-act="trash"]');
  await until(() => titles().length === 3, "the deleted notes");
  expect(root.querySelector(".nd-row-date").textContent).toMatch(/^(29|30) days$/);
  click('[data-act="pick"]');
  rowClick("b");
  rowClick("c", { ctrlKey: true });
  click('[data-act="pick-recover"]');
  await until(() => fake.trash.size === 1, "two recovered");
  expect(fake.notes.has("b") && fake.notes.has("c")).toBe(true);
});

test("Delete for good asks once more, then empties Recently Deleted: one, some or all", async () => {
  const fake = host([["a", "Alpha", 10]]);
  for (const id of ["b", "c", "d", "e"]) fake.trash.set(id, { md: `Old ${id}`, mtime: now });
  const { root, titles, click } = mount(fake);
  await until(() => titles().length === 1, "the list");
  const $ = (s) => root.querySelector(s);
  const rowClick = (id) => $(`.nd-row[data-id="${id}"]`).dispatchEvent(new w.MouseEvent("click", { bubbles: true }));
  expect($('[data-act="purge"]').hidden).toBe(true);
  click('[data-act="trash"]');
  await until(() => titles().length === 4, "the deleted notes");

  rowClick("b");
  click('[data-act="purge"]');
  expect($('[data-act="purge"]').textContent).toBe("Really delete it?");
  // Anything else takes the question back.
  rowClick("c");
  expect($('[data-act="purge"]').textContent).toBe("Delete for good");
  expect(fake.trash.size).toBe(4);
  click('[data-act="purge"]');
  click('[data-act="purge"]');
  await until(() => titles().length === 3, "one deleted for good");
  expect([...fake.trash.keys()]).toEqual(["b", "d", "e"]);
  expect($(".nd-toast").textContent).toBe("Deleted 1 note for good.");

  click('[data-act="pick"]');
  expect($('[data-act="pick-purge"]').textContent).toBe("Delete all");
  rowClick("b");
  expect($('[data-act="pick-purge"]').textContent).toBe("Delete 1");
  rowClick("b");
  click('[data-act="pick-purge"]');
  expect($('[data-act="pick-purge"]').textContent).toBe("Really delete 3?");
  expect($('[data-act="pick-recover"]').hidden).toBe(true);
  click('[data-act="pick-purge"]');
  await until(() => fake.trash.size === 0, "all deleted for good");
  expect(fake.notes.has("a")).toBe(true);
  // Among the notes, picking only offers Recently Deleted.
  click('[data-act="notes"]');
  click('[data-act="pick"]');
  expect($('[data-act="pick-purge"]').hidden).toBe(true);
});

test("Ctrl-click starts picking with the open note, and Escape stops it", async () => {
  const fake = host([["a", "Alpha", 10], ["b", "Bravo", 20]]);
  const { root, titles } = mount(fake);
  await until(() => titles().length === 2, "the list");
  root.querySelector('.nd-row[data-id="b"]').dispatchEvent(new w.MouseEvent("click", { bubbles: true, ctrlKey: true }));
  expect(root.querySelector(".nd-picked").textContent).toBe("2 selected");
  document.dispatchEvent(new w.KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  expect(root.querySelector(".nd-pickbar").hidden).toBe(true);
  expect(root.querySelector(".nd-check")).toBeNull();
});
