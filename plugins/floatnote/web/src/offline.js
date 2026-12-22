// Notes without the hub: the service worker's side (crates/agentum/public/sw.js loads the bundle,
// build-web.sh makes it as /notes-offline.js). The installed app on a phone keeps every note, opens
// and edits them with no connection, and sends the edits once the hub answers again.
//
// Reads go to the hub first and keep what it answers; with no answer (no network, VPN off, hub
// down) they get the kept copy. Writes that can't reach the hub wait in a queue, one entry per note,
// and replay in order when it answers again. A note changed on both sides settles the way the
// editors and the desktop sync do (merge.js): a version that contains the other wins, and only
// real divergence keeps the loser as its own `… conflict …` note. Nothing is dropped silently.
//
// The page never knows: it gets the answers the hub would give. The kept copy goes when a sign-in
// check comes back refused; edits still waiting stay until they're sent.
import { settle, stamp } from "./merge.js";

const API = "/api/floatnotes";
const TRASH = "/api/floatnotes-trash";
const PREFS = "/api/p/floatnote/";
/** What the app asks for to start (signed in? which apps are on?) and to draw Notes, kept for
 *  offline starts. */
const KEPT = new Set(["/api/auth/me", "/api/plugins", "/api/floatnotes", "/api/floatnotes/sync", TRASH, `${PREFS}read-preferences`]);
/** After the hub didn't answer, offline is assumed this long (no wait on every request). */
const OFFLINE_FOR_MS = 15_000;

