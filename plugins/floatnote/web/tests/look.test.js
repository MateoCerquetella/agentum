import { describe, expect, test } from "bun:test";
import { DEFAULT_LOOK, fetchLook, isDark, normalLook, quickNoteColors, rememberLook, saveLook, savedLook, tokens } from "../src/look.js";

const store = () => {
  const m = new Map();
  return { getItem: (k) => (m.has(k) ? m.get(k) : null), setItem: (k, v) => m.set(k, String(v)) };
};

describe("Agentum's look in Agentum Notes", () => {
  test("a look the hub sends is made safe", () => {
    expect(normalLook({ theme: "studio", mode: "dark" })).toEqual({ theme: "studio", mode: "dark" });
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
    expect(normalLook({ theme: "notes", mode: "light" })).toEqual({ theme: "notes", mode: "light" });
    const light = tokens({ theme: "notes" }, false);
    expect([light.bg, light.primary, light.radius]).toEqual(["#ffffff", "#c99700", "8px"]);
    expect(light.font).toContain("-apple-system");
    expect(light.font).toContain("'Inter'");
    for (const v of Object.values(quickNoteColors({ theme: "notes" }, true))) expect(v).toMatch(/^#[0-9a-f]{6}$/);
  });

  test("the hub's look is asked for and kept; none without a hub", async () => {
    const storage = store();
    const asked = [];
    const call = async (cmd, args) => {
      asked.push(cmd === "hubFetch" ? args.path : cmd);
      return cmd === "hub" ? { enabled: true } : { status: 200, body: { theme: "studio", mode: "light" } };
    };
    expect(await fetchLook(call, storage)).toEqual({ theme: "studio", mode: "light" });
    expect(asked).toEqual(["hub", "/api/floatnote-device/look"]);
    expect(savedLook(storage)).toEqual({ theme: "studio", mode: "light" });
    expect(await fetchLook(async () => ({ enabled: false }), store())).toBe(null);
    expect(await fetchLook(async (cmd) => (cmd === "hub" ? { enabled: true } : { status: 401 }), store())).toBe(null);
    expect(savedLook(store())).toEqual(DEFAULT_LOOK);
    expect(savedLook({ getItem: () => "{" })).toEqual(DEFAULT_LOOK);
  });

  test("the Notes app can change Agentum's look and keeps it", async () => {
    const storage = store();
    const calls = [];
    const call = async (cmd, args) => {
      calls.push([cmd, args.method, args.path, args.body]);
      return { status: 200, body: { theme: "studio", mode: "dark" } };
    };
    expect(await saveLook(call, "studio", "dark", storage)).toEqual({ theme: "studio", mode: "dark" });
    expect(calls).toEqual([["hubFetch", "PUT", "/api/floatnote-device/look", { theme: "studio", mode: "dark" }]]);
    expect(savedLook(storage)).toEqual({ theme: "studio", mode: "dark" });
    expect(rememberLook({ theme: "nope", mode: "sepia" }, storage)).toEqual(DEFAULT_LOOK);
    expect(await saveLook(async () => ({ status: 400, body: { error: "no" } }), "studio", "dark", store())).toBe(null);
  });
});
