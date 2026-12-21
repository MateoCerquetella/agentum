// The service worker's copy of offline Notes (offline.js), built by build-web.sh as
// /notes-offline.js and loaded by crates/agentum/public/sw.js with importScripts.
import { cacheStore, notesOffline } from "./offline.js";

self.agentumNotesOffline = notesOffline({
  fetch: (path, init) => fetch(path, init),
  store: cacheStore(caches),
  onLine: () => self.navigator.onLine !== false,
  // Open pages show it in Notes (offline, and how many edits wait).
  tell: (state) => {
    self.clients.matchAll({ type: "window" }).then((pages) => {
      for (const page of pages) page.postMessage({ type: "agentum:notes-offline", ...state });
    });
  },
});
