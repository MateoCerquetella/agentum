// WKWebView / WebKitGTK entry point. The host owns the files and the hub key;
// this file only turns bridge messages into promises and runs the shared sync.
// It is a classic script (not a module) because WebKitGTK refuses file://
// module loads without a custom scheme.

import "./main.js";
import { createSync } from "./sync.js";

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

  const editor = document.createElement("agentum-floatnote");
  editor.stylesheet = "./floatnote.css";

  let sync;
  function call(command, args) {
    const result = post(command, args);
    if (sync && ["write", "create", "delete", "restore"].includes(command)) {
      result.then(() => sync.poke(), () => {});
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
      editor.hostEvent(name, data);
    },
  };

  editor.bridge = { native: true, call };
  console.log("Mote webview: mounting");
  document.body.append(editor);
  sync = createSync({
    call,
    emit: (payload) => editor.hostEvent("sync", payload),
  });
  await editor.whenReady();
  console.log("Mote webview: ready");
  sync.start().catch(() => {});
})().catch((error) => {
  console.error("Mote webview failed", error);
  try {
    window.webkit.messageHandlers.bridge.postMessage(JSON.stringify({ id: -1, cmd: "log", args: { msg: String(error) } }));
  } catch {
    // The host is already gone.
  }
});
