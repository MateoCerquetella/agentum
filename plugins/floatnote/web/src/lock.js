// Locked notes, as in Apple Notes: one notes password locks any note. The title stays readable (the
// lists show it); the whole note is encrypted (AES-256-GCM, key from PBKDF2-SHA256) and kept in the
// same Markdown file, so it syncs, and the hub and Agentum only ever see the ciphertext:
//
//   # Groceries
//
//   🔒 Locked note
//
//   ```agentum-lock
//   {"v":1,"kdf":"pbkdf2-sha256","iter":600000,"salt":"…","iv":"…","hint":"…"}
//   <base64 ciphertext, wrapped>
//   ```
//
// A code block, so an editor that doesn't know about locks (an older app) keeps it intact.
// Unlocking happens here, in the page: the password is never sent anywhere. `vault` holds the
// password while notes are unlocked and forgets it on `lock()` (Lock Now, or after a while).
import { gcm } from "@noble/ciphers/aes.js";
import { pbkdf2Async } from "@noble/hashes/pbkdf2.js";
import { sha256 } from "@noble/hashes/sha2.js";

export const FENCE = "agentum-lock";
const ITERATIONS = 600_000;
const AAD = new TextEncoder().encode("agentum-lock v1");
const BLOCK = new RegExp("^```" + FENCE + "[ \\t]*\\n([\\s\\S]*?)\\n```[ \\t]*$", "m");

export class WrongPassword extends Error {
  constructor() {
    super("That isn't the notes password.");
    this.name = "WrongPassword";
  }
}

/** Whether a note's text (or the start of it, as lists carry) is a locked note. */
export function isLocked(md) {
  return new RegExp("^```" + FENCE + "[ \\t]*$", "m").test(md || "");
}

