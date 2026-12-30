// agentum-wa: Agentum's WhatsApp link. One linked device (like WhatsApp Web) through Baileys, the
// same library Bandely uses. Everything it hears goes to the hub's POST /hooks/whatsapp (Bearer
// token); the hub keeps it, decides what counts (people only, or groups too) and answers with that
// choice. It sends only what you write on Agentum's WhatsApp page (the hub asks on the control
// port: /send, /forward, /react, /edit, /delete, /read). It never shows you online; the page being open
// (/presence) only lets it catch up a link that went quiet.
//
// Environment (see deploy/agentum-wa.env.example):
//   AGENTUM_WA_HUB    the hub, e.g. http://192.168.88.250:7000
//   AGENTUM_WA_TOKEN  shared with the hub (same variable in the hub's env file)
//   AGENTUM_WA_DIR    where the link's keys live (default ./data; keep it private)
//   AGENTUM_WA_PORT   this service's control port on 127.0.0.1 (default 7011): /status, /pair, /logout,
//                     /send, /send_media, /forward, /react, /edit, /delete, /read, /avatar, /media, /check, /resolve
//   AGENTUM_WA_HISTORY_DAYS  how far back the first link imports (default 30)
import { createServer } from 'node:http';
import { mkdir, rm, access } from 'node:fs/promises';
import { appendFileSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import P from 'pino';
import { makeWASocket, useMultiFileAuthState, fetchLatestBaileysVersion, DisconnectReason, downloadMediaMessage } from 'baileys';
import { parseMessage, chatKind, textOf, preferPn, KEPT_KINDS } from './parse.mjs';
import { openMedia } from './media.mjs';
import { fileOf, passOn, viewOnce, wordsOn } from './forward.mjs';
import { toGif, toVoice } from './convert.mjs';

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
/** Media messages kept so their file can be fetched later (media.mjs); opened on first use. */
let mediaStore = null;
const media = () => (mediaStore ??= openMedia(DIR));
const pruneMedia = () => {
	try {
		media().prune();
	} catch (e) {
		console.error('agentum-wa: media prune:', e?.message ?? e);
	}
};
// At start too: a service restarted more often than daily would otherwise never prune.
pruneMedia();
setInterval(pruneMedia, 24 * 3_600_000).unref();
/** Unlinked: the media messages (and the keys to their files) go with the link. */
const forgetMedia = () => {
	try {
		media().clear();
	} catch (e) {
		console.error('agentum-wa: media clear:', e?.message ?? e);
	}
};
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
/** When WhatsApp last delivered a message, and when the link opened (for the quiet-link checks). */
let lastMessageAt = 0;
let openedAt = 0;
/** Rebuilds to catch up a quiet link (opening the page, or an hour quiet), at most 3 an hour. */
let catchUps = [];
function catchUp(why) {
	catchUps = catchUps.filter((t) => Date.now() - t < 3_600_000);
	if (!sock || state !== 'open' || catchUps.length >= 3) return false;
	catchUps.push(Date.now());
	stats.catch_up = { last: new Date().toISOString(), why, this_hour: catchUps.length };
	console.error(`agentum-wa: ${why}: reconnecting to collect what WhatsApp held back`);
	sock.end(new Error(why));
	return true;
}

/** @lid → phone-number id, from Baileys 7's mappings and contacts (so chats stay one per person). */
const lidToPn = new Map();
const chatOf = (key) => preferPn(key?.remoteJid, key?.remoteJidAlt, lidToPn);

/**
 * WhatsApp now often names a person by their LID (an id without the number) and doesn't always say
 * the number alongside, so one person became two chats (the number's and the LID's). Baileys keeps
 * the LID → number pairs it has seen (lid-mapping in the keys): look up the LIDs of an event there
 * before handling it, so everything lands in the number's chat.
 */
async function learn(jids) {
	const lids = [...new Set(jids.filter((j) => typeof j === 'string' && j.endsWith('@lid') && !lidToPn.has(j)))];
	if (!lids.length || !sock?.signalRepository?.lidMapping) return;
	try {
		const pairs = (await sock.signalRepository.lidMapping.getPNsForLIDs(lids)) ?? [];
		for (const { lid, pn } of pairs) {
			const n = pnJid(pn);
			if (n) lidToPn.set(lid, n);
		}
	} catch (e) {
		logger.warn({ err: String(e) }, 'lid lookup failed');
	}
}
const keyJids = (k) => [k?.remoteJid, k?.participant];
/** "5491122334455:3@s.whatsapp.net" (or a bare number) as the chat id "5491122334455@s.whatsapp.net". */
function pnJid(pn) {
	const user = String(pn ?? '').split('@')[0].split(':')[0];
	return /^\d{6,16}$/.test(user) ? `${user}@s.whatsapp.net` : null;
}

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
	const audioLater = [];
	const late = [];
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
		if (KEPT_KINDS.includes(rec.kind)) {
			try {
				media().save(rec.chat, rec.id, rec.ts, msg);
			} catch (e) {
				logger.warn({ err: String(e) }, 'media message not kept');
			}
		}
		// How late WhatsApp delivered it (live messages only), for /status.
		if (!history) {
			lagged(Date.now() / 1000 - rec.ts);
			if (Date.now() / 1000 - rec.ts > LATE_SECS) late.push(rec.ts);
		}
		// A voice note's audio follows on its own (below): the message itself goes now. From history
		// only for the last 3 days: older media links have often expired.
		if (rec.kind === 'audio' && !rec.from_me && !(history && rec.ts < Date.now() / 1000 - 3 * 86400)) audioLater.push([msg, rec]);
		const r = rec;
		const size = JSON.stringify(r).length;
		if (out.length >= 100 || bytes + size > BATCH_BYTES) await flush();
		out.push(r);
		bytes += size;
	}
	await flush();
	if (late.length) noteLate(late);
	if (history && sent) console.log(`agentum-wa: history: ${sent} messages passed to the hub`);
	for (const [msg, rec] of audioLater) {
		const r = await withAudio(msg, rec);
		if (r.audio && r.audio.b64.length <= AUDIO_BYTES) await post({ type: 'audio', chat: rec.chat, id: rec.id, ts: rec.ts, audio: r.audio });
	}
}

