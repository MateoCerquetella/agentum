import { describe, expect, test } from "bun:test";
import { DEFAULT_LOOK, FONTS, THEMES, fetchLook, isDark, normalLook, pageLook, quickNoteColors, rememberLook, saveLook, savedLook, tokens } from "../src/look.js";

const store = () => {
  const m = new Map();
  return { getItem: (k) => (m.has(k) ? m.get(k) : null), setItem: (k, v) => m.set(k, String(v)), removeItem: (k) => m.delete(k) };
};

describe("Agentum's look in Agentum Notes", () => {
  test("a look the hub sends is made safe", () => {
    expect(normalLook({ theme: "studio", mode: "dark" })).toEqual({ theme: "studio", mode: "dark", font: "" });
    expect(normalLook({ theme: "nope", mode: "sepia" })).toEqual(DEFAULT_LOOK);
    expect(normalLook({ theme: "_" })).toEqual(DEFAULT_LOOK);
    expect(normalLook(null)).toEqual(DEFAULT_LOOK);
  });

  test("light or dark: the look's own, else the device's", () => {
    expect(isDark({ mode: "dark" }, false)).toBe(true);
    expect(isDark({ mode: "light" }, true)).toBe(false);
    expect(isDark({ mode: "system" }, true)).toBe(true);
  });

  test("Glance and Studio, as Agentum draws them", () => {
    const glance = tokens({ theme: "glance" }, true);
    expect([glance.bg, glance.primary, glance.radius]).toEqual(["#232638", "#8aaef4", "6px"]);
    expect(glance.font).toContain("JetBrains Mono");
    expect(tokens({ theme: "studio" }, false).font).toContain("Geist");
    expect(quickNoteColors({ theme: "glance" }, false)).toMatchObject({ ground: "#f4f5fa", bright: "#1e2131", accent: "#4766c4", hair: "#d5d9e7" });
    for (const v of Object.values(quickNoteColors({ theme: "studio" }, true))) expect(v).toMatch(/^#[0-9a-f]{6}$/);
  });

  test("Notes, the macOS Notes look: white paper and yellow, in the system's type", () => {
    expect(normalLook({ theme: "notes", mode: "light" })).toEqual({ theme: "notes", mode: "light", font: "" });
    const light = tokens({ theme: "notes" }, false);
    expect([light.bg, light.primary, light.radius]).toEqual(["#ffffff", "#c99700", "8px"]);
    expect(light.font).toContain("-apple-system");
    expect(light.font).toContain("'Inter'");
    for (const v of Object.values(quickNoteColors({ theme: "notes" }, true))) expect(v).toMatch(/^#[0-9a-f]{6}$/);
  });

  test("every look has all its colours, in light and dark, and the ones that are gone fall back", () => {
    expect(THEMES).toEqual([["glance", "Glance"], ["studio", "Studio"], ["lavender", "Lavender"], ["ember", "Ember"], ["forest", "Forest"], ["notes", "Notes"], ["paper", "Paperlike"]]);
    const names = Object.keys(tokens({ theme: "glance" }, true)).sort();
    for (const [theme] of THEMES) {
      for (const dark of [false, true]) {
        expect(Object.keys(tokens({ theme }, dark)).sort()).toEqual(names);
        for (const v of Object.values(quickNoteColors({ theme }, dark))) expect(v).toMatch(/^#[0-9a-f]{6}$/);
      }
    }
    expect(normalLook({ theme: "monokai", mode: "dark" })).toEqual({ theme: "glance", mode: "dark", font: "" });
    expect(normalLook({ theme: "glass", mode: "dark" })).toEqual({ theme: "glance", mode: "dark", font: "" });
  });

  test("the page's look, also when it's drawn on another one's shell", () => {
    expect(pageLook({ dataset: { theme: "ember", scheme: "light" } })).toEqual({ theme: "ember", mode: "light", font: "" });
    expect(pageLook({ dataset: { theme: "studio", look: "paper", scheme: "dark" } })).toEqual({ theme: "paper", mode: "dark", font: "" });
    expect(pageLook({ dataset: {} })).toBeNull();
  });

  test("a font over the look's own; code keeps the look's monospaced one", () => {
    expect(FONTS.map(([id]) => id)).toEqual(["", "geist", "inter", "system", "jetbrains", "geist-mono"]);
    const own = tokens({ theme: "glance" }, true), inter = tokens({ theme: "glance", font: "inter" }, true);
    expect(own.font).toContain("JetBrains Mono");
    expect(inter.font).toContain("'Inter'");
    expect({ ...inter, font: own.font }).toEqual(own);
    for (const font of ["_", "comic", "toString", 7, null]) expect(normalLook({ theme: "studio", mode: "dark", font })).toEqual({ theme: "studio", mode: "dark", font: "" });
    for (const [id] of FONTS) expect(normalLook({ theme: "studio", mode: "dark", font: id }).font).toBe(id);
  });

  test("a hub from before fonts doesn't undo the one picked here; a newer one's word counts", async () => {
    const storage = store();
    rememberLook({ theme: "ember", mode: "dark", font: "geist" }, storage);
    const mars = host({ theme: "forest", mode: "dark" });
    expect(await fetchLook(mars.call, storage)).toEqual({ theme: "forest", mode: "dark", font: "geist" });
    mars.hub = { theme: "forest", mode: "dark", font: "" };
    expect(await fetchLook(mars.call, storage)).toEqual({ theme: "forest", mode: "dark", font: "" });
  });

  test("the hub's look is asked for and kept; none without a hub", async () => {
    const storage = store();
    const asked = [];
    const call = async (cmd, args) => {
      asked.push(cmd === "hubFetch" ? args.path : cmd);
      return cmd === "hub" ? { enabled: true } : { status: 200, body: { theme: "studio", mode: "light" } };
    };
    expect(await fetchLook(call, storage)).toEqual({ theme: "studio", mode: "light", font: "" });
    expect(asked).toEqual(["hub", "/api/floatnote-device/look"]);
    expect(savedLook(storage)).toEqual({ theme: "studio", mode: "light", font: "" });
    expect(await fetchLook(async () => ({ enabled: false }), store())).toBe(null);
    expect(await fetchLook(async (cmd) => (cmd === "hub" ? { enabled: true } : { status: 401 }), store())).toBe(null);
    expect(savedLook(store())).toEqual(DEFAULT_LOOK);
    expect(savedLook({ getItem: () => "{" })).toEqual(DEFAULT_LOOK);
  });

  /** A host whose hub keeps the look it's given; `hub` null: not reachable. */
  const host = (hub, info = { enabled: true, machine: "mars", os: "linux" }) => {
    const asked = [];
    const box = { hub, asked };
    box.call = async (cmd, args) => {
      if (cmd === "hub") return info;
      asked.push([args.method, args.path, args.query, args.body]);
      if (!box.hub) throw new Error("offline");
      if (args.body) box.hub = args.body;
      return { status: 200, body: box.hub };
    };
    return box;
  };

  test("a look is this computer's: the hub is told which one it is", async () => {
    const storage = store();
    const mars = host({ theme: "glance", mode: "system" });
    expect(await saveLook(mars.call, { theme: "ember", mode: "dark" }, storage)).toEqual({ theme: "ember", mode: "dark", font: "" });
    expect(await fetchLook(mars.call, storage)).toEqual({ theme: "ember", mode: "dark", font: "" });
    const on = { machine: "mars", os: "linux" };
    expect(mars.asked).toEqual([
      ["PUT", "/api/floatnote-device/look", on, { theme: "ember", mode: "dark", font: "" }],
      ["GET", "/api/floatnote-device/look", on, undefined],
    ]);
    expect(savedLook(storage)).toEqual({ theme: "ember", mode: "dark", font: "" });
    expect(rememberLook({ theme: "nope", mode: "sepia" }, storage)).toEqual(DEFAULT_LOOK);
  });

  test("a look picked offline stays, and reaches the hub once it's back", async () => {
    const storage = store();
    const mars = host(null);
    expect(await saveLook(mars.call, { theme: "forest", mode: "light" }, storage)).toEqual({ theme: "forest", mode: "light", font: "" });
    expect(await fetchLook(mars.call, storage)).toEqual({ theme: "forest", mode: "light", font: "" });
    mars.hub = { theme: "glance", mode: "system" };
    expect(await fetchLook(mars.call, storage)).toEqual({ theme: "forest", mode: "light", font: "" });
    expect(mars.hub).toEqual({ theme: "forest", mode: "light", font: "" });
    // From then on the hub's word counts again.
    mars.hub = { theme: "notes", mode: "dark" };
    expect(await fetchLook(mars.call, storage)).toEqual({ theme: "notes", mode: "dark", font: "" });
    // Without Agentum the pick is just kept.
    const alone = store();
    expect(await saveLook(host(null, { enabled: false }).call, { theme: "lavender", mode: "system" }, alone)).toEqual({ theme: "lavender", mode: "system", font: "" });
    expect(savedLook(alone)).toEqual({ theme: "lavender", mode: "system", font: "" });
  });
});
