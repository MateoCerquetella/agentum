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

async function fixture(stylesheet) {
  window = new Window({ settings: {
    enableJavaScriptEvaluation: true,
    suppressInsecureJavaScriptEnvironmentWarning: true,
  } });
  window.eval(bundle);
  const note = { id: "entry", md: "# Before", mtime: 10 };
  const writes = [];
  const host = window.document.createElement("agentum-floatnote");
  host.stylesheet = stylesheet;
  host.bridge = {
    call: async (command, args) => {
      switch (command) {
        case "ready": return { appearance: "light", state: {} };
        case "list": return [{ ...note, title: "Before", body: note.md }];
        case "read": return { ...note };
        case "write":
          writes.push(args);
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
  return { host, note, writes, content };
}

test("the shared editor supplies the base mtime and can keep a stale draft", async () => {
  const { host, note, writes, content } = await fixture();
  expect(content.textContent).toBe("Before");
  expect(host.style.getPropertyValue("--ground")).toBe("#F7F8FA");
  expect(writes).toHaveLength(0);

  note.md = "# Synced edit";
  note.mtime = 11;
  const editor = host.shadowRoot.querySelector(".tiptap").editor;
  editor.commands.setContent("# My draft", { contentType: "markdown" });
  const dialog = await until(() => host.shadowRoot.querySelector("dialog[open]"));
  expect(editor.getMarkdown()).toBe("# My draft\n\n");
  expect(writes).toEqual([{ id: "entry", md: "# My draft\n\n", mtime: 10 }]);

  dialog.close("mine");
  await until(() => writes.length === 2);
  expect(writes[1]).toEqual({ id: "entry", md: "# My draft\n\n", mtime: 11 });
  expect(note.md).toBe("# My draft\n\n");
});

test("choosing the synced copy leaves it intact", async () => {
  const { host, note, writes } = await fixture();
  note.md = "# Synced copy";
  note.mtime = 12;
  const editor = host.shadowRoot.querySelector(".tiptap").editor;
  editor.commands.setContent("# My draft", { contentType: "markdown" });
  const dialog = await until(() => host.shadowRoot.querySelector("dialog[open]"));
  dialog.close("remote");
  await until(() => editor.getMarkdown() === "# Synced copy\n\n");
  expect(note.md).toBe("# Synced copy");
  expect(writes).toHaveLength(1);
});

test("the native webview can load the editor stylesheet from a bundled URL", async () => {
  const url = "data:text/css,:host{display:block}";
  const { host } = await fixture(url);
  const stylesheet = host.shadowRoot.querySelector('link[rel="stylesheet"]');
  expect(stylesheet?.getAttribute("href")).toBe(url);
  expect(host.shadowRoot.querySelector("style")).toBeNull();
});