/**
 * Messages WhatsApp delivered more than 2 minutes late, kept across restarts (DIR/late.jsonl, the
 * last 500 batches) so a delay someone noticed can be looked up afterwards: when, how many, how
 * late, and how long the link had been open. Times only, never content.
 */
const LATE_SECS = 120;
const LATE_FILE = join(DIR, 'late.jsonl');
function noteLate(tss) {
	const now = Date.now();
	const max = Math.round(now / 1000 - Math.min(...tss));
	const e = { at: new Date(now).toISOString(), n: tss.length, max, open_for: openedAt ? Math.round((now - openedAt) / 1000) : null, state };
	console.error(`agentum-wa: ${e.n} message${e.n > 1 ? 's' : ''} arrived late (up to ${Math.round(max / 60)} min; link open for ${Math.round((e.open_for ?? 0) / 60)} min)`);
	try {
		appendFileSync(LATE_FILE, JSON.stringify(e) + '\n');
		const lines = readFileSync(LATE_FILE, 'utf8').trim().split('\n');
		if (lines.length > 1000) writeFileSync(LATE_FILE, lines.slice(-500).join('\n') + '\n');
	} catch (err) {
		logger.warn({ err: String(err) }, 'late note not kept');
	}
}
/** The last day of late deliveries, for /status. */
function lateDay() {
	try {
		const since = Date.now() - 86400_000;
		const v = readFileSync(LATE_FILE, 'utf8').trim().split('\n').filter(Boolean).map((l) => JSON.parse(l)).filter((e) => Date.parse(e.at) > since);
		return { batches: v.length, messages: v.reduce((a, e) => a + e.n, 0), worst_min: Math.round(Math.max(0, ...v.map((e) => e.max)) / 60), last: v.at(-1)?.at ?? null };
	} catch {
		return { batches: 0, messages: 0, worst_min: 0, last: null };
	}
}

