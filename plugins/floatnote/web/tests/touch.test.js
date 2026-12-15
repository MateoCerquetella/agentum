import { expect, test } from "bun:test";
import { NeedsClick, touchLabel, webTouch } from "../src/touch.js";

// A fake platform authenticator: PRF(salt) = HMAC(device secret, salt), as a real one is per credential.
async function fakeEnv({ resultsAtCreate = false, prf = true, secure = true, available = true } = {}) {
  const store = new Map();
  const deviceKey = await crypto.subtle.importKey("raw", crypto.getRandomValues(new Uint8Array(32)), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  const prfOf = async (salt) => new Uint8Array(await crypto.subtle.sign("HMAC", deviceKey, salt)).buffer;
  const prompts = [];
  const activation = { isActive: true };
  let refuseWithoutClick = false;
  const credentials = {
    async create({ publicKey }) {
      prompts.push("create");
      if (refuseWithoutClick && !activation.isActive) throw Object.assign(new Error("no gesture"), { name: "NotAllowedError" });
      expect(publicKey.rp.id).toBe("dash.cerq.lan");
      expect(publicKey.authenticatorSelection.userVerification).toBe("required");
      const salt = publicKey.extensions.prf.eval.first;
      const results = resultsAtCreate ? { first: await prfOf(salt) } : undefined;
      return { rawId: new Uint8Array([1, 2, 3]).buffer, getClientExtensionResults: () => (prf ? { prf: { enabled: true, ...(results ? { results } : {}) } } : {}) };
    },
    async get({ publicKey }) {
      prompts.push("get");
      if (refuseWithoutClick && !activation.isActive) throw Object.assign(new Error("no gesture"), { name: "NotAllowedError" });
      expect([...new Uint8Array(publicKey.allowCredentials[0].id)]).toEqual([1, 2, 3]);
      const first = await prfOf(publicKey.extensions.prf.eval.first);
      return { getClientExtensionResults: () => ({ prf: { results: { first } } }) };
    },
  };
  const env = {
    isSecureContext: secure,
    crypto,
    location: { hostname: "dash.cerq.lan" },
    navigator: { platform: "MacIntel", userAgent: "Safari", credentials, userActivation: activation },
    PublicKeyCredential: { isUserVerifyingPlatformAuthenticatorAvailable: async () => available },
    localStorage: { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => store.set(k, String(v)), removeItem: (k) => store.delete(k) },
  };
  return { env, store, prompts, activation, refuse: () => { refuseWithoutClick = true; } };
}

test("the notes password goes behind a passkey and comes back after a fingerprint", async () => {
  const f = await fakeEnv();
  const touch = webTouch(f.env);
  expect(await touch.biometry()).toEqual({ available: true, stored: false, label: "Touch ID" });
  await touch.secretSet({ password: "hunter2" });
  expect(f.prompts).toEqual(["create", "get"]);
  expect(await touch.biometry()).toEqual({ available: true, stored: true, label: "Touch ID" });
  // Only ciphertext is kept.
  expect([...f.store.values()].join("")).not.toContain("hunter2");
  expect(await touch.secretGet()).toBe("hunter2");
  await touch.secretClear();
  expect((await touch.biometry()).stored).toBe(false);
  await expect(touch.secretGet()).rejects.toThrow("isn't set up");
});

test("a browser that gives the secret at creation needs one fingerprint", async () => {
  const f = await fakeEnv({ resultsAtCreate: true });
  const touch = webTouch(f.env);
  await touch.secretSet({ password: "pw" });
  expect(f.prompts).toEqual(["create"]);
  expect(await touch.secretGet()).toBe("pw");
});

test("without a click the setup waits, and the next click only finishes it", async () => {
  const f = await fakeEnv();
  f.refuse();
  const touch = webTouch(f.env);
  f.activation.isActive = false;
  await expect(touch.secretSet({ password: "pw" })).rejects.toBeInstanceOf(NeedsClick);
  expect(f.prompts).toEqual(["create"]);
  f.activation.isActive = true;
  await touch.secretSet({ password: "pw" });
  await touch.secretGet();
  f.activation.isActive = false;
  f.prompts.length = 0;
  // A setup that created the passkey but couldn't read it yet reuses it.
  const g = await fakeEnv();
  const half = webTouch(g.env);
  g.refuse();
  // create succeeds (a click), the get right after it doesn't.
  const create = g.env.navigator.credentials.create;
  g.env.navigator.credentials.create = async (options) => { const made = await create(options); g.activation.isActive = false; return made; };
  await expect(half.secretSet({ password: "pw" })).rejects.toBeInstanceOf(NeedsClick);
  g.activation.isActive = true;
  g.prompts.length = 0;
  await half.secretSet({ password: "pw" });
  expect(g.prompts).toEqual(["get"]);
  expect(await half.secretGet()).toBe("pw");
});

test("no PRF, no secure page or no platform authenticator: Touch ID isn't offered", async () => {
  const noPrf = await fakeEnv({ prf: false });
  await expect(webTouch(noPrf.env).secretSet({ password: "pw" })).rejects.toThrow("can't use Touch ID");
  expect((await webTouch((await fakeEnv({ secure: false })).env).biometry()).available).toBe(false);
  expect((await webTouch((await fakeEnv({ available: false })).env).biometry()).available).toBe(false);
});

test("a passkey from another setup can't open the stored password", async () => {
  const f = await fakeEnv();
  const touch = webTouch(f.env);
  await touch.secretSet({ password: "pw" });
  const saved = JSON.parse(f.store.get("agentum.notes.touchid"));
  // Another device's (or a recreated) passkey: same id, different secret.
  const other = await fakeEnv();
  other.store.set("agentum.notes.touchid", JSON.stringify(saved));
  await expect(webTouch(other.env).secretGet()).rejects.toThrow("needs setting up again");
});

test("the label is Touch ID on Apple devices", () => {
  expect(touchLabel({ platform: "MacIntel" })).toBe("Touch ID");
  expect(touchLabel({ platform: "Win32", userAgent: "Windows" })).toBe("Fingerprint");
});