/** A note's title, as the hub works it out (floatnote-core's title_of). */
export function titleOf(md) {
  for (const line of String(md ?? "").split("\n")) {
    const title = line.replace(/^\s*(#{1,6}\s+|[-*+]\s+(\[[ xX]\]\s+)?|\d+[.)]\s+|>\s*)/, "").trim().replace(/[*_~`]/g, "").trim();
    if (title) return [...title].slice(0, 120).join("");
  }
  return "";
}

const json = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
const offlineError = () => json({ error: "You're offline: this needs Agentum. Your notes still open and save here." }, 503);

/**
 * `store` keeps JSON by key ({get, set, remove}); `fetch` reaches the hub; `onLine()` is the
 * browser's own guess; `tell(state)` reports {offline, pending} to open pages.
 */
export function notesOffline({ fetch, store, now = () => Date.now(), onLine = () => true, timeoutMs = 6000, tell = () => {} }) {
  let offlineUntil = 0;
  let chain = Promise.resolve();
  let flushing = null;
  let lastTold = null;

  const serial = (work) => {
    const run = chain.then(work, work);
    chain = run.catch(() => {});
    return run;
  };
  const queue = async () => (await store.get("queue")) || [];
  const saveQueue = async (q) => {
    await store.set("queue", q);
    report(q.length);
  };
  function report(pending) {
    const state = { offline: offlineUntil > now(), pending };
    if (lastTold && lastTold.offline === state.offline && lastTold.pending === state.pending) return;
    lastTold = state;
    try { tell(state); } catch { /* no page open */ }
  }

  /** The hub, or null when it can't be reached (then offline is assumed for a while). */
  async function hub(path, init = {}) {
    if (!onLine() || offlineUntil > now()) return null;
    const abort = new AbortController();
    const timer = setTimeout(() => abort.abort(), timeoutMs);
    try {
      const response = await fetch(path, { credentials: "same-origin", ...init, signal: abort.signal });
      // The proxy in front of the hub answers for it when the hub is down.
      if ([502, 503, 504].includes(response.status)) throw new Error("the hub is down");
      if (offlineUntil) {
        offlineUntil = 0;
        report((await queue()).length);
      }
      return response;
    } catch {
      offlineUntil = now() + OFFLINE_FOR_MS;
      report((await queue()).length);
      return null;
    } finally {
      clearTimeout(timer);
    }
  }
  const send = (method, path, body) => hub(path, { method, ...(body === undefined ? {} : { headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) }) });

  // ── The queue: {op: "put", id, md, base, local, at} | {op: "del", id, base} | {op: "pin", id, pinned}.
  // `base` is the hub's mtime the edit started from (0: a note made here, not on the hub yet);
  // `local` the mtime this side answered with, which the page sends back on its next write.

  async function enqueue(entry) {
    const q = await queue();
    const at = q.findIndex((e) => e.id === entry.id && e.op !== "pin");
    if (entry.op === "pin") {
      const pin = q.findIndex((e) => e.id === entry.id && e.op === "pin");
      if (pin >= 0) q[pin] = entry;
      else q.push(entry);
    } else if (at < 0) {
      q.push(entry);
    } else if (entry.op === "put") {
      // Typing on: one write with the latest text, still from the hub's version it started from.
      q[at] = { ...entry, base: q[at].base };
    } else if (q[at].op === "put" && q[at].base === 0) {
      // Made and deleted here: the hub never needs to hear of it.
      q.splice(at, 1);
      for (let i = q.length - 1; i >= 0; i--) if (q[i].id === entry.id) q.splice(i, 1);
    } else {
      q[at] = { ...entry, base: q[at].base };
    }
    await saveQueue(q);
  }

  /** A local mtime later than any answered before, so the page's next write is told apart. */
  async function localMtime() {
    const last = (await store.get("clock")) || 0;
    const t = Math.max(now() / 1000, last + 0.001);
    await store.set("clock", t);
    return t;
  }

  // The hub's mtime for what the page holds as a local one (the page writes it back as `mtime`).
  async function hubBase(id, base) {
    const remap = (await store.get("remap")) || {};
    return remap[id] && remap[id].from === base ? remap[id].to : base;
  }
  async function setRemap(id, from, to) {
    const remap = (await store.get("remap")) || {};
    if (to === null) delete remap[id];
    else remap[id] = { from, to };
    await store.set("remap", remap);
  }

  /** A free id for a note's losing version. */
  async function copyIdFor(id) {
    const ids = new Set(((await store.get(`GET ${API}`)) || []).map((n) => n.id));
    const base = `${id} conflict ${stamp(new Date(now()))}`.slice(0, 180);
    let copy = base;
    for (let n = 2; ids.has(copy); n++) copy = `${base} ${n}`;
    return copy;
  }
  async function writeCopy(id, md) {
    let copy = await copyIdFor(id);
    for (let n = 2; n < 20; n++) {
      const r = await send("PUT", `${API}/${encodeURIComponent(copy)}`, { md, mtime: 0 });
      if (!r) throw new Error("offline");
      if (r.status !== 409) return r.ok;
      copy = `${copy.replace(/ \d+$/, "")} ${n}`;
    }
    return false;
  }

  /** Replay one entry. True: done with it (sent, settled or refused); false: try later. */
  async function replay(e) {
    const url = `${API}/${encodeURIComponent(e.id)}`;
    if (e.op === "pin") {
      const r = await send("PUT", `${url}/meta`, { pinned: e.pinned });
      return !!r && r.status < 500;
    }
    if (e.op === "del") {
      const r = await hub(`${url}?mtime=${encodeURIComponent(e.base)}`, { method: "DELETE" });
      // 409: changed elsewhere since, so it stays (the newer text wins over a delete).
      return !!r && r.status < 500;
    }
    // A note made here goes with the time it was written, which the hub keeps as its date.
    const r = await send("PUT", url, { md: e.md, mtime: e.base, ...(e.base === 0 ? { date: e.at / 1000 } : {}) });
    if (!r || r.status >= 500) return false;
    if (r.ok) {
      const { mtime } = await r.json();
      await setRemap(e.id, e.local, mtime);
      return true;
    }
    if (r.status !== 409) return true; // refused (a bad id): nothing to retry
    const theirs = (await r.json().catch(() => ({}))).note || {};
    const outcome = !theirs.mtime ? { keep: "mine", copy: false } : settle(e.md, theirs.md, e.at / 1000 >= theirs.mtime);
    if (outcome.copy) {
      if (!(await writeCopy(e.id, outcome.keep === "mine" ? theirs.md : e.md))) return false;
    }
    if (outcome.keep === "mine") {
      const again = await send("PUT", url, { md: e.md, mtime: theirs.mtime || 0 });
      if (!again || again.status >= 500) return false;
      if (again.ok) await setRemap(e.id, e.local, (await again.json()).mtime);
    } else {
      // Theirs stays: the page's next write meets the hub's version and settles it there.
      await setRemap(e.id, e.local, null);
    }
    return true;
  }

  /** Send what's waiting, in order; stops at the first that can't reach the hub. */
  function flush() {
    if (flushing) return flushing;
    flushing = serial(async () => {
      let q = await queue();
      while (q.length) {
        if (!(await replay(q[0]))) break;
        q = await queue();
        q.shift();
        await saveQueue(q);
      }
      report(q.length);
      return q.length === 0;
    }).finally(() => { flushing = null; });
    return flushing;
  }

  // ── Reads.

  /** The hub's answer, kept; else the kept one. */
  async function kept(key, path, init) {
    const r = await hub(path, init);
    if (r && r.ok) {
      const body = await r.clone().json().catch(() => undefined);
      if (body !== undefined) await store.set(key, body);
      return { body, response: r };
    }
    if (r && r.status === 401 && path === "/api/auth/me") await forget();
    if (r) return { response: r };
    const body = await store.get(key);
    // Never kept (no start online since this was installed): as if there were no worker, so the
    // app says it can't reach Agentum.
    if (body === undefined) return { response: path === "/api/auth/me" ? Response.error() : offlineError() };
    return { body, response: null };
  }

  /** The list as the hub had it, with what's waiting applied. */
  function overlay(list, q) {
    const notes = (list || []).map((n) => ({ ...n }));
    for (const e of q) {
      const at = notes.findIndex((n) => n.id === e.id);
      if (e.op === "del") {
        if (at >= 0) notes.splice(at, 1);
      } else if (e.op === "pin") {
        if (at >= 0) notes[at].pinned = e.pinned;
      } else {
        const note = { id: e.id, title: titleOf(e.md), body: [...e.md].slice(0, 4000).join(""), mtime: e.local, pinned: at >= 0 ? notes[at].pinned : false };
        if (at >= 0) notes[at] = note;
        else notes.push(note);
      }
    }
    return notes.sort((a, b) => b.mtime - a.mtime);
  }

  /** Every note's whole text kept, for opening offline: the ones changed since last time. */
  async function keepNotes(list) {
    const index = (await store.get("index")) || {};
    const live = new Set(list.map((n) => n.id));
    for (const id of Object.keys(index)) {
      if (live.has(id)) continue;
      delete index[id];
      await store.remove(`note ${id}`);
    }
    const stale = list.filter((n) => index[n.id] !== n.mtime);
    for (let i = 0; i < stale.length; i += 4) {
      await Promise.all(stale.slice(i, i + 4).map(async (n) => {
        const r = await hub(`${API}/${encodeURIComponent(n.id)}`);
        if (!r || !r.ok) return;
        const note = await r.json();
        await store.set(`note ${n.id}`, note);
        index[n.id] = note.mtime;
      }));
    }
    await store.set("index", index);
  }

  async function forget() {
    for (const id of Object.keys((await store.get("index")) || {})) await store.remove(`note ${id}`);
    for (const key of [...KEPT, "index"]) await store.remove(key.startsWith("/") ? `GET ${key}` : key);
  }

  // ── The requests.

  /** Whether the worker answers this request here (else it goes to the network as usual). */
  function handles(method, path) {
    if (path === "/api/auth/me" || path === "/api/plugins") return method === "GET";
    if (path === `${PREFS}read-preferences` || path === `${PREFS}write-preferences`) return method === "POST";
    if (path === TRASH || path === `${API}/sync`) return method === "GET";
    if (path === API) return method === "GET" || method === "POST";
    const m = path.startsWith(`${API}/`) && path.slice(API.length + 1).split("/");
    if (!m || m.length > 2) return false;
    if (m.length === 2) return m[1] === "meta" && method === "PUT";
    return ["GET", "PUT", "DELETE"].includes(method);
  }

  /** The answer for `request` (a Request), as the hub would give it. `later` keeps the worker
   *  alive for work that goes on after the answer (the worker's `event.waitUntil`). */
  async function respond(request, later = () => {}) {
    const url = new URL(request.url);
    const path = url.pathname;
    const method = request.method;
    const body = method === "GET" || method === "DELETE" ? undefined : await request.clone().json().catch(() => ({}));
    if ((await queue()).length) await flush();
    const q = await queue();

    if (method === "GET" && path === API) {
      const { body: list, response } = await kept(`GET ${path}`, path);
      if (response && !response.ok) return response;
      if (response) {
        later(keepNotes(list).catch(() => {}));
        if (!q.length) return response;
      }
      return json(overlay(list, q));
    }
    if (KEPT.has(path) && path !== API) {
      const { body: answer, response } = await kept(`GET ${path}`, path, method === "GET" ? undefined : { method, headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
      return response || json(answer);
    }
    if (path === `${PREFS}write-preferences`) {
      // The editor's zoom and bars: they wait for the next change made online.
      return (await send("POST", path, body)) || json({});
    }
    if (method === "POST" && path === API) {
      const r = await send("POST", path, body);
      if (r) return r;
      const ids = new Set([...((await store.get(`GET ${API}`)) || []).map((n) => n.id), ...q.map((e) => e.id)]);
      let id = stamp(new Date(now()));
      for (let n = 2; ids.has(id); n++) id = `${stamp(new Date(now()))} ${n}`;
      const local = await localMtime();
      await serial(() => enqueue({ op: "put", id, md: body.md || "", base: 0, local, at: now() }));
      return json({ id, md: body.md || "", mtime: local });
    }

    const parts = path.slice(API.length + 1).split("/");
    const id = decodeURIComponent(parts[0]);
    const waiting = q.find((e) => e.id === id && e.op !== "pin");
    if (parts[1] === "meta") {
      const r = waiting?.base === 0 ? null : await send("PUT", path, body);
      if (r) return r;
      await serial(() => enqueue({ op: "pin", id, pinned: !!body.pinned }));
      return json({ ok: true });
    }
    if (method === "GET") {
      if (waiting) return json(waiting.op === "put" ? { id, md: waiting.md, mtime: waiting.local } : { id, md: "", mtime: 0 });
      const r = await hub(path);
      if (r && r.ok) {
        const note = await r.clone().json();
        await store.set(`note ${id}`, note);
        return r;
      }
      if (r) return r;
      const note = await store.get(`note ${id}`);
      return note ? json(note) : offlineError();
    }
    if (method === "PUT") {
      const base = typeof body.mtime === "number" ? await hubBase(id, body.mtime) : body.mtime;
      if (!waiting) {
        const r = await send("PUT", path, { ...body, mtime: base });
        if (r) {
          if (r.ok) {
            const answer = await r.clone().json().catch(() => null);
            if (answer?.mtime) await store.set(`note ${id}`, { id, md: body.md, mtime: answer.mtime });
          }
          return r;
        }
      }
      const local = await localMtime();
      await serial(() => enqueue({ op: "put", id, md: body.md ?? "", base: waiting ? waiting.base : base ?? 0, local, at: now() }));
      return json({ mtime: local });
    }
    // DELETE
    const base = await hubBase(id, Number(url.searchParams.get("mtime")));
    if (!waiting) {
      const r = await hub(`${API}/${parts[0]}?mtime=${encodeURIComponent(base)}`, { method: "DELETE" });
      if (r) return r;
    }
    await serial(() => enqueue({ op: "del", id, base: waiting ? waiting.base : base }));
    return json({ ok: true });
  }

  /** The page saw the network come back: try the hub now, not when the offline guess runs out. */
  function wake() {
    offlineUntil = 0;
    return flush();
  }

  /** For a page that just opened: offline or not, and how many edits wait. */
  async function state() {
    lastTold = null;
    report((await queue()).length);
  }

  return { handles, respond, flush, wake, state, pending: async () => (await queue()).length };
}

/** The worker's store: JSON in Cache Storage (no IndexedDB needed), one entry per key. */
export function cacheStore(caches, name = "agentum-notes-v1") {
  const url = (key) => `/__notes-offline/${encodeURIComponent(key)}`;
  const open = () => caches.open(name);
  return {
    async get(key) {
      const r = await (await open()).match(url(key));
      return r ? r.json() : undefined;
    },
    async set(key, value) {
      await (await open()).put(url(key), new Response(JSON.stringify(value), { headers: { "Content-Type": "application/json" } }));
    },
    async remove(key) {
      await (await open()).delete(url(key));
    },
  };
}
