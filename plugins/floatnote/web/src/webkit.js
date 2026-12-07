// WKWebView / WebKitGTK entry point. The host owns the files and the hub key;
// this file only turns bridge messages into promises and runs the shared sync.

import "./main.js";
import { createSync } from "./sync.js";

const pending = new Map();
let sequence = 0;

function post(command, args = {}) {
  return new Promise((resolve, reject) => {
    const id = ++sequence;
    pending.set(id, { resolve, reject });
    window.webkit.messageHandlers.bridge.postMessage(JSON.stringify({ id, cmd: command, args }));
  });
}

const editor = document.createElement("agentum-floatnote");
editor.stylesheet = "./floatnote.css";

let sync;
function call(command, args) {
  const result = post(command, args);
  if (sync && ["write", "create", "delete", "restore"].includes(command)) {
    result.then(() => sync.kick(), () => {});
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
document.body.append(editor);
sync = createSync({
  call,
  emit: (payload) => editor.hostEvent("sync", payload),
});
await editor.whenReady();
sync.start().catch(() => {});
