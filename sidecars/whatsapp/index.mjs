// agentum-wa: Agentum's WhatsApp link. One linked device (like WhatsApp Web) through Baileys, the
// same library Bandely uses. It only reads: it never marks a chat read, never shows you online and
// never sends a message. Everything it hears goes to the hub's POST /hooks/whatsapp (Bearer token);
// the hub keeps it, decides what counts (people only, or groups too) and answers with that choice.
//
// Environment (see deploy/agentum-wa.env.example):
//   AGENTUM_WA_HUB    the hub, e.g. http://192.168.88.250:7000
//   AGENTUM_WA_TOKEN  shared with the hub (same variable in the hub's env file)
//   AGENTUM_WA_DIR    where the link's keys live (default ./data; keep it private)
//   AGENTUM_WA_PORT   this service's control port on 127.0.0.1 (default 7011): /status, /pair, /logout
//   AGENTUM_WA_HISTORY_DAYS  how far back the first link imports (default 30)
import { createServer } from 'node:http';
import { mkdir, rm, access } from 'node:fs/promises';
import { join } from 'node:path';
import P from 'pino';
import { makeWASocket, useMultiFileAuthState, fetchLatestBaileysVersion, DisconnectReason, downloadMediaMessage } from 'baileys';
import { parseMessage, chatKind, textOf, preferPn } from './parse.mjs';

const HUB = (process.env.AGENTUM_WA_HUB ?? '').replace(/\/$/, '');
const TOKEN = process.env.AGENTUM_WA_TOKEN ?? '';
const DIR = process.env.AGENTUM_WA_DIR ?? './data';
const PORT = Number(process.env.AGENTUM_WA_PORT ?? 7011);
const HISTORY_DAYS = Number(process.env.AGENTUM_WA_HISTORY_DAYS ?? 30);
if (!HUB || TOKEN.length < 24) {
	console.error('agentum-wa: set AGENTUM_WA_HUB and AGENTUM_WA_TOKEN (24+ characters)');
	process.exit(1);
}
const AUTH = join(DIR, 'auth');
const logger = P({ level: process.env.AGENTUM_WA_LOG ?? 'warn' });

/** What the hub last said counts: {groups: 'dms'|'pick'|'all', picked: [jid], voice: bool}. */
let config = { groups: 'dms', picked: [], voice: true, left_out: [] };
/** idle (not linked, not pairing) | pairing | connecting | open */
let state = 'idle';
let sock = null;
let me = null;
let generation = 0;
let retry = 0;
/** For /status and the logs: what came in, what the hub took, what it refused. */
const stats = { received: 0, forwarded: 0, rejected: 0, last_event: null, skipped: {} };
// The commit deploy/install-wa.sh installed (for /status).
stats.commit = (await import('node:fs/promises').then((f) => f.readFile(new URL('./COMMIT', import.meta.url), 'utf8')).catch(() => '')).trim() || null;
/** Why an event wasn't passed on, counted by kind only (never its content). */
const skip = (why) => {
	stats.skipped[why] = (stats.skipped[why] ?? 0) + 1;
};
const whyNot = (msg) => {
	if (msg?.messageStubType) return `stub ${msg.messageStubType}`;
	if (!msg?.message) return 'no content (not decrypted?)';
	const k = Object.keys(msg.message).filter((x) => x !== 'messageContextInfo')[0] ?? 'empty';
	return `not kept: ${k}`;
};
const seen = () => {
	stats.last_event = new Date().toISOString();
	sawEvent = true;
};
let sawEvent = false;
let silentRestarts = [];
/** @lid → phone-number id, from Baileys 7's mappings and contacts (so chats stay one per person). */
const lidToPn = new Map();
const chatOf = (key) => preferPn(key?.remoteJid, key?.remoteJidAlt, lidToPn);

const counts = (jid) => {
	if (config.left_out?.includes(jid)) return false;
	const k = chatKind(jid);
	return k === 'dm' || (k === 'group' && (config.groups === 'all' || (config.groups === 'pick' && config.picked.includes(jid))));
};

