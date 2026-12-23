import { expect, test } from "bun:test";
import { NOT_CONNECTED, createSync } from "../src/sync.js";

async function hash(md) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(md));
  return [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

function fixture({ enabled = true, epoch = "e1" } = {}) {
  const local = new Map();
  const remote = new Map();
  const changes = [];
  const reports = [];
  const puts = [];
  let rev = 0;
  let clock = 0;
  let journal = { cursor: 0, notes: {} };
  let created = 0;
  let currentEpoch = epoch;
  let origin = "https://hub.test";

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
        return { enabled, origin };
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
          return { status: 200, body: { cursor: rev, reset: cursor > rev, epoch: currentEpoch, notes: changes.filter((change) => change.rev > cursor) } };
        }
        if (url.pathname === "/api/floatnote-device/notes/wait") {
          const cursor = Number(url.searchParams.get("cursor")) || 0;
          return { status: 200, body: { cursor: rev, reset: cursor > rev, epoch: currentEpoch, notes: [] } };
        }
        const id = decodeURIComponent(url.pathname.split("/").pop());
        if (args.method === "GET") {
          const note = remote.get(id);
          if (!note) return { status: 404, body: { error: "not found" } };
          if (note.deleted) return { status: 410, body: { error: "deleted" } };
          return { status: 200, body: view(note) };
        }
        if (args.method === "PUT") {
          puts.push({ id, ...args.body });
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

  return {
    local, remote, changes, reports, puts, call, remotePut, remoteDelete,
    journal: () => journal,
    setEpoch: (next) => { currentEpoch = next; },
    setOrigin: (next) => { origin = next; },
  };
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

test("a note new to the hub goes with its own date; an edit doesn't", async () => {
  const f = fixture();
  f.local.set("imported", { id: "imported", md: "From Apple Notes", mtime: 1_552_000_000 });
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  expect(f.puts).toEqual([{ id: "imported", md: "From Apple Notes", base_rev: 0, mtime: 1_552_000_000 }]);
  f.local.set("imported", { id: "imported", md: "From Apple Notes, edited", mtime: 1_552_000_100 });
  await sync.syncNow();
  expect(f.puts.at(-1)).toEqual({ id: "imported", md: "From Apple Notes, edited", base_rev: 1 });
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

test("a hub reset re-pulls notes even when the old journal had higher revisions", async () => {
  const f = fixture();
  await f.remotePut("shared", "# From the hub"); // rev 1
  f.journal().cursor = 120;
  f.journal().epoch = "e1";
  f.journal().notes["shared"] = { rev: 99, hash: await hash("# Old hub copy"), deleted: false };
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  expect(f.local.get("shared")?.md).toBe("# From the hub");
});

test("a reset local file is overwritten by the hub's copy, not treated as a conflict", async () => {
  const f = fixture();
  f.local.set("clean", { id: "clean", md: "# Old", mtime: 100 });
  await f.remotePut("clean", "# New");
  f.journal().cursor = 120;
  f.journal().epoch = "e1";
  // The journal from before the reset says this device last synced "# Old".
  f.journal().notes["clean"] = { rev: 99, hash: await hash("# Old"), deleted: false };
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  expect(f.local.get("clean")?.md).toBe("# New");
  expect(f.local.size).toBe(1);
});

test("a changed hub address pulls all of the new hub's notes from the start", async () => {
  const f = fixture();
  await f.remotePut("shared", "# New hub"); // rev 1
  await f.remotePut("a", "A"); // rev 2
  await f.remotePut("b", "B"); // rev 3, past the old cursor
  f.journal().origin = "https://old.hub";
  f.journal().cursor = 2;
  f.journal().epoch = "e1";
  f.journal().notes["shared"] = { rev: 90, hash: await hash("# Old hub"), deleted: false };
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  expect(f.local.get("shared")?.md).toBe("# New hub");
});

test("a new hub epoch re-pulls the notes even when its revisions are past the cursor", async () => {
  const f = fixture();
  await f.remotePut("shared", "# New hub"); // rev 1
  await f.remotePut("a", "A"); // rev 2
  await f.remotePut("b", "B"); // rev 3, past the old cursor
  f.setEpoch("e2");
  f.journal().origin = "https://hub.test";
  f.journal().cursor = 2;
  f.journal().epoch = "e1";
  f.journal().notes["shared"] = { rev: 90, hash: await hash("# Old hub"), deleted: false };
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  expect(f.local.get("shared")?.md).toBe("# New hub");
});

test("a new hub epoch re-pushes local notes the old journal hid", async () => {
  const f = fixture();
  await f.remotePut("hub", "Hub note"); // rev 1, epoch e1
  f.local.set("local-only", { id: "local-only", md: "Local note", mtime: 1 });
  // An old hub's journal says this note is already synced, but this hub has never seen it.
  f.journal().origin = "https://hub.test";
  f.journal().epoch = "old";
  f.journal().cursor = 1;
  f.journal().notes["local-only"] = { rev: 50, hash: await hash("Local note"), deleted: false };
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  expect(f.remote.get("local-only")?.md).toBe("Local note");
  expect(f.local.get("hub")?.md).toBe("Hub note");
});

test("a hub reset re-pushes local notes the old journal hid", async () => {
  const f = fixture();
  await f.remotePut("hub", "Hub note"); // rev 1
  f.local.set("local-only", { id: "local-only", md: "Local", mtime: 1 });
  f.journal().origin = "https://hub.test";
  f.journal().epoch = "e1";
  f.journal().cursor = 120; // past the hub's revisions: reset
  f.journal().notes["local-only"] = { rev: 50, hash: await hash("Local"), deleted: false };
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  expect(f.remote.get("local-only")?.md).toBe("Local");
});

test("Sync now re-pushes a local note the journal wrongly marked as synced", async () => {
  const f = fixture();
  // A stale journal (same hub, same epoch) says the Mac's note is on the hub; it isn't.
  f.local.set("mac", { id: "mac", md: "Written on the Mac", mtime: 1 });
  f.journal().origin = "https://hub.test";
  f.journal().epoch = "e1";
  f.journal().notes.mac = { rev: 5, hash: await hash("Written on the Mac"), deleted: false };
  const sync = createSync({ call: f.call, emit: () => {} });
  await sync.start({ watch: false });
  expect(f.remote.get("mac")).toBeUndefined();
  await sync.syncNow();
  expect(f.remote.get("mac")?.md).toBe("Written on the Mac");
});

test("Sync now pulls the hub's notes and reports synced", async () => {
  const f = fixture();
  const sync = createSync({ call: f.call, emit: (payload) => f.reports.push(payload) });
  await sync.start({ watch: false });
  await f.remotePut("mars", "From mars");
  const result = await sync.syncNow();
  expect(result.ids).toEqual(["mars"]);
  expect(f.local.get("mars")?.md).toBe("From mars");
  expect(f.reports.at(-1).state).toBe("synced");
});

test("Sync now without a hub says how to connect", async () => {
  const f = fixture({ enabled: false });
  const sync = createSync({ call: f.call, emit: (payload) => f.reports.push(payload) });
  await sync.start({ watch: false });
  await expect(sync.syncNow()).rejects.toThrow(NOT_CONNECTED);
});

test("Sync now passes on why the hub refused", async () => {
  const f = fixture();
  const sync = createSync({ call: f.call, emit: (payload) => f.reports.push(payload) });
  await sync.start({ watch: false });
  const call = f.call;
  const refusing = createSync({
    call: (command, args) => command === "hubFetch" ? Promise.resolve({ status: 401, body: {} }) : call(command, args),
    emit: (payload) => f.reports.push(payload),
  });
  await refusing.start({ watch: false }).catch(() => {});
  await expect(refusing.syncNow()).rejects.toThrow("The hub refused this device key.");
  expect(f.reports.at(-1).state).toBe("offline");
});

/** A hub that takes notes up to `max` characters; `gets`: the long polls that reached it. */
function smallHub(f, max) {
  const seen = { max, waits: 0, sent: [] };
  const call = async (command, args) => {
    if (command === "hubFetch" && args.path.endsWith("/notes/wait")) seen.waits++;
    if (command === "hubFetch" && args.method === "PUT") {
      seen.sent.push(decodeURIComponent(args.path.split("/").pop()));
      if (args.body.md.length > seen.max) return { status: 413, body: { error: "This note is too big to sync (over 10 MB)." } };
    }
    return f.call(command, args);
  };
  return { seen, call };
}

test("a note too big for the hub stays here; the others, deletes and live changes still sync", async () => {
  const f = fixture();
  const { seen, call } = smallHub(f, 50);
  f.local.set("gone", { id: "gone", md: "Deleted later", mtime: 1 });
  const sync = createSync({ call, emit: (payload) => f.reports.push(payload) });
  await sync.start({ watch: false });
  f.local.delete("gone");
  f.local.set("big", { id: "big", md: "x".repeat(60), mtime: 2 });
  f.local.set("after", { id: "after", md: "Listed after it", mtime: 3 });
  await sync.pass();
  expect(f.remote.get("after").md).toBe("Listed after it");
  expect(f.remote.get("gone").deleted).toBe(true);
  expect(f.remote.has("big")).toBe(false);
  expect(f.local.get("big").md.length).toBe(60);
  expect(f.reports.at(-1)).toMatchObject({ state: "refused", refused: [{ id: "big", error: "This note is too big to sync (over 10 MB)." }] });

  // Not sent again and again while it's the same text.
  await sync.pass();
  await sync.pass();
  expect(seen.sent.filter((id) => id === "big").length).toBe(1);

  // Shortened, it goes.
  f.local.set("big", { id: "big", md: "Shorter now", mtime: 9 });
  await sync.pass();
  expect(f.remote.get("big").md).toBe("Shorter now");
  expect(f.reports.at(-1)).toMatchObject({ state: "synced", refused: [] });
});

test("the app keeps listening for changes with a note the hub refuses; Sync now tries it again", async () => {
  const f = fixture();
  const { seen, call } = smallHub(f, 50);
  f.local.set("big", { id: "big", md: "x".repeat(60), mtime: 1 });
  const slow = async (command, args) => {
    if (command === "hubFetch" && args.path.endsWith("/notes/wait")) await new Promise((done) => setTimeout(done, 5));
    return call(command, args);
  };
  const sync = createSync({ call: slow, emit: (payload) => f.reports.push(payload) });
  await sync.start();
  await new Promise((done) => setTimeout(done, 60));
  expect(seen.waits).toBeGreaterThan(1);
  expect(f.reports.some((r) => r.state === "offline")).toBe(false);
  expect((await sync.syncNow()).refused.map((r) => r.id)).toEqual(["big"]);
  // The hub takes longer notes since its update.
  seen.max = 1000;
  expect((await sync.syncNow()).refused).toEqual([]);
  sync.stop();
  expect(f.remote.get("big").md.length).toBe(60);
});

test("a note's text gets longer than the default to go over a slow connection", async () => {
  const f = fixture();
  await f.remotePut("theirs", "From mars");
  f.local.set("mine", { id: "mine", md: "From the Mac", mtime: 1 });
  const times = [];
  const call = (command, args) => {
    if (command === "hubFetch" && /\/notes\/(mine|theirs)$/.test(args.path)) times.push([args.method, args.timeout]);
    return f.call(command, args);
  };
  await createSync({ call }).start({ watch: false });
  expect(times).toEqual([["GET", 45], ["PUT", 45]]);
});
