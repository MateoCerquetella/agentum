// Touch ID for locked notes in Agentum's web page (the browser's side of the hosts' `biometry`,
// `secretGet`, `secretSet` and `secretClear` commands).
//
// A passkey on this device, with the WebAuthn PRF extension: the authenticator (Touch ID on a Mac,
// Windows Hello, a phone's fingerprint) turns a fixed salt into a secret only it can make, after
// checking it's you. That secret is the key (via HKDF) that encrypts the notes password, kept in
// this browser's localStorage. Without your fingerprint the stored password can't be read, and the
// password itself never leaves the page.
//
// Browsers ask for the fingerprint only on a click: when a prompt can't open (no click behind it),
// `secretSet` throws a NeedsClick error and the page offers a button that finishes the setup.
const KEY = "agentum.notes.touchid";
const INFO = new TextEncoder().encode("agentum notes password v1");

export class NeedsClick extends Error {
  constructor() {
    super("Touch ID needs a click to start.");
    this.name = "NeedsClick";
  }
}

const b64 = (bytes) => btoa(String.fromCharCode(...new Uint8Array(bytes)));
const unb64 = (text) => Uint8Array.from(atob(text), (c) => c.charCodeAt(0));

function load(storage) {
  try {
    const saved = JSON.parse(storage?.getItem(KEY) || "null");
    return saved && saved.v === 1 && saved.id && saved.salt ? saved : null;
  } catch {
    return null;
  }
}
function keep(storage, value) {
  try {
    if (value) storage?.setItem(KEY, JSON.stringify(value));
    else storage?.removeItem(KEY);
  } catch {
    // Private browsing: Touch ID just isn't kept.
  }
}

/** What the unlock pane shows: Touch ID on a Mac or iPhone, the device's own unlock elsewhere. */
export function touchLabel(nav = globalThis.navigator) {
  return /Mac|iPhone|iPad/.test(`${nav?.platform || ""} ${nav?.userAgent || ""}`) ? "Touch ID" : "Fingerprint";
}

/** Browser Touch ID, over `env` (the page's globals; tests pass their own). */
export function webTouch(env = globalThis) {
  const storage = env.localStorage;
  const credentials = env.navigator?.credentials;
  const subtle = env.crypto?.subtle;
  const label = touchLabel(env.navigator);

  async function available() {
    if (!env.isSecureContext || !credentials || !subtle || !env.PublicKeyCredential) return false;
    try {
      return !!(await env.PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable());
    } catch {
      return false;
    }
  }

  async function aesKey(secret) {
    const base = await subtle.importKey("raw", secret, "HKDF", false, ["deriveKey"]);
    return subtle.deriveKey(
      { name: "HKDF", hash: "SHA-256", salt: new Uint8Array(32), info: INFO },
      base, { name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"],
    );
  }

  /** The PRF secret for the saved passkey: one fingerprint. */
  async function secretOf(saved) {
    let assertion;
    try {
      assertion = await credentials.get({
        publicKey: {
          challenge: env.crypto.getRandomValues(new Uint8Array(32)),
          rpId: env.location.hostname,
          allowCredentials: [{ type: "public-key", id: unb64(saved.id) }],
          userVerification: "required",
          timeout: 60_000,
          extensions: { prf: { eval: { first: unb64(saved.salt) } } },
        },
      });
    } catch (error) {
      if (error?.name === "NotAllowedError" && !env.navigator?.userActivation?.isActive) throw new NeedsClick();
      throw error;
    }
    const first = assertion?.getClientExtensionResults?.().prf?.results?.first;
    if (!first) throw new Error(`This browser can't use ${label} for notes.`);
    return first;
  }

  async function seal(saved, secret, password) {
    const iv = env.crypto.getRandomValues(new Uint8Array(12));
    const ct = await subtle.encrypt({ name: "AES-GCM", iv }, await aesKey(secret), new TextEncoder().encode(password));
    keep(storage, { ...saved, pending: undefined, iv: b64(iv), ct: b64(ct) });
  }

  return {
    label,
    async biometry() {
      const saved = load(storage);
      return { available: await available(), stored: !!saved?.ct, label };
    },

    /** Keeps `password` behind a new passkey (or the one a cancelled setup left). */
    async secretSet({ password }) {
      if (!password) throw new Error("missing password");
      if (!(await available())) throw new Error(`${label} isn't available in this browser.`);
      let saved = load(storage);
      if (!saved?.pending) {
        const salt = env.crypto.getRandomValues(new Uint8Array(32));
        let created;
        try {
          created = await credentials.create({
            publicKey: {
              rp: { name: "Agentum", id: env.location.hostname },
              user: { id: env.crypto.getRandomValues(new Uint8Array(16)), name: "Agentum notes", displayName: "Agentum locked notes" },
              challenge: env.crypto.getRandomValues(new Uint8Array(32)),
              pubKeyCredParams: [{ type: "public-key", alg: -7 }, { type: "public-key", alg: -257 }],
              authenticatorSelection: { authenticatorAttachment: "platform", userVerification: "required", residentKey: "preferred" },
              timeout: 60_000,
              extensions: { prf: { eval: { first: salt } } },
            },
          });
        } catch (error) {
          if (error?.name === "NotAllowedError" && !env.navigator?.userActivation?.isActive) throw new NeedsClick();
          throw error;
        }
        const prf = created?.getClientExtensionResults?.().prf;
        if (!prf || prf.enabled === false) throw new Error(`This browser can't use ${label} for notes.`);
        saved = { v: 1, id: b64(created.rawId), salt: b64(salt), pending: true };
        keep(storage, saved);
        // Some browsers give the secret right away; the rest need one more fingerprint.
        if (prf.results?.first) {
          await seal(saved, prf.results.first, password);
          return true;
        }
      }
      await seal(saved, await secretOf(saved), password);
      return true;
    },

    /** The notes password, after a fingerprint. */
    async secretGet() {
      const saved = load(storage);
      if (!saved?.ct) throw new Error(`${label} isn't set up for notes in this browser.`);
      const secret = await secretOf(saved);
      try {
        const plain = await subtle.decrypt({ name: "AES-GCM", iv: unb64(saved.iv) }, await aesKey(secret), unb64(saved.ct));
        return new TextDecoder().decode(plain);
      } catch {
        throw new Error(`${label} for notes needs setting up again.`);
      }
    },

    async secretClear() {
      keep(storage, null);
      return true;
    },
  };
}
