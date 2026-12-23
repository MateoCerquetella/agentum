// WKWebView / WebKitGTK entry point. The host owns the files and the hub key;
// this file only turns bridge messages into promises and runs the shared sync.
// It is a classic script (not a module) because WebKitGTK refuses file://
// module loads without a custom scheme.
//
// One bundle, two windows of the same app:
// - notes.html (<html data-mode="notes">): the Notes app (app.js). It runs the hub sync, and
//   tells the floating note what changed (`broadcast` → its `sync` event).
// - index.html: the floating quick note (main.js). It tells the Notes window when it wrote a
//   note (`broadcast` → `changed`), which lists again and pokes the sync.

import "./main.js";
import { mountNotesApp } from "./app.js";
import { createSync } from "./sync.js";
import { applyPageLook, fetchLook, isDark, normalLook, rememberLook, saveLook, savedLook, tokens } from "./look.js";

const MUTATING = ["write", "create", "delete", "restore"];

(async () => {
  const pending = new Map();
  let sequence = 0;

  function post(command, args = {}) {
    return new Promise((resolve, reject) => {
      const id = ++sequence;
      pending.set(id, { resolve, reject });
      window.webkit.messageHandlers.bridge.postMessage(JSON.stringify({ id, cmd: command, args }));
    });
  }

  window.addEventListener("error", (event) => {
    post("log", { msg: `${event.message} @${event.filename}:${event.lineno}` }).catch(() => {});
  });
  window.addEventListener("unhandledrejection", (event) => {
    post("log", { msg: `unhandled rejection: ${event.reason}` }).catch(() => {});
  });

  const notesWindow = document.documentElement.dataset.mode === "notes";
  let sync;
  let deliver = () => {};

  /** The bridge, telling the other window (and the sync) about every write. */
  function call(command, args = {}) {
    const result = post(command, args);
    if (MUTATING.includes(command)) {
      result.then((value) => {
        const id = typeof value === "string" ? value : args.id;
        if (notesWindow) {
          sync?.poke();
          post("broadcast", { name: "sync", data: { ids: id ? [id] : [] } }).catch(() => {});
        } else {
          post("broadcast", { name: "changed", data: { ids: id ? [id] : [] } }).catch(() => {});
        }
      }, () => {});
    }
    return result;
  }

  window.__bridge = {
    resolve(id, ok, value) {
      const waiter = pending.get(id);
      if (!waiter) return;
      pending.delete(id);
      if (ok) waiter.resolve(value);
      else waiter.reject(new Error(value));
    },
    event(name, data) {
      deliver(name, data);
    },
  };

  if (notesWindow) {
    // This computer's look: the one kept from last time at once, then the hub's (on start and on focus).
    const system = matchMedia("(prefers-color-scheme: dark)");
    let look = savedLook();
    const wear = () => {
      const dark = isDark(look, system.matches);
      applyPageLook(look, dark);
      // The window behind the page (the Mac app paints it before the page does) in the same colour.
      post("look", { ground: tokens(look, dark).bg }).catch(() => {});
      // Native chrome (title bar, menus) follows Agentum's mode too, not a local override.
      post("state", { state: { appearance: look.mode } }).catch(() => {});
    };
    const storeLook = (next, tell = true) => {
      const clean = normalLook(next);
      const changed = clean.theme !== look.theme || clean.mode !== look.mode || clean.font !== look.font;
      look = rememberLook(clean);
      wear();
      if (changed && tell) post("broadcast", { name: "look", data: look }).catch(() => {});
    };
    wear();
    system.addEventListener("change", wear);
    const refreshLook = () => fetchLook(call).then((l) => { if (l) storeLook(l); }, () => {});
    refreshLook();
    window.addEventListener("focus", refreshLook);
    console.log("Agentum Notes: mounting the Notes window");
    const app = mountNotesApp(document.body, {
      call,
      getTheme: () => look,
      // The Sync button: notes both ways (a full resync), then this computer's theme.
      syncNow: async () => {
        if (!sync) throw new Error("Agentum Notes is still starting.");
        const result = await sync.syncNow();
        await refreshLook();
        return result;
      },
      // Connect to Agentum from here: the host checks the code against the hub, saves it and
      // restarts connected.
      connect: ({ origin, key }) => call("connect", { origin, key }),
      setTheme: async (picked) => {
        // Worn at once; again after the hub has it, in case an older answer came in between.
        storeLook(picked);
        storeLook(await saveLook(call, picked));
        return true;
      },
    });
    deliver = (name, data) => {
      if (name === "changed") sync?.poke();
      // Picked in the quick note, which wears it already (and tells the hub).
      if (name === "look") return storeLook(data, false);
      app.event(name === "changed" ? "sync" : name, data);
    };
    sync = createSync({
      call,
      emit: (payload) => {
        app.event("sync", payload);
        // The floating note shows the sync state, and reloads a note pulled from the hub.
        post("broadcast", { name: "sync", data: payload }).catch(() => {});
      },
    });
    await app.ready;
    // Tells the host this window can take events (File › New Note, `changed`).
    await post("ready").catch(() => {});
    console.log("Agentum Notes: Notes window ready");
    sync.start().catch(() => {});
    return;
  }

  const editor = document.createElement("agentum-floatnote");
  editor.stylesheet = "./floatnote.css";
  deliver = (name, data) => editor.hostEvent(name, data);
  editor.bridge = { native: true, call };
  console.log("Agentum Notes: mounting the quick note");
  document.body.append(editor);
  await editor.whenReady();
  console.log("Agentum Notes: quick note ready");
})().catch((error) => {
  console.error("Agentum Notes failed", error);
  try {
    window.webkit.messageHandlers.bridge.postMessage(JSON.stringify({ id: -1, cmd: "log", args: { msg: String(error) } }));
  } catch {
    // The host is already gone.
  }
});
