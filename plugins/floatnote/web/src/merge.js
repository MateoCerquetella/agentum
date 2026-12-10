// How two versions of one note settle without asking anyone. Shared by the hub sync and both
// editors, so a note edited on two computers ends the same way wherever it's noticed.

/**
 * `mine` is the version being written here, `theirs` the one already saved (on disk or on the
 * hub). A version that already contains the other one is simply newer: it wins and nothing is
 * copied. Only two versions that really diverged keep the loser as its own note; then the newer
 * one (`mineNewer`) stays in place.
 */
export function settle(mine, theirs, mineNewer = true) {
  const a = (mine ?? "").trim();
  const b = (theirs ?? "").trim();
  if (a === b || !b || a.includes(b)) return { keep: "mine", copy: false };
  if (!a || b.includes(a)) return { keep: "theirs", copy: false };
  return { keep: mineNewer ? "mine" : "theirs", copy: true };
}

export function stamp(date = new Date()) {
  const pad = (value) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}.${pad(date.getMinutes())}.${pad(date.getSeconds())}`;
}

/** A free id for the copy of `id` that lost a conflict. */
export async function copyId(call, id) {
  const listed = await call("list").catch(() => []);
  const existing = new Set((listed || []).map((note) => note.id));
  const base = `${id} conflict ${stamp()}`.slice(0, 180);
  let copy = base;
  for (let n = 2; existing.has(copy); n++) copy = `${base} ${n}`;
  return copy;
}
