const tag = "agentum-floatnote";
const settingsPath = "/api/p/floatnote";
const notesPath = "/api/floatnotes";
const trashPath = "/api/floatnotes-trash";
const launchPath = "/api/floatnote/launch";
const sessionKey = "agentum.floatnote.session";
const preferenceKeys = ["pinned", "zoom", "counter", "formatbar"];
const preferences = (state) => Object.fromEntries(preferenceKeys.map((key) => [key, state[key]]));

async function request(path, method = "GET", data) {
  const response = await fetch(path, {
    method,
    credentials: "same-origin",
    ...(data === undefined ? {} : {
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(data),
    }),
  });
  const payload = await response.json().catch(() => ({}));
  if (response.status === 409 && payload.note) return { conflict: payload.note };
  if (!response.ok) throw new Error(payload.error || `Floatnote request failed (${response.status}).`);
  return payload;
}

function makeBridge(host) {
  let savedPreferences;
  let preferenceQueue = Promise.resolve();
  return {
    storeDraft(id, value) {
      const key = `${sessionKey}.draft.${id}`;
      try {
        if (value) sessionStorage.setItem(key, JSON.stringify(value));
        else sessionStorage.removeItem(key);
      } catch {}
    },
    readDraft(id) {
      try { return JSON.parse(sessionStorage.getItem(`${sessionKey}.draft.${id}`) || "null"); }
      catch { return null; }
    },
    async call(command, args = {}) {
      const note = args.id ? `${notesPath}/${encodeURIComponent(args.id)}` : notesPath;
      switch (command) {
        case "ready": {
          const remote = await request(`${settingsPath}/read-preferences`, "POST");
          let session = {};
          try { session = JSON.parse(localStorage.getItem(sessionKey) || "{}"); } catch {}
          savedPreferences = JSON.stringify(preferences(remote.state));
          return { ...remote, state: { ...session, ...remote.state } };
        }
        case "list": return request(notesPath);
        case "read": return request(note);
        case "create": return (await request(notesPath, "POST", { md: "" })).id;
        case "write": return request(note, "PUT", { md: args.md, mtime: args.mtime });
        case "delete": return request(`${note}?mtime=${encodeURIComponent(args.mtime)}`, "DELETE");
        case "deleted": return request(trashPath);
        case "purge": return request(`${trashPath}/${encodeURIComponent(args.id)}`, "DELETE");
        case "restore": return (await request(`${trashPath}/${encodeURIComponent(args.id)}/restore`, "POST", {})).id;
        case "state": {
          const { current, history, historyPos } = args.state;
          localStorage.setItem(sessionKey, JSON.stringify({ current, history, historyPos }));
          const state = preferences(args.state);
          const next = JSON.stringify(state);
          preferenceQueue = preferenceQueue.catch(() => {}).then(async () => {
            if (next === savedPreferences) return;
            await request(`${settingsPath}/write-preferences`, "POST", state);
            savedPreferences = next;
          });
          return preferenceQueue;
        }
        case "zoom": host.style.setProperty("--font-px", `${14.7 * args.level}px`); return;
        case "copy": return navigator.clipboard.writeText(args.text);
        case "openUrl": {
          const url = new URL(args.url, location.origin);
          if (["https:", "http:", "mailto:"].includes(url.protocol)) window.open(url, "_blank", "noopener,noreferrer");
          return;
        }
        case "hide": host.closest("agentum-floatnote-panel")?.closeEditor(); return;
        default: throw new Error(`Unsupported Floatnote action ${command}.`);
      }
    },
  };
}

function button(text, action) {
  const element = document.createElement("button");
  element.type = "button";
  element.className = "btn";
  element.textContent = text;
  element.addEventListener("click", action);
  return element;
}

class FloatnotePanel extends HTMLElement {
  connectedCallback() {
    this.closeEditor();
  }

  disconnectedCallback() {
    clearInterval(this.refresh);
  }

  closeEditor() {
    clearInterval(this.refresh);
    this.launchTicket = null;
    const toolbar = document.createElement("div");
    toolbar.className = "floatnote-panel-toolbar";
    const close = document.createElement("a");
    close.className = "btn";
    close.textContent = "Back to Notes";
    close.href = "/notes";
    const link = document.createElement("a");
    link.className = "btn";
    link.textContent = "Open desktop app";
    link.href = "agentum-floatnote://open";
    const status = document.createElement("p");
    status.setAttribute("role", "status");
    status.hidden = true;
    link.addEventListener("click", () => {
      const random = crypto.getRandomValues(new Uint8Array(16));
      const ticket = Array.from(random, (byte) => byte.toString(16).padStart(2, "0")).join("");
      const url = new URL("agentum-floatnote://open");
      url.searchParams.set("origin", location.origin);
      url.searchParams.set("ticket", ticket);
      link.href = url;
      this.launchTicket = ticket;
      this.confirmLaunch(ticket, status);
    });
    const inline = button("Use quick panel", () => this.openEditor(toolbar, inline));
    toolbar.append(close, link, inline, status);
    this.replaceChildren(toolbar);
  }

