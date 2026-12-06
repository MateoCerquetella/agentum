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
let trace = false;
await event.listen("floatnote-window", ({ payload }) => {
  editor.hostEvent(payload);
  // The second frame callback runs after the first frame with the note has been painted.
  if (trace && payload === "shown") requestAnimationFrame(() => requestAnimationFrame(() => core.invoke("painted")));
});
await event.listen("floatnote-preferences", ({ payload }) => editor.hostEvent("preferences", payload));
await event.listen("floatnote-sync", ({ payload }) => editor.hostEvent("sync", payload));
document.body.append(editor);
await editor.whenReady();
trace = await core.invoke("window_ready");