// ---- to the hub, in order, retried while it's away (bounded)
const queue = [];
let sending = false;
async function post(event) {
	queue.push(event);
	if (queue.length > 2000) queue.splice(0, queue.length - 2000);
	if (sending) return;
	sending = true;
	try {
		while (queue.length) {
			try {
				const r = await fetch(`${HUB}/hooks/whatsapp`, {
					method: 'POST',
					headers: { 'content-type': 'application/json', authorization: `Bearer ${TOKEN}` },
					body: JSON.stringify(queue[0]),
					signal: AbortSignal.timeout(30_000)
				});
				if (r.status === 401) {
					console.error('agentum-wa: the hub refused the token; check AGENTUM_WA_TOKEN on both sides');
				}
				const ev = queue[0];
				const n = ev.messages?.length ?? 0;
				// Delivered only when the hub says so in JSON. A hub without /hooks/whatsapp (an old
				// build) answers 200 with the web app's HTML: keep the queue and try again later.
				const body = r.ok ? await r.json().catch(() => null) : null;
				if (r.ok && body?.ok === true && body?.ignored) {
					if (!stats.off) console.error(`agentum-wa: the hub took nothing (${body.ignored}); dropping until it's on`);
					stats.off = true;
					stats.rejected += Math.max(n, 1);
					queue.shift();
				} else if (r.ok && body?.ok === true) {
					stats.off = false;
					if (body.config) config = { ...config, ...body.config };
					stats.forwarded += n;
					queue.shift();
				} else if (r.ok) {
					console.error(`agentum-wa: the hub answered 200 without taking ${ev.type} (an old build without /hooks/whatsapp?); keeping ${queue.length} in the queue`);
					await new Promise((res) => setTimeout(res, 30_000));
				} else if (r.status === 413 && n > 1) {
					// Too big for the hub: send it in two halves.
					queue.splice(0, 1, { ...ev, messages: ev.messages.slice(0, n >> 1) }, { ...ev, messages: ev.messages.slice(n >> 1) });
				} else if (r.status === 413 && n === 1 && ev.messages[0].audio) {
					// One voice note too big: keep the message, without its audio.
					const { audio, ...rest } = ev.messages[0];
					queue.splice(0, 1, { ...ev, messages: [rest] });
				} else if (r.status >= 400 && r.status < 500) {
					console.error(`agentum-wa: the hub answered ${r.status} to ${ev.type}${n ? ` (${n} messages)` : ''}; dropped`);
					stats.rejected += Math.max(n, 1);
					queue.shift();
				} else await new Promise((res) => setTimeout(res, 10_000));
			} catch {
				await new Promise((res) => setTimeout(res, 10_000));
			}
		}
	} finally {
		sending = false;
	}
}

/** Voice notes (and short audios) as base64 for the hub to transcribe; at most 10 minutes. */
async function withAudio(msg, rec) {
	if (rec.kind !== 'audio' || !config.voice || (rec.seconds ?? 0) > 600) return rec;
	try {
		const buf = await downloadMediaMessage(msg, 'buffer', {}, { logger, reuploadRequest: sock.updateMediaMessage });
		if (buf.length <= 8 * 1024 * 1024) return { ...rec, audio: { mime: 'audio/ogg', b64: buf.toString('base64') } };
	} catch (e) {
		logger.warn({ err: String(e) }, 'voice note download failed');
	}
	return rec;
}

// The hub takes up to 2 MB per request: text in batches under ~1.5 MB, each voice note on its own,
// and a voice note bigger than ~1.4 MB of base64 (well over 10 minutes) goes without its audio.
const BATCH_BYTES = 1_500_000;
const AUDIO_BYTES = 1_400_000;
async function forward(messages, { history = false } = {}) {
	const since = Date.now() / 1000 - HISTORY_DAYS * 86400;
	let out = [];
	let bytes = 0;
	let sent = 0;
	const flush = async () => {
		if (out.length) await post({ type: 'messages', history, messages: out });
		sent += out.length;
		out = [];
		bytes = 0;
	};
	for (const msg of messages) {
		stats.received++;
		const rec = parseMessage(msg, lidToPn);
		if (!rec) {
			skip(chatKind(msg?.key?.remoteJid) === null ? 'status, channel or broadcast' : whyNot(msg));
			continue;
		}
		if (!counts(rec.chat)) {
			skip(rec.chat_kind === 'group' ? 'group not picked' : 'left out');
			continue;
		}
		if (history && rec.ts < since) {
			skip('history older than the import window');
			continue;
		}
		// Voice notes from history only for the last 3 days: older media links have often expired.
		let r = history && rec.ts < Date.now() / 1000 - 3 * 86400 ? rec : await withAudio(msg, rec);
		if (r.audio && r.audio.b64.length > AUDIO_BYTES) {
			const { audio, ...rest } = r;
			r = rest;
		}
		if (r.audio) {
			await post({ type: 'messages', history, messages: [r] });
			sent++;
			continue;
		}
		const size = JSON.stringify(r).length;
		if (out.length >= 100 || bytes + size > BATCH_BYTES) await flush();
		out.push(r);
		bytes += size;
	}
	await flush();
	if (history && sent) console.log(`agentum-wa: history: ${sent} messages passed to the hub`);
}

async function linked() {
	try {
		await access(join(AUTH, 'creds.json'));
		return true;
	} catch {
		return false;
	}
}

