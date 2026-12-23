// Notes sync for the Agentum Notes desktop app. The Markdown files stay the working
// copy; the hub keeps a revision per note. Pull deltas, push dirty notes,
// long-poll for changes. A note changed on both sides settles without asking
// (see merge.js): a version that contains the other wins; only real
// divergence keeps the loser as its own `… conflict …` note.
import { copyId, settle } from "./merge.js";

const API = "/api/floatnote-device";
const MAX_BACKOFF = 30_000;
/** Seconds for one note to go or come: a few MB of pictures over a slow line (hosts allow 45). */
const NOTE_TIMEOUT = 45;
/** From this many characters on, a note that doesn't get through waits its turn, not the others theirs. */
const BIG = 500_000;
const BIG_RETRY = 10 * 60_000;
export const NOT_CONNECTED = "This computer isn't connected to Agentum: in Agentum, open Plugins → Agentum Notes and run its setup command here.";

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function sha256(text) {
  const bytes = new TextEncoder().encode(text);
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

/**
 * Start syncing the native editor's notes through the hub.
 *
 * `call` is the editor bridge; the host answers `hub`, `hubFetch`,
 * `syncLoad`, `syncSave`, `hash`, and the usual note commands. `hubFetch`
 * keeps the device key in the host so the web view never sees it.
 *
 * Edits are pushed once typing pauses (`quietMs`, at most `maxWaitMs` late),
 * not on every keystroke.
 */
export function createSync({ call, emit = () => {}, waitSeconds = 20, pollMs = 10_000, quietMs = 1500, maxWaitMs = 6000 }) {
  let journal = { cursor: 0, notes: {} };
  let enabled = false;
  let stopped = false;
  let chain = Promise.resolve();
  let timer = null;
  let kickTimer = null;
  let firstPoke = 0;
  let backoff = 2000;
  let last = null;
  // A full pull from the hub is due (new epoch, reset, or another hub): prune journal entries
  // the hub does not have when it finishes.
  let fullPull = false;
  // Notes that didn't go, by id: {hash, why, until}. The hub won't take one (too large), or a big
  // one didn't get through (tried again at `until`). They stay here and don't hold up the others;
  // each is also tried again once it changes, on Sync, and when the app starts.
  const refused = new Map();
  const waits = (id, hash) => refused.get(id)?.hash === hash && Date.now() < refused.get(id).until;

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

  function remember(id, rev, hash, deleted = false) {
    journal.notes[id] = { rev: Number(rev) || 0, hash: deleted ? "" : hash, deleted };
  }

  /** The hub's revisions started over (new hub, restored data): re-read every note, keeping
   * the hashes so a clean local file is not mistaken for a conflict. Entries the hub no longer
   * has are dropped when the full pull finishes, so local-only notes are pushed again. */
  function resetRevisions() {
    journal.cursor = 0;
    for (const state of Object.values(journal.notes)) state.rev = 0;
    fullPull = true;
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

  /**
   * Write what the hub has. With `mtime`, only over that exact local copy: the
   * editor may have saved a keystroke since it was read, and that must not be
   * overwritten. False when it was (the next pass sees the edit and settles it).
   */
  async function writeLocal(id, md, mtime) {
    const result = await call("write", { id, md, ...(mtime ? { mtime } : {}) });
    return !result?.conflict;
  }

  async function dropLocal(id, mtime) {
    try {
      await call("delete", { id, ...(mtime ? { mtime } : {}) });
    } catch {
      // Already gone, or changed under us; the next pass reconciles it.
    }
  }

  async function keepCopy(id, md) {
    if (!md.trim()) return;
    await call("write", { id: await copyId(call, id), md });
  }

  /** `mtime`: the note's date here, for a note new to the hub (it keeps it: an Apple Notes import
   *  lists under its own date there, not the day it synced). */
  async function put(id, md, baseRev, mtime) {
    return request("PUT", `/notes/${encodeURIComponent(id)}`, { body: { md, base_rev: baseRev || 0, ...(mtime > 0 ? { mtime } : {}) }, timeout: NOTE_TIMEOUT });
  }

  /**
   * Both sides changed `id`: `local` is the file here (or null when it was
   * deleted here), `remote` the hub's copy. Returns 1 when a conflict copy was
   * kept, else 0.
   */
  async function reconcileNote(id, local, remote) {
    if (!remote) throw new Error("The hub sent an invalid conflict.");
    const rev = Number(remote.rev) || 0;
    if (remote.deleted) {
      // Deleted there, edited here: the edit wins and brings the note back.
      if (!local?.md.trim()) {
        if (local) await dropLocal(id, local.mtime);
        remember(id, rev, "", true);
        return 0;
      }
      const response = await put(id, local.md, rev);
      if (response.status === 200) remember(id, response.body?.rev, response.body?.hash || await hashOf(local.md));
      return 0;
    }
    const theirs = remote.md ?? "";
    const mineNewer = !!local && (Number(local.mtime) || 0) >= (Number(remote.mtime) || 0);
    const outcome = local ? settle(local.md, theirs, mineNewer) : { keep: "theirs", copy: false };
    if (outcome.keep === "theirs") {
      if (outcome.copy) await keepCopy(id, local.md);
      if (!(await writeLocal(id, theirs, local?.mtime))) return 0;
      remember(id, rev, remote.hash || await hashOf(theirs));
      return outcome.copy ? 1 : 0;
    }
    if (outcome.copy) await keepCopy(id, theirs);
    const response = await put(id, local.md, rev);
    if (response.status === 200) {
      remember(id, response.body?.rev, response.body?.hash || await hashOf(local.md));
    }
    // A 409 here means it moved again on the hub: the next pass settles it.
    return outcome.copy ? 1 : 0;
  }

  async function apply(changes) {
    const ids = [];
    let conflicts = 0;
    for (const change of changes) {
      if (!change || typeof change.id !== "string") continue;
      const known = journal.notes[change.id];
      // Our own push coming back (or one already applied): nothing new. Taking it as
      // another device's edit is what used to copy and overwrite a note while typing.
      if (known && (Number(change.rev) || 0) <= (Number(known.rev) || 0)) continue;
      if (change.deleted) {
        const local = await readLocal(change.id);
        if (!local) {
          remember(change.id, change.rev, "", true);
          continue;
        }
        if (clean(change.id, local.hash || await hashOf(local.md))) {
          await dropLocal(change.id, local.mtime);
          remember(change.id, change.rev, "", true);
          ids.push(change.id);
        } else {
          conflicts += await reconcileNote(change.id, local, { rev: change.rev, deleted: true });
        }
        continue;
      }
      if (known && !known.deleted && change.hash && change.hash === known.hash) {
        known.rev = Number(change.rev) || known.rev;
        continue;
      }
      const response = await request("GET", `/notes/${encodeURIComponent(change.id)}`, { timeout: NOTE_TIMEOUT });
      if (response.status === 404 || response.status === 410) {
        remember(change.id, change.rev, "", true);
        ids.push(change.id);
        continue;
      }
      if (response.status !== 200) throw new Error(response.body?.error || "The hub refused a note.");
      const remote = response.body;
      const remoteHash = remote.hash || await hashOf(remote.md);
      const rev = Math.max(Number(remote.rev) || 0, Number(change.rev) || 0);
      const local = await readLocal(change.id);
      if (!local) {
        if (await writeLocal(change.id, remote.md)) {
          remember(change.id, rev, remoteHash);
          ids.push(change.id);
        }
        continue;
      }
      const localHash = local.hash || await hashOf(local.md);
      if (localHash === remoteHash) {
        // Same content on both sides (usually the first sync): take the revision.
        remember(change.id, rev, remoteHash);
      } else if (clean(change.id, localHash)) {
        if (await writeLocal(change.id, remote.md, local.mtime)) {
          remember(change.id, rev, remoteHash);
          ids.push(change.id);
        }
      } else {
        conflicts += await reconcileNote(change.id, local, { ...remote, rev, hash: remoteHash });
        ids.push(change.id);
      }
    }
    return { ids, conflicts };
  }

  async function pull() {
    const ids = [];
    let conflicts = 0;
    let seen = fullPull ? new Set() : null;
    for (let guard = 0; guard < 100; guard++) {
      const response = await request("GET", "/notes", { query: { cursor: journal.cursor } });
      if (response.status !== 200) throw new Error(response.body?.error || "The hub refused the note list.");
      const delta = response.body || {};
      if ((delta.epoch && journal.epoch !== delta.epoch) || delta.reset) {
        if (delta.epoch) journal.epoch = delta.epoch;
        resetRevisions();
        seen = new Set();
        await save();
        continue;
      }
      if (!delta.notes?.length) {
        if (seen) {
          for (const id of Object.keys(journal.notes)) if (!seen.has(id)) delete journal.notes[id];
          fullPull = false;
          await save();
        }
        journal.cursor = Math.max(journal.cursor, Number(delta.cursor) || 0);
        return { ids, conflicts };
      }
      const applied = await apply(delta.notes);
      if (seen) for (const change of delta.notes) if (typeof change?.id === "string") seen.add(change.id);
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
      if (summary.hash && waits(summary.id, summary.hash)) continue;
      const note = await readLocal(summary.id);
      if (!note) continue;
      const hash = note.hash || await hashOf(note.md);
      if (state && !state.deleted && state.hash === hash) continue;
      if (waits(summary.id, hash)) continue;
      refused.delete(summary.id);
      // A brand-new empty note (the quick note's blank page) has nothing to share yet.
      if (!state && !note.md.trim()) continue;
      let response;
      try {
        response = await put(summary.id, note.md, state?.rev, !state || state.deleted ? Number(note.mtime) : 0);
      } catch (error) {
        if (note.md.length < BIG) throw error;
        refused.set(summary.id, { hash, why: "It's large and didn't get through; it's tried again in a while.", until: Date.now() + BIG_RETRY });
        continue;
      }
      if (response.status === 200) {
        const body = response.body || {};
        remember(summary.id, body.rev, body.hash || hash, !!body.deleted);
        if (body.deleted) await dropLocal(summary.id, note.mtime);
        continue;
      }
      if (response.status === 409) {
        conflicts += await reconcileNote(summary.id, note, response.body?.note);
        continue;
      }
      if (response.status === 404 || response.status === 410) {
        remember(summary.id, state?.rev, "", true);
        await dropLocal(summary.id, note.mtime);
        continue;
      }
      refused.set(summary.id, { hash, why: response.body?.error || (response.status === 413 ? "This note is too large to sync." : "The hub refused a save."), until: Infinity });
    }
    for (const id of refused.keys()) if (!local.has(id)) refused.delete(id);
    for (const [id, state] of Object.entries(journal.notes)) {
      if (state.deleted || local.has(id)) continue;
      const response = await request("DELETE", `/notes/${encodeURIComponent(id)}`, { query: { base_rev: state.rev } });
      if (response.status === 200 || response.status === 410) {
        remember(id, response.body?.rev ?? state.rev, "", true);
        continue;
      }
      if (response.status === 409) {
        conflicts += await reconcileNote(id, null, response.body?.note);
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
    return { ids: pulled.ids, conflicts: pulled.conflicts + conflicts, refused: [...refused].map(([id, { why }]) => ({ id, why })) };
  }

  const settled = (conflicts) => conflicts ? "conflict" : refused.size ? "partial" : "synced";

  async function runPass() {
    const result = await serialize(pass);
    report(settled(result.conflicts), result.ids, result.conflicts);
    return result;
  }

  /** A note was saved here: push it once typing pauses. */
  function poke() {
    if (!enabled || stopped) return;
    const now = Date.now();
    if (!kickTimer) firstPoke = now;
    clearTimeout(kickTimer);
    const wait = Math.max(0, Math.min(quietMs, firstPoke + maxWaitMs - now));
    kickTimer = setTimeout(() => {
      kickTimer = null;
      runPass().catch(() => report("offline"));
    }, wait);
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
        if ((delta.epoch && journal.epoch !== delta.epoch) || delta.reset) {
          await serialize(async () => {
            if (delta.epoch) journal.epoch = delta.epoch;
            resetRevisions();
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
          report(settled(applied.conflicts), applied.ids, applied.conflicts);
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
        journal = {
          cursor: Number(saved.cursor) || 0,
          notes: saved.notes || {},
          origin: saved.origin || "",
          epoch: saved.epoch || "",
        };
        // Another hub (a new address, or a reinstall): its revisions mean nothing here.
        if (journal.origin && info?.origin && journal.origin !== info.origin) resetRevisions();
        if (info?.origin) journal.origin = info.origin;
      }
    } catch {
      // Start from zero; the hub deltas are idempotent.
    }
    report("syncing");
    await runPass();
    if (!watch) return;
    loop();
    // Catches files changed outside the editor (Syncthing, another app).
    timer = setInterval(() => runPass().catch(() => report("offline")), pollMs);
    if (typeof window !== "undefined") window.addEventListener("pagehide", stop, { once: true });
  }

  /**
   * The Sync button: a full resync (every hub note re-read, every local note the hub lacks
   * pushed again). Resolves to `{ids, conflicts, refused}`, `refused` the notes the hub wouldn't take
   * (`{id, why}`); rejects with why it couldn't sync.
   */
  async function syncNow() {
    if (!enabled) {
      // Connected since the app started (the setup command was run): start syncing now.
      if (!stopped) await start();
      if (!enabled) throw new Error(NOT_CONNECTED);
      return { ids: [], conflicts: last?.conflicts || 0 };
    }
    report("syncing");
    try {
      const result = await serialize(async () => {
        resetRevisions();
        refused.clear();
        return pass();
      });
      report(settled(result.conflicts), result.ids, result.conflicts);
      return result;
    } catch (error) {
      report("offline");
      throw error;
    }
  }

  function stop() {
    stopped = true;
    clearInterval(timer);
    clearTimeout(kickTimer);
  }

  return { start, pass: runPass, syncNow, poke, stop };
}

export function startSync(options) {
  const sync = createSync(options);
  sync.start().catch(() => {});
  return sync;
}
