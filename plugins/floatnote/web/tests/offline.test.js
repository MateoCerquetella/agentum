import { describe, expect, test } from "bun:test";
import { notesOffline, titleOf } from "../src/offline.js";

// A hub as crates/agentum/src/floatnote.rs answers, behind a network that can go away.
function world({ notes = [] } = {}) {
  let clock = 1000;
  const hub = new Map(notes.map(([id, md]) => [id, { md, mtime: ++clock }]));
  const pins = new Set();
  const sent = [];
  const net = { up: true, status: null, me: 200 };
  const reply = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
  async function fetch(path, init = {}) {
    if (!net.up) throw new TypeError("Load failed");
    if (net.status) return reply({ error: "bad gateway" }, net.status);
    const url = new URL(path, "https://hub.test");
    const method = init.method || "GET";
    const body = init.body ? JSON.parse(init.body) : undefined;
    sent.push(`${method} ${decodeURIComponent(url.pathname)}`);
    const p = url.pathname;
    if (p === "/api/auth/me") return net.me === 200 ? reply({ user: "me" }) : reply({ error: "signed out" }, net.me);
    if (p === "/api/plugins") return reply([{ id: "notes", enabled: true }]);
    if (p === "/api/floatnotes" && method === "GET") {
      return reply([...hub].map(([id, n]) => ({ id, title: titleOf(n.md), body: n.md, mtime: n.mtime, pinned: pins.has(id) })).sort((a, b) => b.mtime - a.mtime));
    }
    if (p === "/api/floatnotes" && method === "POST") {
      const id = `hub ${++clock}`;
      hub.set(id, { md: body.md, mtime: clock });
      return reply({ id, md: body.md, mtime: clock });
    }
    if (p === "/api/floatnotes-trash" || p === "/api/floatnotes/sync") return reply(p.endsWith("sync") ? { seen: 0 } : []);
    if (p === "/api/p/floatnote/read-preferences") return reply({ appearance: "system", state: { zoom: 1 } });
    const [, , , raw, meta] = p.split("/");
    const id = decodeURIComponent(raw);
    if (meta === "meta") {
      if (body.pinned) pins.add(id); else pins.delete(id);
      return reply({ ok: true });
    }
    const note = hub.get(id);
    if (method === "GET") return reply({ id, md: note?.md ?? "", mtime: note?.mtime ?? 0 });
    if (method === "PUT") {
      if (body.mtime !== undefined && (note?.mtime ?? 0) !== body.mtime) return reply({ error: "changed", note: { id, md: note?.md ?? "", mtime: note?.mtime ?? 0 } }, 409);
      // As the hub: a note new to it keeps the `date` it was written.
      const mtime = body.mtime === 0 && !note && body.date ? body.date : ++clock;
      hub.set(id, { md: body.md, mtime });
      return reply({ mtime });
    }
    if (method === "DELETE") {
      const base = Number(url.searchParams.get("mtime"));
      if (note && note.mtime !== base) return reply({ error: "changed" }, 409);
      hub.delete(id);
      return reply({ ok: true });
    }
    return reply({ error: "no" }, 404);
  }
  const kept = new Map();
  const store = {
    get: async (k) => (kept.has(k) ? structuredClone(kept.get(k)) : undefined),
    set: async (k, v) => { kept.set(k, structuredClone(v)); },
    remove: async (k) => { kept.delete(k); },
  };
  let time = Date.UTC(2026, 11, 21, 15, 0, 0);
  const told = [];
  const offline = notesOffline({ fetch, store, now: () => time, tell: (s) => told.push(s) });
  const background = [];
  async function ask(method, path, body) {
    const request = new Request(`https://hub.test${path}`, { method, ...(body === undefined ? {} : { body: JSON.stringify(body), headers: { "Content-Type": "application/json" } }) });
    expect(offline.handles(method, new URL(request.url).pathname)).toBe(true);
    const response = await offline.respond(request, (p) => background.push(p));
    await Promise.all(background.splice(0));
    return response;
  }
  const answer = async (...args) => {
    const r = await ask(...args);
    return { status: r.status, body: await r.json() };
  };
  return { hub, pins, sent, net, kept, told, offline, ask, answer, tick: (ms = 1000) => { time += ms; } };
}