  async confirmLaunch(ticket, status) {
    status.hidden = false;
    status.textContent = "Waiting for the desktop app…";
    const deadline = Date.now() + 8000;
    const active = () => status.isConnected && this.launchTicket === ticket;
    while (active() && Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 300));
      if (!active()) return;
      try {
        const result = await request(`${launchPath}/${encodeURIComponent(ticket)}`);
        if (result.opened) {
          if (active()) status.textContent = "Opened Floatnote on this machine.";
          return;
        }
      } catch {
        break;
      }
    }
    if (active()) status.textContent = "Desktop launch could not be confirmed. You can use the quick panel.";
  }

  async openEditor(toolbar, trigger) {
    trigger.disabled = true;
    try {
      await import("./editor-main.js");
      if (!this.isConnected) return;
      const editor = document.createElement(tag);
      editor.setAttribute("note", this.getAttribute("note") || "");
      editor.bridge = makeBridge(editor);
      editor.stylesheet = "/assets/floatnote.css";
      toolbar.replaceChildren(button("Close quick panel", () => editor.hostEvent("close")));
      this.append(editor);
      this.refresh = setInterval(() => {
        if (!document.hidden) editor.hostEvent("refresh");
      }, 15_000);
    } catch {
      trigger.textContent = "Retry loading quick panel";
      trigger.disabled = false;
    }
  }
}

customElements.define("agentum-floatnote-panel", FloatnotePanel);

// The Notes app's editor. The element is defined here (this file loads with every page) and the
// editor itself, with TipTap, loads the first time a note opens.
class NoteEditor extends HTMLElement {
  static observedAttributes = ["note", "mtime"];

  connectedCallback() {
    if (this.instance || this.loading) return;
    const token = (this.token = {});
    this.loading = import("./editor-main.js").then((module) => {
      if (this.token !== token || !this.isConnected) return null;
      this.instance = module.mountNoteEditor(this);
      return this.instance;
    }).catch(() => {
      this.loading = null;
      this.textContent = "Couldn't load the editor. Reload the page to try again.";
      this.dispatchEvent(new CustomEvent("notestate", { bubbles: true, detail: { state: "error", message: "Couldn't load the editor." } }));
      return null;
    });
  }

  disconnectedCallback() {
    this.token = null;
    this.loading = null;
    this.instance?.dispose();
    this.instance = null;
  }

  attributeChangedCallback(name, previous, value) {
    if (previous !== value) this.instance?.attribute(name, value);
  }

  async ready() {
    return this.instance || (await this.loading) || null;
  }

  /** Save what's typed. */
  async flush() {
    return (await this.ready())?.flush() ?? true;
  }

  /** Replace the note's text (and save it). */
  async setMarkdown(md) {
    return (await this.ready())?.setMarkdown(md);
  }

  /** Move the open note to Recently Deleted. */
  async trash() {
    return (await this.ready())?.trash();
  }

  /** The open note's Markdown, as typed (empty before the editor loads). */
  get markdown() {
    return this.instance?.markdown ?? "";
  }

  async focusEditor() {
    (await this.ready())?.focus();
  }
}

customElements.define("agentum-note-editor", NoteEditor);

// Notes offline (the service worker's offline.js): edits made without the hub go out as soon as
// the network or the app is back, and the Notes page hears whether it's offline (a `notesoffline`
// event; the last word is kept in `agentumNotesOffline`).
if (navigator.serviceWorker) {
  const tell = (type) => navigator.serviceWorker.controller?.postMessage({ type });
  addEventListener("online", () => tell("agentum:notes-wake"));
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) tell("agentum:notes-wake");
  });
  navigator.serviceWorker.addEventListener("message", (event) => {
    if (event.data?.type !== "agentum:notes-offline") return;
    window.agentumNotesOffline = { offline: !!event.data.offline, pending: event.data.pending || 0 };
    dispatchEvent(new CustomEvent("notesoffline", { detail: window.agentumNotesOffline }));
  });
  navigator.serviceWorker.startMessages?.();
  navigator.serviceWorker.ready.then(() => tell("agentum:notes-state")).catch(() => {});
}
