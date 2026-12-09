import { expect, test } from "bun:test";
import { createSync } from "../src/sync.js";

async function hash(md) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(md));
  return [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

function fixture({ enabled = true } = {}) {
  const local = new Map();
  const remote = new Map();
  const changes = [];
  const reports = [];
  let rev = 0;
  let clock = 0;
  let journal = { cursor: 0, notes: {} };
  let created = 0;

  const view = (note) => ({ id: note.id, md: note.md, mtime: note.mtime, rev: note.rev, hash: note.hash, deleted: !!note.deleted });

  async function remotePut(id, md, base = 0) {
    const current = remote.get(id);
    if ((current?.rev || 0) !== base) {
      return { status: 409, body: { error: "This note changed on another device.", note: current ? view(current) : { id, deleted: true, rev: 0 } } };
    }
    const next = { id, md, rev: ++rev, mtime: ++clock, hash: await hash(md), deleted: false };
    remote.set(id, next);
    changes.push({ id, rev: next.rev, hash: next.hash, deleted: false });
    return { status: 200, body: { id, rev: next.rev, mtime: next.mtime, hash: next.hash } };
  }

  async function remoteDelete(id, base) {
    const current = remote.get(id);
    if ((current?.rev || 0) !== base) {
      return { status: 409, body: { error: "This note changed on another device.", note: current ? view(current) : { id, rev: 0, deleted: true } } };
    }
    const next = { ...current, rev: ++rev, deleted: true, hash: "", mtime: 0 };
    remote.set(id, next);
    changes.push({ id, rev: next.rev, hash: "", deleted: true });
    return { status: 200, body: { id, rev: next.rev, deleted: true } };
  }

  const call = async (command, args = {}) => {
    switch (command) {
      case "hub":
        return { enabled, origin: "https://hub.test" };
      case "syncLoad":
        return structuredClone(journal);
      case "syncSave":
        journal = structuredClone(args.journal);
        return true;
      case "hash":
        return hash(args.md);
      case "list":
        return Promise.all([...local.values()].map(async (note) => ({
          id: note.id,
          title: note.md,
          body: note.md.slice(0, 4000),
          mtime: note.mtime,
          hash: await hash(note.md),
        })));
      case "read":
        return local.has(args.id)
          ? { id: args.id, md: local.get(args.id).md, mtime: local.get(args.id).mtime, hash: await hash(local.get(args.id).md) }
          : { id: args.id, md: "", mtime: 0, hash: await hash("") };
      case "write": {
        const current = local.get(args.id);
        if (args.mtime !== undefined && current && current.mtime !== args.mtime) {
          return { conflict: { id: args.id, md: current.md, mtime: current.mtime } };
        }
        local.set(args.id, { id: args.id, md: args.md, mtime: ++clock });
        return { mtime: local.get(args.id).mtime };
      }
      case "delete": {
        const current = local.get(args.id);
        if (args.mtime !== undefined && current && current.mtime !== args.mtime) throw new Error("changed");
        local.delete(args.id);
        return true;
      }
      case "create": {
        const id = `new-${++created}`;
        local.set(id, { id, md: "", mtime: ++clock });
        return id;
      }
      case "conflict": {
        const id = `${args.id} conflict ${++created}`;
        local.set(id, { id, md: args.md, mtime: ++clock });
        return id;
      }
      case "hubFetch": {
        const url = new URL(`https://hub.test${args.path}`);
        for (const [key, value] of Object.entries(args.query || {})) url.searchParams.set(key, value);
        if (url.pathname === "/api/floatnote-device/notes" && args.method === "GET") {
          const cursor = Number(url.searchParams.get("cursor")) || 0;
          return { status: 200, body: { cursor: rev, reset: false, notes: changes.filter((change) => change.rev > cursor) } };
        }
        if (url.pathname === "/api/floatnote-device/notes/wait") {
          return { status: 200, body: { cursor: rev, reset: false, notes: [] } };
        }
        const id = decodeURIComponent(url.pathname.split("/").pop());
        if (args.method === "GET") {
          const note = remote.get(id);
          if (!note) return { status: 404, body: { error: "not found" } };
          if (note.deleted) return { status: 410, body: { error: "deleted" } };
          return { status: 200, body: view(note) };
        }
        if (args.method === "PUT") {
          return remotePut(id, args.body.md, args.body.base_rev || 0);
        }
        if (args.method === "DELETE") {
          return remoteDelete(id, Number(url.searchParams.get("base_rev")) || 0);
        }
        return { status: 400, body: { error: "bad request" } };
      }
      default:
        throw new Error(`unexpected command ${command}`);
    }
  };

  return { local, remote, changes, reports, call, remotePut, remoteDelete, journal: () => journal };
}

test("a note from the hub lands on disk without an empty conflict copy", async () => {
  const f = fixture();
  await f.remotePut("remote", "# Remote");
  const sync = createSync({ call: f.call, emit: (payload) => f.reports.push(payload) });
  await sync.start({ watch: false });
  expect(f.local.get("remote")?.md).toBe("# Remote");
  expect([...f.local.keys()].filter((id) => id.includes("conflict"))).toHaveLength(0);
  expect(f.reports.at(-1).state).toBe("synced");
});

test("a local note is pushed on the first pass", async () => {
  const f = fixture();
  f.local.set("local", { id: "local", md: "# Local", mtime: 1 });
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  expect(f.remote.get("local")?.md).toBe("# Local");
});

test("a change from another device updates the open note", async () => {
  const f = fixture();
  await f.remotePut("shared", "# One");
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  expect(f.local.get("shared")?.md).toBe("# One");
  await f.remotePut("shared", "# Two", 1);
  await sync.pass();
  expect(f.local.get("shared")?.md).toBe("# Two");
});

test("typing after a push doesn't come back as a conflict (the echo of our own revision)", async () => {
  const f = fixture();
  f.local.set("typing", { id: "typing", md: "# Shop", mtime: 1 });
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  expect(f.remote.get("typing")?.md).toBe("# Shop");
  // Keep typing: the next pass pulls our own revision 1 back before pushing.
  for (const md of ["# Shopping", "# Shopping list", "# Shopping list\n- milk"]) {
    f.local.set("typing", { id: "typing", md, mtime: f.local.get("typing").mtime + 100 });
    const result = await sync.pass();
    expect(result.conflicts).toBe(0);
  }
  expect(f.local.get("typing").md).toBe("# Shopping list\n- milk");
  expect(f.remote.get("typing").md).toBe("# Shopping list\n- milk");
  expect([...f.local.keys()]).toEqual(["typing"]);
});

test("both sides diverging keeps the newer one in place and the other as its own note", async () => {
  const f = fixture();
  await f.remotePut("shared", "# One");
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  const mine = f.local.get("shared");
  f.local.set("shared", { ...mine, md: "# Mine", mtime: 1 });
  await f.remotePut("shared", "# Theirs", 1);
  const result = await sync.pass();
  expect(result.conflicts).toBe(1);
  expect(f.local.get("shared")?.md).toBe("# Theirs");
  expect([...f.local.values()].some((note) => note.md === "# Mine" && note.id.includes("conflict"))).toBe(true);
});

test("a remote version that extends the local edit wins without a copy", async () => {
  const f = fixture();
  await f.remotePut("shared", "# One");
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  const mine = f.local.get("shared");
  f.local.set("shared", { ...mine, md: "# One two", mtime: mine.mtime + 1 });
  await f.remotePut("shared", "# One two three", 1);
  const result = await sync.pass();
  expect(result.conflicts).toBe(0);
  expect(f.local.get("shared")?.md).toBe("# One two three");
  expect(f.local.size).toBe(1);
});

test("a local edit that extends the remote one is pushed over it without a copy", async () => {
  const f = fixture();
  await f.remotePut("shared", "# One");
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  const mine = f.local.get("shared");
  await f.remotePut("shared", "# One two", 1);
  f.local.set("shared", { ...mine, md: "# One two three", mtime: mine.mtime + 1 });
  const result = await sync.pass();
  expect(result.conflicts).toBe(0);
  expect(f.local.get("shared")?.md).toBe("# One two three");
  expect(f.remote.get("shared")?.md).toBe("# One two three");
  expect(f.local.size).toBe(1);
});

test("a note deleted elsewhere but edited here comes back instead of being copied", async () => {
  const f = fixture();
  await f.remotePut("kept", "# Kept");
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  const mine = f.local.get("kept");
  f.local.set("kept", { ...mine, md: "# Kept, edited", mtime: mine.mtime + 1 });
  await f.remoteDelete("kept", 1);
  const result = await sync.pass();
  expect(result.conflicts).toBe(0);
  expect(f.local.get("kept")?.md).toBe("# Kept, edited");
  expect(f.remote.get("kept")?.md).toBe("# Kept, edited");
  expect(f.remote.get("kept")?.deleted).toBe(false);
  expect(f.local.size).toBe(1);
});

test("an empty new note isn't pushed until it has text", async () => {
  const f = fixture();
  f.local.set("blank", { id: "blank", md: "", mtime: 1 });
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  expect(f.remote.has("blank")).toBe(false);
});

test("pokes while typing push once after a pause", async () => {
  const f = fixture();
  const puts = [];
  const call = async (command, args) => {
    if (command === "hubFetch" && args.method === "PUT") puts.push(args.body.md);
    return f.call(command, args);
  };
  const sync = createSync({ call, emit: () => {}, quietMs: 40, maxWaitMs: 1000 });
  await sync.start({ watch: false });
  for (const md of ["a", "ab", "abc", "abcd"]) {
    f.local.set("n", { id: "n", md, mtime: md.length });
    sync.poke();
    await Bun.sleep(10);
  }
  await Bun.sleep(120);
  expect(puts).toEqual(["abcd"]);
});

test("a delete from another device removes a clean local note", async () => {
  const f = fixture();
  await f.remotePut("gone", "# Gone");
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  await f.remoteDelete("gone", 1);
  await sync.pass();
  expect(f.local.has("gone")).toBe(false);
});

test("without a hub the editor stays local", async () => {
  const f = fixture({ enabled: false });
  const sync = createSync({ call: f.call, emit: (payload) => f.reports.push(payload) });
  await sync.start({ watch: false });
  expect(f.reports.at(-1).state).toBe("local");
  expect(f.local.size).toBe(0);
});

test("typing between passes does not treat this device's own save as a conflict", async () => {
  const f = fixture();
  f.local.set("draft", { id: "draft", md: "# One", mtime: 1 });
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  for (const md of ["# One two", "# One two three", "# One two three four"]) {
    const note = f.local.get("draft");
    f.local.set("draft", { ...note, md, mtime: note.mtime + 100 });
    const result = await sync.pass();
    expect(result.conflicts).toBe(0);
    expect(f.local.get("draft")?.md).toBe(md);
    expect(f.remote.get("draft")?.md).toBe(md);
  }
  expect([...f.local.keys()].filter((id) => id.includes("conflict"))).toHaveLength(0);
});
