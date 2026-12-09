// Notes sync for the native Mote hosts. The Markdown files stay the working
// copy; the hub keeps a revision per note. This mirrors apps/floatnote's Rust
// engine: pull deltas, push dirty notes, long-poll for changes, and keep the
// older draft as its own note when both sides changed at once.
const API = "/api/floatnote-device";
const MAX_BACKOFF = 30_000;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function sha256(text) {
  const bytes = new TextEncoder().encode(text);
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

function stamp(date = new Date()) {
  const pad = (value) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}.${pad(date.getMinutes())}.${pad(date.getSeconds())}`;
}

/**
 * Start syncing the native editor's notes through the hub.
 *
 * `call` is the editor bridge; the host answers `hub`, `hubFetch`,
 * `syncLoad`, `syncSave`, `hash`, and the usual note commands. `hubFetch`
 * keeps the device key in the host so the web view never sees it.
 */
export function createSync({ call, emit = () => {}, waitSeconds = 20, pollMs = 2000 }) {
  let journal = { cursor: 0, notes: {} };
  let enabled = false;
  let stopped = false;
  let chain = Promise.resolve();
  let timer = null;
  let kickTimer = null;
  let backoff = 2000;
  let last = null;

  function report(state, ids = [], conflicts = 0) {
    if (last && last.state === state && last.conflicts === conflicts && ids.length === 0) return;
    last = { state, conflicts };
    try {
      emit({ state, ids, conflicts });
    } catch {
      // The window may already be gone.
    }
  }

  function serialize(work) {
    const run = chain.then(work, work);
    chain = run.catch(() => {});
    return run;
  }

  async function hashOf(md) {
    try {
      return await sha256(md ?? "");
    } catch {
      return String(await call("hash", { md: md ?? "" }));
    }
  }

  async function request(method, path, { query, body, timeout } = {}) {
    const response = await call("hubFetch", { method, path: `${API}${path}`, query, body, timeout });
    if (!response || typeof response.status !== "number") throw new Error("The hub did not answer.");
    if (response.status === 401 || response.status === 403) throw new Error("The hub refused this device key.");
    if (response.status >= 500) throw new Error(response.body?.error || `The hub failed (${response.status}).`);
    return response;
  }

  async function save() {
    await call("syncSave", { journal });
  }

  function clean(id, hash) {
    const state = journal.notes[id];
    return !!state && !state.deleted && state.hash === hash;
  }

  async function readLocal(id) {
    try {
      const note = await call("read", { id });
      if (!note || (note.mtime === 0 && !note.md)) return null;
      return note;
    } catch {
      return null;
    }
  }

  async function writeLocal(id, md) {
    // No base mtime: sync is the writer here, and a racing local edit is
    // caught by the next pass (it sees a clean note whose contents moved).
    const result = await call("write", { id, md });
    if (result?.conflict) throw new Error("The local note changed while it was being synced.");
  }

  async function dropLocal(id, mtime) {
    try {
      await call("delete", { id, ...(mtime ? { mtime } : {}) });
    } catch {
      // Already gone, or changed under us; the next pass reconciles it.
    }
  }

  async function conflictCopy(id, md) {
    if (!md.trim()) return;
    const listed = await call("list").catch(() => []);
    const existing = new Set((listed || []).map((note) => note.id));
    const base = `${id} conflict ${stamp()}`.slice(0, 180);
    let copy = base;
    for (let n = 2; existing.has(copy); n++) copy = `${base} ${n}`;
    await call("write", { id: copy, md });
  }

  async function resolveConflict(id, localMd, remote) {
    if (!remote) throw new Error("The hub sent an invalid conflict.");
    if (remote.deleted) {
      if (localMd.trim()) await conflictCopy(id, localMd);
      await dropLocal(id);
      journal.notes[id] = { rev: Number(remote.rev) || 0, hash: "", deleted: true };
      return 1;
    }
    if (localMd.trim()) await conflictCopy(id, localMd);
    await writeLocal(id, remote.md);
    journal.notes[id] = {
      rev: Number(remote.rev) || 0,
      hash: remote.hash || await hashOf(remote.md),
      deleted: false,
    };
    return 1;
  }

  async function apply(changes) {
    const ids = [];
    let conflicts = 0;
    for (const change of changes) {
      if (!change || typeof change.id !== "string") continue;
      // This device already holds this revision, usually the echo of its own
      // save. Comparing it against newer typing would split a conflict copy.
      const known = journal.notes[change.id];
      if (known && known.rev >= (Number(change.rev) || 0) && known.deleted === !!change.deleted) continue;
      if (change.deleted) {
        const local = await readLocal(change.id);
        if (local && clean(change.id, local.hash || await hashOf(local.md))) {
          await dropLocal(change.id, local.mtime);
        }
        journal.notes[change.id] = { rev: Number(change.rev) || 0, hash: "", deleted: true };
        ids.push(change.id);
        continue;
      }
      const response = await request("GET", `/notes/${encodeURIComponent(change.id)}`);
      if (response.status === 404 || response.status === 410) {
        journal.notes[change.id] = { rev: Number(change.rev) || 0, hash: "", deleted: true };
        ids.push(change.id);
        continue;
      }
      if (response.status !== 200) throw new Error(response.body?.error || "The hub refused a note.");
      const remote = response.body;
      const remoteHash = remote.hash || await hashOf(remote.md);
      const local = await readLocal(change.id);
      const localHash = local ? local.hash || await hashOf(local.md) : "";
      const wasClean = local && clean(change.id, localHash);
      if (local) {
        if (wasClean) {
          if (local.md !== remote.md) {
            await writeLocal(change.id, remote.md);
            ids.push(change.id);
          }
        } else if (localHash === remoteHash) {
          // Same content on both sides, usually the first sync: take the revision.
        } else {
          await conflictCopy(change.id, local.md);
          await writeLocal(change.id, remote.md);
          ids.push(change.id);
          conflicts++;
        }
      } else {
        await writeLocal(change.id, remote.md);
        ids.push(change.id);
      }
      journal.notes[change.id] = {
        rev: Math.max(Number(remote.rev) || 0, Number(change.rev) || 0),
        hash: remoteHash,
        deleted: false,
      };
    }
    return { ids, conflicts };
  }

  async function pull() {
    const ids = [];
    let conflicts = 0;
    for (let guard = 0; guard < 100; guard++) {
      const response = await request("GET", "/notes", { query: { cursor: journal.cursor } });
      if (response.status !== 200) throw new Error(response.body?.error || "The hub refused the note list.");
      const delta = response.body || {};
      if (delta.reset) {
        journal.cursor = 0;
        await save();
        continue;
      }
      if (!delta.notes?.length) {
        journal.cursor = Math.max(journal.cursor, Number(delta.cursor) || 0);
        return { ids, conflicts };
      }
      const applied = await apply(delta.notes);
      ids.push(...applied.ids);
      conflicts += applied.conflicts;
      const next = Math.max(journal.cursor, Number(delta.cursor) || 0);
      if (next === journal.cursor) return { ids, conflicts };
      journal.cursor = next;
    }
    return { ids, conflicts };
  }

  async function push() {
    const listed = await call("list").catch(() => []);
    const local = new Map((listed || []).filter((note) => note && typeof note.id === "string").map((note) => [note.id, note]));
    let conflicts = 0;
    for (const summary of local.values()) {
      const state = journal.notes[summary.id];
      if (state && !state.deleted && summary.hash && state.hash === summary.hash) continue;
      const note = await readLocal(summary.id);
      if (!note) continue;
      const hash = note.hash || await hashOf(note.md);
      if (state && !state.deleted && state.hash === hash) continue;
      const response = await request("PUT", `/notes/${encodeURIComponent(summary.id)}`, {
        body: { md: note.md, base_rev: state?.rev || 0 },
      });
      if (response.status === 200) {
        const body = response.body || {};
        journal.notes[summary.id] = {
          rev: Number(body.rev) || 0,
          hash: body.hash || hash,
          deleted: !!body.deleted,
        };
        if (body.deleted) await dropLocal(summary.id, note.mtime);
        continue;
      }
      if (response.status === 409) {
        conflicts += await resolveConflict(summary.id, note.md, response.body?.note);
        continue;
      }
      if (response.status === 404 || response.status === 410) {
        journal.notes[summary.id] = { ...(state || { rev: 0, hash: "", deleted: false }), deleted: true };
        await dropLocal(summary.id, note.mtime);
        continue;
      }
      throw new Error(response.body?.error || "The hub refused a save.");
    }
    for (const [id, state] of Object.entries(journal.notes)) {
      if (state.deleted || local.has(id)) continue;
      const response = await request("DELETE", `/notes/${encodeURIComponent(id)}`, { query: { base_rev: state.rev } });
      if (response.status === 200 || response.status === 410) {
        journal.notes[id] = { rev: Number(response.body?.rev) || 0, hash: "", deleted: true };
        continue;
      }
      if (response.status === 409) {
        conflicts += await resolveConflict(id, "", response.body?.note);
        continue;
      }
      throw new Error(response.body?.error || "The hub refused a delete.");
    }
    return conflicts;
  }

  async function pass() {
    const pulled = await pull();
    const conflicts = await push();
    await save();
    return { ids: pulled.ids, conflicts: pulled.conflicts + conflicts };
  }

  async function runPass() {
    const result = await serialize(pass);
    report(result.conflicts ? "conflict" : "synced", result.ids, result.conflicts);
    return result;
  }

  function poke() {
    if (!enabled || stopped) return;
    clearTimeout(kickTimer);
    kickTimer = setTimeout(() => {
      runPass().catch(() => report("offline"));
    }, 120);
  }

  async function loop() {
    while (!stopped) {
      try {
        await runPass();
        backoff = 2000;
        const response = await request("GET", "/notes/wait", {
          query: { cursor: journal.cursor, timeout: waitSeconds },
          timeout: waitSeconds + 10,
        });
        if (response.status !== 200) throw new Error(response.body?.error || "The hub refused the wait.");
        const delta = response.body || {};
        if (delta.reset) {
          await serialize(async () => {
            journal.cursor = 0;
            await save();
          });
          continue;
        }
        if (delta.notes?.length) {
          const applied = await serialize(async () => {
            const changed = await apply(delta.notes);
            journal.cursor = Math.max(journal.cursor, Number(delta.cursor) || 0);
            const conflicts = await push();
            await save();
            return { ids: changed.ids, conflicts: changed.conflicts + conflicts };
          });
          report(applied.conflicts ? "conflict" : "synced", applied.ids, applied.conflicts);
        } else if (Number(delta.cursor) > journal.cursor) {
          journal.cursor = Number(delta.cursor);
          await save();
        }
      } catch {
        report("offline");
        await sleep(backoff);
        backoff = Math.min(backoff * 2, MAX_BACKOFF);
      }
    }
  }

  async function start({ watch = true } = {}) {
    let info = { enabled: false };
    try {
      info = await call("hub");
    } catch {
      // No host hub support: local only.
    }
    enabled = !!info?.enabled;
    if (!enabled) {
      report("local");
      return;
    }
    try {
      const saved = await call("syncLoad");
      if (saved && typeof saved === "object") {
        journal = { cursor: Number(saved.cursor) || 0, notes: saved.notes || {} };
      }
    } catch {
      // Start from zero; the hub deltas are idempotent.
    }
    report("syncing");
    await runPass();
    if (!watch) return;
    loop();
    timer = setInterval(poke, pollMs);
    if (typeof window !== "undefined") window.addEventListener("pagehide", stop, { once: true });
  }

  function stop() {
    stopped = true;
    clearInterval(timer);
    clearTimeout(kickTimer);
  }

  return { start, pass: runPass, poke, stop };
}

export function startSync(options) {
  const sync = createSync(options);
  sync.start().catch(() => {});
  return sync;
}
