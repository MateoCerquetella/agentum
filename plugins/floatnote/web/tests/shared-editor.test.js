import { afterEach, beforeAll, expect, test } from "bun:test";
import { Window } from "happy-dom";

let bundle;
let window;

beforeAll(async () => {
  const build = await Bun.build({
    entrypoints: [new URL("../src/main.js", import.meta.url).pathname],
    loader: { ".css": "text", ".html": "text" },
    format: "iife",
  });
  if (!build.success) throw new AggregateError(build.logs, "Floatnote bundle failed");
  bundle = await build.outputs[0].text();
});

afterEach(async () => {
  await window?.happyDOM.close();
});

async function until(predicate) {
  for (let tries = 0; tries < 100; tries++) {
    const value = predicate();
    if (value) return value;
    await new Promise((resolve) => setTimeout(resolve, 10));
  }
  throw new Error("Timed out waiting for Floatnote");
}

async function fixture(stylesheet, native) {
  window = new Window({ settings: {
    enableJavaScriptEvaluation: true,
    suppressInsecureJavaScriptEnvironmentWarning: true,
  } });
  window.eval(bundle);
  const note = { id: "entry", md: "# Before", mtime: 10 };
  const writes = [];
  const others = new Map();
  const host = window.document.createElement("agentum-floatnote");
  host.stylesheet = stylesheet;
  host.bridge = {
    ...(native ? { native: true } : {}),
    call: async (command, args) => {
      native?.push([command, args]);
      switch (command) {
        case "ready": return { appearance: "light", state: {} };
        case "list": return [{ ...note, title: "Before", body: note.md }];
        case "read": return { ...note };
        case "write":
          writes.push(args);
          if (args.id !== note.id) {
            others.set(args.id, args.md);
            return { mtime: 1 };
          }
          if (args.mtime !== note.mtime) return { conflict: { ...note } };
          note.md = args.md;
          note.mtime++;
          return { mtime: note.mtime };
        default: return null;
      }
    },
  };
  window.document.body.append(host);
  const content = await until(() => host.shadowRoot.querySelector(".tiptap h1"));
  return { host, note, writes, others, content };
}

test("a note that diverged elsewhere keeps the draft and the other version, with no dialog", async () => {
  const { host, note, writes, others, content } = await fixture();
  expect(content.textContent).toBe("Before");
  expect(host.style.getPropertyValue("--ground")).toBe("#f4f5fa"); // Agentum's Glance, light
  expect(writes).toHaveLength(0);

  note.md = "# Synced edit";
  note.mtime = 11;
  const editor = host.shadowRoot.querySelector(".tiptap").editor;
  editor.commands.setContent("# My draft", { contentType: "markdown" });
  await until(() => note.md === "# My draft\n\n");
  expect(host.shadowRoot.querySelector("dialog")).toBeNull();
  expect(writes[0]).toEqual({ id: "entry", md: "# My draft\n\n", mtime: 10 });
  expect([...others.values()]).toEqual(["# Synced edit"]);
  expect([...others.keys()][0]).toStartWith("entry conflict ");
  expect(writes.at(-1)).toEqual({ id: "entry", md: "# My draft\n\n", mtime: 11 });
});

test("a synced version that already holds the draft is taken as it is", async () => {
  const { host, note, writes, others } = await fixture();
  note.md = "# Before, and more from the other computer";
  note.mtime = 12;
  const editor = host.shadowRoot.querySelector(".tiptap").editor;
  editor.commands.setContent("# Before, and more", { contentType: "markdown" });
  await until(() => editor.getMarkdown() === "# Before, and more from the other computer\n\n");
  expect(note.md).toBe("# Before, and more from the other computer");
  expect(writes).toHaveLength(1);
  expect(others.size).toBe(0);
});

test("a draft that already holds the synced version overwrites it without a copy", async () => {
  const { host, note, writes, others } = await fixture();
  note.mtime = 13; // touched elsewhere, same text
  const editor = host.shadowRoot.querySelector(".tiptap").editor;
  editor.commands.setContent("# Before\n\nand my next line", { contentType: "markdown" });
  await until(() => note.md.includes("my next line"));
  expect(writes.map((w) => w.mtime)).toEqual([10, 13]);
  expect(others.size).toBe(0);
});

test("the native webview can load the editor stylesheet from a bundled URL", async () => {
  const url = "data:text/css,:host{display:block}";
  const { host } = await fixture(url);
  const stylesheet = host.shadowRoot.querySelector('link[rel="stylesheet"]');
  expect(stylesheet?.getAttribute("href")).toBe(url);
  expect(host.shadowRoot.querySelector("style")).toBeNull();
});

test("the floating note wears any of the looks, picked from its own actions", async () => {
  const calls = [];
  const { host } = await fixture(undefined, calls);
  const root = host.shadowRoot;
  const rows = () => [...root.querySelectorAll("#palette-list li[data-i]")];
  const pick = (label) => {
    const row = rows().find((li) => li.querySelector(".label").textContent === label);
    row.dispatchEvent(new window.MouseEvent("click", { bubbles: true }));
  };
  root.getElementById("btn-actions").click();
  await until(() => rows().length);
  pick("Change Theme");
  await until(() => rows().some((li) => li.textContent.includes("Forest")));
  expect(rows().map((li) => li.querySelector(".label").textContent)).toEqual(["Glance", "Studio", "Lavender", "Ember", "Forest", "Notes", "Paperlike", "System", "Light", "Dark", "Look’s own", "Geist", "Inter", "System", "JetBrains Mono", "Geist Mono"]);
  // The list has the keys, and keeps them (the note's editor takes focus a frame later).
  await new Promise((resolve) => setTimeout(resolve, 60));
  expect(root.activeElement?.id).toBe("palette-input");
  pick("Forest");
  await until(() => host.style.getPropertyValue("--ground") === "#f5f9f4");
  // The list stays, to try the next one.
  pick("Dark");
  await until(() => host.style.getPropertyValue("--ground") === "#111916");
  expect(host.style.getPropertyValue("--font")).toContain("JetBrains Mono");
  // A font over the look's own; code in the note stays monospaced.
  pick("Inter");
  await until(() => host.style.getPropertyValue("--font").includes("Inter"));
  expect(host.style.getPropertyValue("--font-mono")).toContain("JetBrains Mono");
  expect(calls.filter(([c]) => c === "broadcast").map(([, a]) => [a.name, a.data])).toEqual([
    ["look", { theme: "forest", mode: "system", font: "" }], ["look", { theme: "forest", mode: "dark", font: "" }], ["look", { theme: "forest", mode: "dark", font: "inter" }],
  ]);
  // Change Font opens the same list, on the font it wears.
  root.getElementById("btn-actions").click();
  await until(() => rows().some((li) => li.textContent.includes("Change Font")));
  pick("Change Font");
  await until(() => rows().some((li) => li.textContent.includes("Forest")));
  expect(root.querySelector("#palette-list li.sel .label").textContent).toBe("Inter");
});
