import "./main.js";

const { core, event } = window.__TAURI__;
const editor = document.createElement("agentum-floatnote");
editor.stylesheet = "./floatnote.css";
editor.bridge = {
  native: true,
  call(command, args) {
    if (command === "zoom") {
      editor.style.setProperty("--font-px", `${14.7 * args.level}px`);
      return Promise.resolve();
    }
    return core.invoke("editor_command", { request: { command, args: args || {} } });
  },
};
await event.listen("floatnote-window", ({ payload }) => editor.hostEvent(payload));
await event.listen("floatnote-preferences", ({ payload }) => editor.hostEvent("preferences", payload));
document.body.append(editor);
await editor.whenReady();
await core.invoke("window_ready");