describe("Notes without the hub (the service worker)", () => {
  test("only the Notes calls and the sign-in check go through it", () => {
    const { offline } = world();
    for (const [m, p] of [["GET", "/api/floatnotes"], ["POST", "/api/floatnotes"], ["GET", "/api/floatnotes/2026-12-01 10.00.00"], ["PUT", "/api/floatnotes/a"], ["DELETE", "/api/floatnotes/a"], ["PUT", "/api/floatnotes/a/meta"], ["GET", "/api/floatnotes-trash"], ["GET", "/api/auth/me"], ["GET", "/api/plugins"], ["POST", "/api/p/floatnote/read-preferences"]]) {
      expect(offline.handles(m, p)).toBe(true);
    }
    for (const [m, p] of [["POST", "/api/floatnotes/a/tidy"], ["GET", "/api/mail"], ["POST", "/api/auth/login"], ["GET", "/api/p/other/read-preferences"], ["PUT", "/api/plugins/notes"]]) {
      expect(offline.handles(m, p)).toBe(false);
    }
  });

  test("keeps every note while online, and opens them offline", async () => {
    const w = world({ notes: [["a", "# Groceries\n\n- [ ] Lemons"], ["b", "Trip\n\nFlights on the 14th"]] });
    const list = await w.answer("GET", "/api/floatnotes");
    expect(list.body.map((n) => n.title)).toEqual(["Trip", "Groceries"]);
    expect(w.sent.filter((s) => s.startsWith("GET /api/floatnotes/")).sort()).toEqual(["GET /api/floatnotes/a", "GET /api/floatnotes/b"]);
    await w.answer("GET", "/api/auth/me");
    await w.answer("GET", "/api/plugins");
    await w.answer("POST", "/api/p/floatnote/read-preferences", {});

    w.net.up = false;
    expect((await w.answer("GET", "/api/auth/me")).body).toEqual({ user: "me" });
    // Which apps are on: without it Notes would say it's off.
    expect((await w.answer("GET", "/api/plugins")).body).toEqual([{ id: "notes", enabled: true }]);
    expect((await w.answer("GET", "/api/floatnotes")).body.map((n) => n.id)).toEqual(["b", "a"]);
    expect((await w.answer("GET", "/api/floatnotes/a")).body.md).toBe("# Groceries\n\n- [ ] Lemons");
    expect((await w.answer("POST", "/api/p/floatnote/read-preferences", {})).body.state).toEqual({ zoom: 1 });
    expect(w.told.at(-1)).toEqual({ offline: true, pending: 0 });
    // A note never opened or listed online can't be: the page is told why.
    const missing = await w.answer("GET", "/api/floatnotes/zzz");
    expect([missing.status, missing.body.error]).toEqual([503, expect.stringContaining("offline")]);
  });

  test("only notes that changed are fetched again", async () => {
    const w = world({ notes: [["a", "One"], ["b", "Two"]] });
    await w.answer("GET", "/api/floatnotes");
    w.sent.length = 0;
    w.hub.set("b", { md: "Two, edited", mtime: 5000 });
    await w.answer("GET", "/api/floatnotes");
    expect(w.sent).toEqual(["GET /api/floatnotes", "GET /api/floatnotes/b"]);
  });

  test("an edit made offline waits, shows everywhere here, and reaches the hub when it's back", async () => {
    const w = world({ notes: [["a", "Groceries\n\nLemons"]] });
    await w.answer("GET", "/api/floatnotes");
    const { mtime } = (await w.answer("GET", "/api/floatnotes/a")).body;
    w.net.up = false;
    w.tick();
    const first = await w.answer("PUT", "/api/floatnotes/a", { md: "Groceries\n\nLemons\nBread", mtime });
    w.tick();
    const second = await w.answer("PUT", "/api/floatnotes/a", { md: "Shopping\n\nLemons\nBread\nCoffee", mtime: first.body.mtime });
    expect(second.status).toBe(200);
    expect(second.body.mtime).toBeGreaterThan(first.body.mtime);
    expect((await w.answer("GET", "/api/floatnotes/a")).body).toEqual({ id: "a", md: "Shopping\n\nLemons\nBread\nCoffee", mtime: second.body.mtime });
    expect((await w.answer("GET", "/api/floatnotes")).body[0]).toMatchObject({ id: "a", title: "Shopping", mtime: second.body.mtime });
    expect(await w.offline.pending()).toBe(1);
    expect(w.told.at(-1)).toEqual({ offline: true, pending: 1 });

    w.net.up = true;
    w.sent.length = 0;
    expect(await w.offline.wake()).toBe(true);
    expect(w.sent).toEqual(["PUT /api/floatnotes/a"]);
    expect(w.hub.get("a").md).toBe("Shopping\n\nLemons\nBread\nCoffee");
    expect(w.told.at(-1)).toEqual({ offline: false, pending: 0 });
    // The editor still holds the local mtime: its next save goes through, no conflict.
    const next = await w.answer("PUT", "/api/floatnotes/a", { md: "Shopping\n\nLemons", mtime: second.body.mtime });
    expect(next.status).toBe(200);
    expect(w.hub.get("a").md).toBe("Shopping\n\nLemons");
  });

  test("a note made offline gets a hub-style id and is created with its text; made and deleted, it's never sent", async () => {
    const w = world();
    await w.answer("GET", "/api/floatnotes");
    w.net.up = false;
    const made = await w.answer("POST", "/api/floatnotes", { md: "" });
    expect(made.body.id).toMatch(/^\d{4}-\d\d-\d\d \d\d\.\d\d\.\d\d$/);
    await w.answer("PUT", `/api/floatnotes/${encodeURIComponent(made.body.id)}`, { md: "Idea\n\nA lamp", mtime: made.body.mtime });
    const gone = await w.answer("POST", "/api/floatnotes", { md: "" });
    expect(gone.body.id).toBe(`${made.body.id} 2`);
    await w.answer("DELETE", `/api/floatnotes/${encodeURIComponent(gone.body.id)}?mtime=${gone.body.mtime}`);
    expect((await w.answer("GET", "/api/floatnotes")).body.map((n) => n.title)).toEqual(["Idea"]);
    expect(await w.offline.pending()).toBe(1);

    w.net.up = true;
    w.sent.length = 0;
    await w.offline.wake();
    expect(w.sent).toEqual([`PUT /api/floatnotes/${made.body.id}`]);
    expect(w.hub.get(made.body.id).md).toBe("Idea\n\nA lamp");
    // It lists under when it was written on the phone, not when it reached the hub.
    expect(w.hub.get(made.body.id).mtime).toBe(Date.UTC(2026, 11, 21, 15, 0, 0) / 1000);
    expect(w.hub.has(gone.body.id)).toBe(false);
  });

  test("changed on both sides: a version that contains the other wins, real divergence keeps both", async () => {
    const w = world({ notes: [["a", "List\n\nMilk"], ["b", "Plans\n\nSaturday"]] });
    await w.answer("GET", "/api/floatnotes");
    const a = (await w.answer("GET", "/api/floatnotes/a")).body;
    const b = (await w.answer("GET", "/api/floatnotes/b")).body;
    w.net.up = false;
    w.tick();
    await w.answer("PUT", "/api/floatnotes/a", { md: "List\n\nMilk\nEggs", mtime: a.mtime });
    await w.answer("PUT", "/api/floatnotes/b", { md: "Plans\n\nSaturday: beach", mtime: b.mtime });
    // Meanwhile on the Mac: a grew further (it contains the phone's text), b went another way.
    w.hub.set("a", { md: "List\n\nMilk\nEggs\nRice", mtime: 9000 });
    w.hub.set("b", { md: "Plans\n\nSunday: museum", mtime: Date.UTC(2026, 11, 21, 15, 5) / 1000 });

    w.net.up = true;
    expect(await w.offline.wake()).toBe(true);
    expect(w.hub.get("a").md).toBe("List\n\nMilk\nEggs\nRice");
    const copies = [...w.hub.keys()].filter((id) => id.startsWith("b conflict "));
    expect(copies.length).toBe(1);
    // The Mac's edit is newer (15:05, the phone's at 15:00): it stays; the phone's is the copy.
    expect(w.hub.get("b").md).toBe("Plans\n\nSunday: museum");
    expect(w.hub.get(copies[0]).md).toBe("Plans\n\nSaturday: beach");
  });

  test("a delete made offline doesn't remove a note edited elsewhere since", async () => {
    const w = world({ notes: [["a", "Keep me"], ["b", "Bin me"]] });
    await w.answer("GET", "/api/floatnotes");
    const a = (await w.answer("GET", "/api/floatnotes/a")).body;
    const b = (await w.answer("GET", "/api/floatnotes/b")).body;
    w.net.up = false;
    await w.answer("DELETE", `/api/floatnotes/a?mtime=${a.mtime}`);
    await w.answer("DELETE", `/api/floatnotes/b?mtime=${b.mtime}`);
    expect((await w.answer("GET", "/api/floatnotes")).body).toEqual([]);
    w.hub.set("a", { md: "Keep me, edited on the Mac", mtime: 9000 });
    w.net.up = true;
    await w.offline.wake();
    expect([...w.hub.keys()]).toEqual(["a"]);
    expect(await w.offline.pending()).toBe(0);
  });

  test("pins wait too, after the note they pin", async () => {
    const w = world({ notes: [["a", "One"]] });
    await w.answer("GET", "/api/floatnotes");
    w.net.up = false;
    const made = await w.answer("POST", "/api/floatnotes", { md: "New" });
    await w.answer("PUT", `/api/floatnotes/${encodeURIComponent(made.body.id)}/meta`, { pinned: true });
    await w.answer("PUT", "/api/floatnotes/a/meta", { pinned: true });
    expect((await w.answer("GET", "/api/floatnotes")).body.filter((n) => n.pinned).map((n) => n.id).sort()).toEqual([made.body.id, "a"].sort());
    w.net.up = true;
    w.sent.length = 0;
    await w.offline.wake();
    expect(w.sent).toEqual([`PUT /api/floatnotes/${made.body.id}`, `PUT /api/floatnotes/${made.body.id}/meta`, "PUT /api/floatnotes/a/meta"]);
    expect([...w.pins].sort()).toEqual([made.body.id, "a"].sort());
  });

  test("the proxy's 502 counts as offline; a refused sign-in drops the kept copy", async () => {
    const w = world({ notes: [["a", "Secret plans"]] });
    await w.answer("GET", "/api/auth/me");
    await w.answer("GET", "/api/floatnotes");
    w.net.status = 502;
    expect((await w.answer("GET", "/api/floatnotes")).body.map((n) => n.id)).toEqual(["a"]);
    w.net.status = null;
    w.tick(20_000);
    w.net.me = 401;
    expect((await w.ask("GET", "/api/auth/me")).status).toBe(401);
    expect([...w.kept.keys()].filter((k) => k.startsWith("note ") || k.startsWith("GET "))).toEqual([]);
    // Never kept, offline: as if there were no worker (the app says it can't reach Agentum).
    w.net.up = false;
    expect((await w.ask("GET", "/api/auth/me")).type).toBe("error");
  });

  test("titles as the hub reads them", () => {
    expect(titleOf("\n# Groceries\n- milk")).toBe("Groceries");
    expect(titleOf("- [x] **Done** thing")).toBe("Done thing");
    expect(titleOf("")).toBe("");
  });
});