async function connect() {
	const gen = ++generation;
	await mkdir(AUTH, { recursive: true, mode: 0o700 });
	const { state: auth, saveCreds } = await useMultiFileAuthState(AUTH);
	// Never linked yet (a QR to scan). `registered` stays false after a QR link (it's for pairing codes),
	// so it can't tell: the link's own identity can.
	const first = !auth.creds.me;
	// WhatsApp refuses an outdated web version (405): ask for the current one, as Bandely does.
	const { version } = await fetchLatestBaileysVersion().catch(() => ({ version: undefined }));
	if (gen !== generation) return;
	state = first ? 'pairing' : 'connecting';
	const s = makeWASocket({
		version,
		auth,
		logger,
		printQRInTerminal: false,
		markOnlineOnConnect: false, // you don't show as online because Agentum is linked
		syncFullHistory: first,
		connectTimeoutMs: 60_000,
		defaultQueryTimeoutMs: 60_000,
		shouldIgnoreJid: (jid) => chatKind(jid) === null
	});
	sock = s;
	const live = () => gen === generation && sock === s;
	let shownQr = false;

	s.ev.on('creds.update', saveCreds);
	s.ev.on('connection.update', async (u) => {
		if (!live()) return;
		if (u.qr) {
			shownQr = true;
			state = 'pairing';
			await post({ type: 'qr', qr: u.qr });
		}
		if (u.connection === 'open') {
			state = 'open';
			retry = 0;
			// Half-alive (WhatsApp's init queries timed out, Bandely saw it): open but nothing arrives.
			// Two minutes without a single event: rebuild the link, at most 3 times an hour.
			sawEvent = false;
			setTimeout(() => {
				if (!live() || sawEvent) return;
				silentRestarts = silentRestarts.filter((t) => Date.now() - t < 3_600_000);
				if (silentRestarts.length >= 3) return console.error('agentum-wa: still silent after 3 rebuilds this hour; leaving it');
				silentRestarts.push(Date.now());
				console.error('agentum-wa: open but silent for 2 minutes; rebuilding the link');
				s.end(new Error('silent after open'));
			}, 120_000).unref();
			me = { id: s.user?.id ?? null, name: s.user?.name ?? null };
			await post({ type: 'status', state: 'open', me });
			// Group names, so the hub can offer them to pick.
			s.groupFetchAllParticipating()
				.then((g) => post({ type: 'groups', groups: Object.values(g).map((x) => ({ id: x.id, name: x.subject ?? '' })) }))
				.catch(() => {});
		}
		if (u.connection === 'close') {
			const code = u.lastDisconnect?.error?.output?.statusCode;
			console.error(`agentum-wa: connection closed (${code ?? '-'}: ${u.lastDisconnect?.error?.message ?? 'no reason'}) while ${state}`);
			sock = null;
			if (code === DisconnectReason.loggedOut) {
				// Unlinked from the phone: forget the keys, wait for "Link WhatsApp" again.
				await rm(AUTH, { recursive: true, force: true }).catch(() => {});
				state = 'idle';
				me = null;
				await post({ type: 'status', state: 'logged_out', by: 'phone' });
				return;
			}
			if (state === 'pairing' && !(await linked()) && (shownQr || retry >= 3)) {
				// The QR codes ran out without a scan (or WhatsApp keeps hanging up): stop until asked again.
				retry = 0;
				state = 'idle';
				await post({ type: 'status', state: 'idle' });
				return;
			}
			state = 'connecting';
			await post({ type: 'status', state: 'connecting' });
			const wait = Math.min(60_000, 2000 * 2 ** retry++);
			// Unless a newer connect or a logout happened meanwhile.
			setTimeout(() => {
				if (gen === generation) connect().catch(fail);
			}, wait);
		}
	});
	s.ev.on('messages.upsert', async ({ messages }) => {
		if (!live()) return;
		seen();
		await forward(messages);
	});
	// Edits and deletions (Baileys reports both as updates of the original message).
	s.ev.on('messages.update', async (updates) => {
		if (!live()) return;
		for (const u of updates) {
			const chat = chatOf(u.key);
			if (!chat || !u.key?.id || !counts(chat)) continue;
			if (u.update?.message === null && u.update?.messageStubType) await post({ type: 'delete', chat, id: u.key.id });
			else if (u.update?.message?.editedMessage?.message) await post({ type: 'edit', chat, id: u.key.id, text: textOf(u.update.message.editedMessage.message).slice(0, 8000) });
		}
	});
	// Your reaction to their message answers it (a 👍 is a reply).
	s.ev.on('messages.reaction', async (rs) => {
		if (!live()) return;
		for (const { key, reaction } of rs) {
			const chat = chatOf(key);
			if (!reaction?.key?.fromMe || !chat || !counts(chat) || !reaction.text) continue;
			const ts = Math.floor(Number(reaction.senderTimestampMs ?? 0) / 1000) || Math.floor(Date.now() / 1000);
			await post({ type: 'reaction', chat, target: key.id, ts, emoji: reaction.text });
		}
	});
	// Archived and muted, as on your phone.
	const chatState = (chats) => {
		const v = (chats ?? [])
			.filter((c) => c?.id && (c.archived !== undefined || c.muteEndTime !== undefined))
			.map((c) => ({ id: preferPn(c.id, undefined, lidToPn), ...(c.archived !== undefined && c.archived !== null ? { archived: Boolean(c.archived) } : {}), ...(c.muteEndTime !== undefined && c.muteEndTime !== null ? { mute_end: Number(c.muteEndTime) } : {}) }));
		if (v.length) post({ type: 'chat_state', chats: v });
	};
	s.ev.on('chats.upsert', (c) => { seen(); chatState(c); });
	s.ev.on('chats.update', (c) => { seen(); chatState(c); });
	// Calls you missed or declined (one to one).
	s.ev.on('call', async (calls) => {
		if (!live()) return;
		const v = calls
			.filter((c) => !c.isGroup && (c.status === 'timeout' || c.status === 'reject') && counts(preferPn(c.from ?? c.chatId, undefined, lidToPn)))
			.map((c) => ({ id: c.id, chat: preferPn(c.from ?? c.chatId, undefined, lidToPn), ts: Math.floor(new Date(c.date ?? Date.now()).getTime() / 1000), video: Boolean(c.isVideo), status: c.status }));
		if (v.length) await post({ type: 'call', calls: v });
	});
	s.ev.on('messaging-history.set', async ({ messages, contacts, chats }) => {
		if (!live()) return;
		seen();
		chatState(chats);
		if (contacts?.length) names(contacts);
		if (messages?.length) await forward(messages, { history: true });
	});
	const names = (contacts) => {
		const v = [];
		for (const c of contacts ?? []) {
			if (c?.lid && c?.phoneNumber) lidToPn.set(c.lid, c.phoneNumber);
			const name = c?.name ?? c?.notify ?? c?.verifiedName;
			if (!c?.id || !name) continue;
			v.push({ id: preferPn(c.id, c.phoneNumber, lidToPn), name });
		}
		if (v.length) post({ type: 'contacts', contacts: v });
	};
	s.ev.on('lid-mapping.update', (m) => {
		for (const x of [m].flat()) if (x?.lid && x?.pn) lidToPn.set(x.lid, x.pn);
	});
	s.ev.on('contacts.upsert', names);
	s.ev.on('contacts.update', names);
}