/** The first line with text, without Markdown marks: what lists use as the title. */
export function titleOf(md) {
  for (let line of (md || "").split("\n")) {
    line = line
      .replace(/^\s*(#{1,6}\s+|[-*+]\s+(\[[ xX]\]\s+)?|\d+[.)]\s+|>\s*)/, "")
      .replace(/[*_~`|]/g, "")
      .trim();
    if (line) return line.slice(0, 120);
  }
  return "";
}

/** The parts of a locked note, or null when `md` isn't one (or is damaged). */
export function parseLock(md) {
  const match = BLOCK.exec(md || "");
  if (!match) return null;
  const [first, ...rest] = match[1].split("\n");
  try {
    const meta = JSON.parse(first);
    if (meta.v !== 1 || !meta.salt || !meta.iv) return null;
    return { meta, ct: rest.join("").trim(), title: titleOf(md.slice(0, match.index)) };
  } catch {
    return null;
  }
}

const b64 = (bytes) => {
  let text = "";
  for (let i = 0; i < bytes.length; i += 0x8000) text += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(text);
};
const unb64 = (text) => Uint8Array.from(atob(text), (c) => c.charCodeAt(0));
const random = (n) => crypto.getRandomValues(new Uint8Array(n));
// WebCrypto only exists in secure contexts (Agentum over plain http has none): noble does the same
// sums in JS there.
const subtle = () => (globalThis.isSecureContext !== false && globalThis.crypto?.subtle) || null;

async function deriveBytes(password, salt, iterations) {
  const pw = new TextEncoder().encode(password.normalize("NFC"));
  const s = subtle();
  if (s) {
    try {
      const base = await s.importKey("raw", pw, "PBKDF2", false, ["deriveBits"]);
      return new Uint8Array(await s.deriveBits({ name: "PBKDF2", hash: "SHA-256", salt, iterations }, base, 256));
    } catch {
      // Fall through to the JS version.
    }
  }
  return pbkdf2Async(sha256, pw, salt, { c: iterations, dkLen: 32 });
}

async function encrypt(key, iv, data) {
  const s = subtle();
  if (s) {
    try {
      const k = await s.importKey("raw", key, "AES-GCM", false, ["encrypt"]);
      return new Uint8Array(await s.encrypt({ name: "AES-GCM", iv, additionalData: AAD }, k, data));
    } catch {
      // Fall through.
    }
  }
  return gcm(key, iv, AAD).encrypt(data);
}

async function decrypt(key, iv, data) {
  const s = subtle();
  if (s) {
    let k;
    try {
      k = await s.importKey("raw", key, "AES-GCM", false, ["decrypt"]);
    } catch {
      k = null;
    }
    if (k) {
      try {
        return new Uint8Array(await s.decrypt({ name: "AES-GCM", iv, additionalData: AAD }, k, data));
      } catch {
        throw new WrongPassword();
      }
    }
  }
  try {
    return gcm(key, iv, AAD).decrypt(data);
  } catch {
    throw new WrongPassword();
  }
}

/** Derived keys, by password and salt: PBKDF2 is slow on purpose, so each runs once. */
const keys = new Map();
function keyFor(password, salt, iterations) {
  const id = `${iterations}:${salt}:${b64(sha256(new TextEncoder().encode(password)))}`;
  if (!keys.has(id)) {
    const derived = deriveBytes(password, unb64(salt), iterations);
    derived.catch(() => keys.delete(id));
    keys.set(id, derived);
  }
  return keys.get(id);
}

/** The note's text from a locked note. Throws WrongPassword. */
export async function unseal(md, password) {
  const lock = parseLock(md);
  if (!lock) throw new Error("This locked note is damaged.");
  const key = await keyFor(password, lock.meta.salt, lock.meta.iter || ITERATIONS);
  const plain = await decrypt(key, unb64(lock.meta.iv), unb64(lock.ct));
  return new TextDecoder().decode(plain);
}

/**
 * `plain` as a locked note. `like` is another locked note (or its meta) to share the salt with, so
 * one key opens them all; a fresh salt otherwise.
 */
export async function seal(plain, password, { like = null, hint = "" } = {}) {
  const base = typeof like === "string" ? parseLock(like)?.meta : like;
  const salt = base?.salt || b64(random(16));
  const iter = base?.iter || ITERATIONS;
  const key = await keyFor(password, salt, iter);
  const iv = random(12);
  const ct = await encrypt(key, iv, new TextEncoder().encode(plain));
  const meta = { v: 1, kdf: "pbkdf2-sha256", iter, salt, iv: b64(iv) };
  const why = (hint || base?.hint || "").trim();
  if (why) meta.hint = why.slice(0, 200);
  const title = titleOf(plain) || "Locked Note";
  const wrapped = b64(ct).match(/.{1,76}/g)?.join("\n") || "";
  return `# ${title}\n\n🔒 Locked note\n\n\`\`\`${FENCE}\n${JSON.stringify(meta)}\n${wrapped}\n\`\`\`\n`;
}

/**
 * The open session: the notes password while notes are unlocked. It locks again after
 * `idleMs` without use, a minute after the page is hidden (the window closed), or on `lock()`.
 * Listeners hear `unlocked` and `locking` (to save first, with the key still here) then `locked`.
 */
function makeVault({ idleMs = 10 * 60_000, hiddenMs = 60_000 } = {}) {
  let password = null;
  let idle = null;
  let hidden = null;
  const listeners = new Set();
  const tell = async (event) => {
    for (const listener of listeners) await Promise.resolve(listener(event)).catch(() => {});
  };
  const arm = () => {
    clearTimeout(idle);
    if (password) idle = setTimeout(() => vault.lock(), idleMs);
  };
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", () => {
      clearTimeout(hidden);
      if (document.hidden && password) hidden = setTimeout(() => vault.lock(), hiddenMs);
    });
  }
  const vault = {
    get unlocked() { return password !== null; },
    get password() { return password; },
    /** Keep `pw` (already checked against a locked note, or a new password). */
    async open(pw) {
      password = pw;
      arm();
      await tell("unlocked");
    },
    /** Still in use: push the auto-lock back. */
    touch: arm,
    async lock() {
      if (password === null) return;
      clearTimeout(idle);
      clearTimeout(hidden);
      await tell("locking");
      password = null;
      keys.clear();
      await tell("locked");
    },
    on(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };
  return vault;
}

export const vault = makeVault();
export { makeVault };