/** The last delivery delays (seconds from WhatsApp's own time to here), for /status. */
const lags = [];
function lagged(s) {
	lags.push(Math.max(0, Math.round(s)));
	if (lags.length > 100) lags.shift();
	const sorted = [...lags].sort((a, b) => a - b);
	stats.lag = { last: lags[lags.length - 1], median: sorted[sorted.length >> 1], max: sorted[sorted.length - 1], of: lags.length };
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
	workarounds(s, live);
	s.ev.on('connection.update', async (u) => {
		if (!live()) return;
		if (u.qr) {
			shownQr = true;
			state = 'pairing';
			await post({ type: 'qr', qr: u.qr });
		}
		if (u.connection === 'open') {
			openedAt = Date.now();
			state = 'open';
			retry = 0;
			// Half-alive (WhatsApp's init queries timed out, Bandely saw it): open but nothing arrives.
			// Two minutes without a single event: ask WhatsApp something small. A link that answers is
			// only quiet (a night with no messages); one that doesn't is rebuilt, at most 3 times an hour.
			sawEvent = false;
			setTimeout(async () => {
				if (!live() || sawEvent) return;
				if (await answers(s)) return;
				if (!live()) return;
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
				forgetMedia();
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
		lastMessageAt = Date.now();
		await learn(messages.flatMap((m) => [...keyJids(m.key), m.participant]));
		await forward(messages);
	});
	// Edits and deletions (Baileys reports both as updates of the original message).
	s.ev.on('messages.update', async (updates) => {
		if (!live()) return;
		await learn(updates.flatMap((u) => keyJids(u.key)));
		for (const u of updates) {
			const chat = chatOf(u.key);
			if (!chat || !u.key?.id || !counts(chat)) continue;
			if (u.update?.message === null && u.update?.messageStubType) await post({ type: 'delete', chat, id: u.key.id });
			else if (u.update?.message?.editedMessage?.message) await post({ type: 'edit', chat, id: u.key.id, text: textOf(u.update.message.editedMessage.message).slice(0, 8000) });
			// Ticks on your own messages: 2 sent, 3 delivered, 4 read, 5 played (0 failed).
			else if (u.key.fromMe && typeof u.update?.status === 'number') await post({ type: 'receipt', chat, id: u.key.id, status: u.update.status });
		}
	});
	// Reactions, yours and theirs (shown under the message); yours also answers it (a 👍 is a reply).
	// An empty emoji takes a reaction back.
	s.ev.on('messages.reaction', async (rs) => {
		if (!live()) return;
		await learn(rs.flatMap(({ key, reaction }) => [...keyJids(key), ...keyJids(reaction?.key)]));
		for (const { key, reaction } of rs) {
			const chat = chatOf(key);
			if (!chat || !counts(chat) || !key?.id) continue;
			const from_me = Boolean(reaction?.key?.fromMe);
			const sender = from_me ? null : preferPn(reaction?.key?.participant ?? reaction?.key?.remoteJid ?? null, reaction?.key?.participantAlt ?? reaction?.key?.remoteJidAlt, lidToPn);
			const ts = Math.floor(Number(reaction?.senderTimestampMs ?? 0) / 1000) || Math.floor(Date.now() / 1000);
			await post({ type: 'reaction', chat, target: key.id, ts, emoji: reaction?.text ?? '', from_me, sender });
		}
	});
	// Archived, muted and read, as on your phone (unread 0: you read it, here or anywhere).
	const chatState = async (chats) => {
		await learn((chats ?? []).map((c) => c?.id));
		const v = (chats ?? [])
			.filter((c) => c?.id && (c.archived !== undefined || c.muteEndTime !== undefined || typeof c.unreadCount === 'number'))
			.map((c) => ({ id: preferPn(c.id, undefined, lidToPn), ...(c.archived !== undefined && c.archived !== null ? { archived: Boolean(c.archived) } : {}), ...(c.muteEndTime !== undefined && c.muteEndTime !== null ? { mute_end: Number(c.muteEndTime) } : {}),
				...(typeof c.unreadCount === 'number' ? { unread: c.unreadCount } : {}) }));
		if (v.length) post({ type: 'chat_state', chats: v });
	};
	s.ev.on('chats.upsert', (c) => { seen(); chatState(c); });
	s.ev.on('chats.update', (c) => { seen(); chatState(c); });
	// Calls you missed or declined (one to one).
	s.ev.on('call', async (calls) => {
		if (!live()) return;
		await learn(calls.flatMap((c) => [c.from, c.chatId]));
		const v = calls
			.filter((c) => !c.isGroup && (c.status === 'timeout' || c.status === 'reject') && counts(preferPn(c.from ?? c.chatId, undefined, lidToPn)))
			.map((c) => ({ id: c.id, chat: preferPn(c.from ?? c.chatId, undefined, lidToPn), ts: Math.floor(new Date(c.date ?? Date.now()).getTime() / 1000), video: Boolean(c.isVideo), status: c.status }));
		if (v.length) await post({ type: 'call', calls: v });
	});
	s.ev.on('messaging-history.set', async ({ messages, contacts, chats }) => {
		if (!live()) return;
		seen();
		if (contacts?.length) names(contacts);
		await chatState(chats);
		if (messages?.length) await learn(messages.flatMap((m) => [...keyJids(m.key), m.participant]));
		if (messages?.length) await forward(messages, { history: true });
	});
	const names = (contacts) => {
		const v = [];
		for (const c of contacts ?? []) {
			if (c?.lid && pnJid(c?.phoneNumber)) lidToPn.set(c.lid, pnJid(c.phoneNumber));
			const name = c?.name ?? c?.notify ?? c?.verifiedName;
			if (!c?.id || !name) continue;
			v.push({ id: preferPn(c.id, c.phoneNumber, lidToPn), name });
		}
		if (v.length) post({ type: 'contacts', contacts: v });
	};
	s.ev.on('lid-mapping.update', (m) => {
		for (const x of [m].flat()) if (x?.lid && pnJid(x?.pn)) lidToPn.set(x.lid, pnJid(x.pn));
	});
	s.ev.on('contacts.upsert', names);
	s.ev.on('contacts.update', names);
}

// ---- two Baileys 7.0.0 bugs that made WhatsApp hold messages back (2026-12-02: 45–80 min late)
//
// 1. WhatsApp now sends a contact's status as a top-level <status> stanza, and Baileys never acks it
//    (WhiskeySockets/Baileys#2858, fix in PR #2883, not released): WhatsApp then holds back every
//    message on the link and, ~50 minutes later, ends the stream ("Stream Errored (ack)"); after the
//    reconnect the same status comes again. Ack it, as WhatsApp Web does (no error code: a nack keeps
//    it pending).
// 2. Baileys asks for the first 100 of the offline queue and never for the rest (devlikeapro/waha#2349,
//    Baileys#2954): with more queued, the end marker never comes and live messages stay held (the
//    "Buffer timeout reached, auto-flushing" 30 s after connecting). Ask again every 5 s until it
//    comes; past the cap, rebuild the link (the next connect resumes the queue).
function workarounds(s, live) {
	s.ws.on('CB:status', (node) => {
		if (!live()) return;
		stats.status_acks = (stats.status_acks ?? 0) + 1;
		s.sendMessageAck(node).catch((e) => logger.warn({ err: String(e) }, 'status ack failed'));
	});
	let pump = null;
	const stop = () => {
		if (pump) clearInterval(pump);
		pump = null;
	};
	s.ws.on('CB:ib,,offline_preview', (node) => {
		if (!live()) return;
		const preview = (Array.isArray(node.content) ? node.content : []).find((c) => c?.tag === 'offline_preview');
		const queued = Number(preview?.attrs?.count ?? 0) || 0;
		const cap = Math.max(200, Math.ceil(queued / 50) + 20);
		let asked = 1; // Baileys asked once already
		stats.offline = { queued, asked, done: false, at: new Date().toISOString() };
		stop();
		pump = setInterval(() => {
			if (!live()) return stop();
			if (asked >= cap) {
				stop();
				console.error(`agentum-wa: offline queue not drained after ${asked} batches; reconnecting`);
				s.end(new Error('offline queue not drained'));
				return;
			}
			asked++;
			stats.offline.asked = asked;
			s.sendNode({ tag: 'ib', attrs: {}, content: [{ tag: 'offline_batch', attrs: { count: '100' } }] }).catch(() => {});
		}, 5000);
	});
	s.ws.on('CB:ib,,offline', () => {
		stop();
		if (stats.offline) stats.offline.done = true;
	});
	s.ev.on('connection.update', (u) => {
		if (u.connection === 'close') stop();
	});
}

/** Whether WhatsApp answers a small query on this link within 20 s (your own number's lookup). */
async function answers(s) {
	const phone = (s.user?.id ?? me?.id ?? '').split(':')[0].split('@')[0];
	if (!phone) return false;
	try {
		await Promise.race([s.onWhatsApp(phone), new Promise((_, no) => setTimeout(() => no(new Error('no answer in 20 s')), 20_000))]);
		return true;
	} catch {
		return false;
	}
}

// The watchdog: a link can look open while WhatsApp stopped sending to it (Bandely saw this, and so
// did we on 2026-12-02: messages held back 63–81 minutes, mostly the Baileys bugs below). Every 2
// minutes: ask WhatsApp something small (no answer in 20 s: rebuilt); and, as a safety net, a link
// that heard no message for an hour is rebuilt (WhatsApp then delivers anything held; at most 3 an
// hour).
setInterval(async () => {
	if (state !== 'open' || !sock || !me?.id) return;
	if (Date.now() - Math.max(lastMessageAt, openedAt) > 60 * 60_000 && catchUp('no message for an hour')) return;
	const s = sock;
	const phone = me.id.split(':')[0].split('@')[0];
	try {
		await Promise.race([s.onWhatsApp(phone), new Promise((_, no) => setTimeout(() => no(new Error('no answer in 20 s')), 20_000))]);
		stats.watchdog = { ok: new Date().toISOString(), rebuilds: stats.watchdog?.rebuilds ?? 0 };
	} catch (e) {
		console.error(`agentum-wa: watchdog: ${e?.message ?? e}; reconnecting`);
		stats.watchdog = { ...(stats.watchdog ?? {}), rebuilds: (stats.watchdog?.rebuilds ?? 0) + 1, last_rebuild: new Date().toISOString() };
		if (sock === s) s.end(new Error('watchdog'));
	}
}, 2 * 60_000).unref();

function fail(e) {
	console.error('agentum-wa:', e?.message ?? e);
	state = 'idle';
}

// ---- what you do on Agentum's WhatsApp page, on your behalf

/** A message's key as WhatsApp wants it: the chat, the id, yours or not, and in a group who wrote it. */
const keyOf = (chat, id, fromMe, participant) => ({ remoteJid: chat, id, fromMe: Boolean(fromMe), ...(chat.endsWith('@g.us') && participant ? { participant } : {}) });
// A person or a group (not status updates, channels or broadcasts), and not one you left out.
const sendable = (chat) => typeof chat === 'string' && chatKind(chat) !== null && !config.left_out?.includes(chat);
/** The options of a message that answers another ({id, from_me, sender, text}), or none. */
const quoting = (chat, q) => (q?.id ? { quoted: { key: keyOf(chat, q.id, q.from_me, q.sender), message: { conversation: String(q.text ?? '') } } } : {});
/** A file from more than a week ago may be gone from WhatsApp's servers: your phone is asked to put it back. */
const OLD_FILE_SECS = 7 * 86400;
/** A kept message's file, from WhatsApp (your phone is asked to put it back when it's gone from there). */
const fetchFile = (msg) => downloadMediaMessage(msg, 'buffer', {}, { logger, reuploadRequest: sock.updateMediaMessage });
/** Profile photos (small), kept an hour: the hub caches them longer, this only spares WhatsApp. */
const avatars = new Map();

const actions = {
	/** What counts, from the hub right when you change it (otherwise it comes with the hub's next answer). */
	async config(b) {
		if (b && typeof b === 'object') config = { ...config, ...b };
		return { ok: true };
	},
	/** {chat, text, quoted?: {id, from_me, sender, text}, read?: [{id, sender}]} → {id, ts} */
	async send(b) {
		if (config.left_out?.includes(b.chat)) throw new Error('You left this chat out of Agentum, so nothing is sent there. Let it back in first (WhatsApp settings).');
		if (!sendable(b.chat) || typeof b.text !== 'string' || !b.text.trim()) throw new Error('chat and text, please');
		const r = await sock.sendMessage(b.chat, { text: b.text.slice(0, 65000) }, quoting(b.chat, b.quoted));
		// You answered: what they wrote before is read (blue ticks), as when you reply on the phone.
		if (Array.isArray(b.read) && b.read.length) await sock.readMessages(b.read.slice(-50).map((k) => keyOf(b.chat, k.id, false, k.sender))).catch(() => {});
		return { id: r?.key?.id ?? null, ts: Math.floor(Date.now() / 1000) };
	},
	/** {chat, kind: image|video|gif|voice|audio|document, mime, name, b64, caption?, w?, h?, quoted?} → {id, ts} */
	async send_media(b) {
		if (!sendable(b.chat) || typeof b.b64 !== 'string' || !b.b64) throw new Error('chat and file, please');
		const buf = Buffer.from(b.b64, 'base64');
		if (buf.length > 30 * 1024 * 1024) throw new Error('That file is over 30 MB.');
		const caption = String(b.caption ?? '').slice(0, 4000) || undefined;
		const mimetype = String(b.mime || 'application/octet-stream');
		// A voice note (recorded on the page) goes as WhatsApp's own: Ogg/Opus, "ptt".
		const voice = b.kind === 'voice' ? await toVoice(buf, mimetype) : null;
		const content =
			voice ? { audio: voice, mimetype: 'audio/ogg; codecs=opus', ptt: true, ...(b.seconds ? { seconds: Math.round(b.seconds) } : {}) }
			: b.kind === 'image' ? { image: buf, caption, mimetype }
			: b.kind === 'video' ? { video: buf, caption, mimetype }
			: b.kind === 'gif' ? { video: await toGif(buf, mimetype), caption, mimetype: 'video/mp4', gifPlayback: true, ...(b.w && b.h ? { width: b.w, height: b.h } : {}) }
			: b.kind === 'audio' ? { audio: buf, mimetype }
			: { document: buf, mimetype, fileName: String(b.name || 'file'), caption };
		const r = await sock.sendMessage(b.chat, content, quoting(b.chat, b.quoted));
		// Ours too can be opened again later.
		if (r?.key?.id) media().save(b.chat, r.key.id, Math.floor(Date.now() / 1000), r);
		return { id: r?.key?.id ?? null, ts: Math.floor(Date.now() / 1000) };
	},
	/** Passes a message on, marked "Forwarded" as WhatsApp marks it: {to, text, times, from_me} words, or
	 * {to, chat, id, fresh?, quoted?} anything kept (media.mjs) as it is, nothing uploaded again; `fresh`
	 * sends it as yours, unmarked (a sticker or a GIF from your tray). → {id, ts} */
	async forward(b) {
		if (!sendable(b.to)) throw new Error('to whom, please');
		const words = typeof b.text === 'string' && b.text.trim();
		const msg = words ? null : media().find(b.chat, String(b.id ?? ''));
		if (!words && !msg) throw new Error("That message isn't kept here any more: forward it from your phone.");
		if (msg && viewOnce(msg.message)) throw new Error("A view-once message can't be forwarded.");
		// Fetching an old file makes sure it's still there, and asks your phone for it when it isn't.
		if (msg && fileOf(msg.message) && Date.now() / 1000 - Number(msg.messageTimestamp ?? 0) > OLD_FILE_SECS) await fetchFile(msg);
		const r = await sock.sendMessage(b.to, words ? wordsOn(b.text, b.times, b.from_me) : passOn(msg, b.fresh), quoting(b.to, b.quoted));
		const ts = Math.floor(Date.now() / 1000);
		if (r?.key?.id && msg) media().save(b.to, r.key.id, ts, r);
		return { id: r?.key?.id ?? null, ts };
	},
	/** {phone} → {jid} for a number on WhatsApp, or {none: true} */
	async check(b) {
		const digits = String(b.phone ?? '').replace(/\D/g, '');
		if (digits.length < 6 || digits.length > 16) throw new Error('a phone number with its country code, please');
		const [r] = (await sock.onWhatsApp(digits)) ?? [];
		return r?.exists ? { jid: r.jid } : { none: true };
	},
	/** {lids: [...]} → {pairs: [{lid, pn}]}: the number behind each LID the hub still has a chat for */
	async resolve(b) {
		const lids = (Array.isArray(b.lids) ? b.lids : []).filter((l) => typeof l === 'string' && l.endsWith('@lid')).slice(0, 500);
		await learn(lids);
		return { pairs: lids.filter((l) => lidToPn.has(l)).map((l) => ({ lid: l, pn: lidToPn.get(l) })) };
	},
	/** {chat, id} → {mime, name, b64}: the file of a photo, video, document, sticker or voice note */
	async media(b) {
		const msg = typeof b.chat === 'string' && b.id ? media().find(b.chat, String(b.id)) : null;
		if (!msg) throw new Error('not kept: only media from after this update can be opened');
		const buf = await fetchFile(msg);
		if (buf.length > 40 * 1024 * 1024) throw new Error('That file is over 40 MB: open it in WhatsApp.');
		const m = fileOf(msg.message) ?? {};
		return { mime: m.mimetype ?? 'application/octet-stream', name: m.fileName ?? null, b64: buf.toString('base64') };
	},
	/** {chat, id, from_me, sender, emoji} (an empty emoji takes yours back) */
	async react(b) {
		if (!sendable(b.chat) || !b.id) throw new Error('chat and id, please');
		await sock.sendMessage(b.chat, { react: { text: String(b.emoji ?? ''), key: keyOf(b.chat, b.id, b.from_me, b.sender) } });
		return { ok: true };
	},
	/** {chat, id, text}: your own message only */
	async edit(b) {
		if (!sendable(b.chat) || !b.id || !String(b.text ?? '').trim()) throw new Error('chat, id and text, please');
		await sock.sendMessage(b.chat, { text: String(b.text).slice(0, 65000), edit: keyOf(b.chat, b.id, true) });
		return { ok: true };
	},
	/** {chat, id}: deletes your own message for everyone */
	async delete(b) {
		if (!sendable(b.chat) || !b.id) throw new Error('chat and id, please');
		await sock.sendMessage(b.chat, { delete: keyOf(b.chat, b.id, true) });
		return { ok: true };
	},
	/** {chat, keys: [{id, sender}]}: blue ticks for their messages */
	async read(b) {
		if (!sendable(b.chat) || !Array.isArray(b.keys) || !b.keys.length) return { ok: true };
		await sock.readMessages(b.keys.slice(-50).map((k) => keyOf(b.chat, k.id, false, k.sender)));
		return { ok: true };
	},
	/** {active}: the WhatsApp page is open (pinged every 20 s). If nothing came for 30 minutes,
	 * the link is rebuilt so anything WhatsApp held back arrives now. You aren't shown online: the
	 * real cause of the delays was two Baileys bugs (see workarounds), not presence. */
	async presence(b) {
		if (!b.active) return { ok: true };
		const quiet = Date.now() - Math.max(lastMessageAt, openedAt);
		if (quiet > 30 * 60_000 && Date.now() - openedAt > 60_000 && catchUp('the page opened after a quiet while')) return { ok: true, caught_up: true };
		return { ok: true };
	},
	/** {chat} → {mime, b64} or {none: true} */
	async avatar(b) {
		if (typeof b.chat !== 'string' || chatKind(b.chat) === null) throw new Error('chat, please');
		const hit = avatars.get(b.chat);
		if (hit && Date.now() - hit.at < 3_600_000) return hit.v;
		let v = { none: true };
		const url = await sock.profilePictureUrl(b.chat, 'preview').catch(() => null);
		if (url) {
			const r = await fetch(url, { signal: AbortSignal.timeout(15_000) }).catch(() => null);
			if (r?.ok) {
				const buf = Buffer.from(await r.arrayBuffer());
				if (buf.length <= 512 * 1024) v = { mime: r.headers.get('content-type') ?? 'image/jpeg', b64: buf.toString('base64') };
			}
		}
		avatars.set(b.chat, { at: Date.now(), v });
		if (avatars.size > 2000) avatars.delete(avatars.keys().next().value);
		return v;
	}
};

async function bodyOf(req) {
	let raw = '';
	for await (const chunk of req) {
		raw += chunk;
		if (raw.length > 45_000_000) throw new Error('too big');
	}
	return raw ? JSON.parse(raw) : {};
}

// ---- control, on 127.0.0.1 only, with the same token
createServer(async (req, res) => {
	const reply = (code, body) => {
		res.writeHead(code, { 'content-type': 'application/json' });
		res.end(JSON.stringify(body));
	};
	if (req.headers.authorization !== `Bearer ${TOKEN}`) return reply(401, { error: 'unauthorized' });
	const name = req.url?.slice(1) ?? '';
	const act = req.method === 'POST' && Object.hasOwn(actions, name) && actions[name];
	if (act) {
		if (name !== 'config' && (state !== 'open' || !sock)) return reply(503, { error: `WhatsApp isn't connected (${state})` });
		try {
			return reply(200, await act(await bodyOf(req)));
		} catch (e) {
			console.error(`agentum-wa: ${req.url}: ${e?.message ?? e}`);
			return reply(502, { error: String(e?.message ?? e).slice(0, 300) });
		}
	}
	if (req.method === 'GET' && req.url === '/status') return reply(200, { state, me, linked: await linked(), ...stats, queued: queue.length, media_kept: mediaStore?.size() ?? null, late: lateDay() });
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
		forgetMedia();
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