// The watchdog: a link can look open while WhatsApp stopped sending to it (Bandely saw this). Every
// 15 minutes ask WhatsApp something small; no answer in 30 s and the link is rebuilt.
setInterval(async () => {
	if (state !== 'open' || !sock || !me?.id) return;
	const s = sock;
	const phone = me.id.split(':')[0].split('@')[0];
	try {
		await Promise.race([s.onWhatsApp(phone), new Promise((_, no) => setTimeout(() => no(new Error('no answer')), 30_000))]);
	} catch (e) {
		console.error(`agentum-wa: watchdog: ${e?.message ?? e}; reconnecting`);
		if (sock === s) s.end(new Error('watchdog'));
	}
}, 15 * 60_000).unref();

function fail(e) {
	console.error('agentum-wa:', e?.message ?? e);
	state = 'idle';
}

// ---- control, on 127.0.0.1 only, with the same token
createServer(async (req, res) => {
	const reply = (code, body) => {
		res.writeHead(code, { 'content-type': 'application/json' });
		res.end(JSON.stringify(body));
	};
	if (req.headers.authorization !== `Bearer ${TOKEN}`) return reply(401, { error: 'unauthorized' });
	if (req.method === 'GET' && req.url === '/status') return reply(200, { state, me, linked: await linked(), ...stats, queued: queue.length });
	if (req.method === 'POST' && req.url === '/pair') {
		if (state === 'idle') connect().catch(fail);
		return reply(200, { ok: true, state });
	}
	if (req.method === 'POST' && req.url === '/logout') {
		generation++;
		const s = sock;
		sock = null;
		await s?.logout().catch(() => {});
		await rm(AUTH, { recursive: true, force: true }).catch(() => {});
		state = 'idle';
		me = null;
		await post({ type: 'status', state: 'logged_out', by: 'agentum' });
		return reply(200, { ok: true });
	}
	reply(404, { error: 'not found' });
}).listen(PORT, '127.0.0.1', () => console.log(`agentum-wa: control on 127.0.0.1:${PORT}`));

// Linked before? Connect now. Otherwise wait for "Link WhatsApp" in Settings → Integrations.
await mkdir(DIR, { recursive: true, mode: 0o700 });
if (await linked()) connect().catch(fail);
else post({ type: 'status', state: 'idle' });
