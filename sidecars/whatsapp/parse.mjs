// What a WhatsApp message becomes for the hub: one flat record, or null for what Agentum doesn't
// keep (status updates, channels, broadcasts, reactions, receipts, edits and deletions).
import { normalizeMessageContent } from 'baileys';

/** 'dm' for a person, 'group' for a group, null for status updates, channels and broadcasts. */
export function chatKind(jid) {
	if (!jid || jid === 'status@broadcast') return null;
	if (jid.endsWith('@g.us')) return 'group';
	if (jid.endsWith('@s.whatsapp.net') || jid.endsWith('@lid')) return 'dm';
	return null; // @newsletter, @broadcast, @call…
}

/**
 * A person's id in phone form when WhatsApp gives it (Baileys 7: `key.remoteJidAlt` /
 * `participantAlt`, or a LID → number mapping seen earlier), so a chat doesn't split between its
 * @lid and its number, and Reply can open wa.me. Groups and numbers stay as they are.
 */
export function preferPn(jid, alt, lidToPn) {
	// A device suffix ("…:3@s.whatsapp.net") would make the same person another chat.
	const bare = (j) => (j?.endsWith('@s.whatsapp.net') ? `${j.split('@')[0].split(':')[0]}@s.whatsapp.net` : j);
	if (!jid || jid.endsWith('@s.whatsapp.net') || jid.endsWith('@g.us')) return bare(jid);
	if (alt?.endsWith('@s.whatsapp.net')) return bare(alt);
	return bare(lidToPn?.get?.(jid)) ?? jid;
}

/** The phone number in a person's id ("5491122334455@s.whatsapp.net"); none for an @lid id. */
export function phoneOf(jid) {
	if (!jid || !jid.endsWith('@s.whatsapp.net')) return null;
	const digits = jid.split('@')[0].split(':')[0];
	return /^\d{6,16}$/.test(digits) ? digits : null;
}

function seconds(ts) {
	if (typeof ts === 'number') return ts;
	if (ts && typeof ts === 'object' && typeof ts.toNumber === 'function') return ts.toNumber();
	const n = Number(ts ?? 0);
	return Number.isFinite(n) ? n : 0;
}

/** The words of a message (its text or caption), for edits and quotes. */
export function textOf(message) {
	const m = normalizeMessageContent(message);
	if (!m) return '';
	return (m.conversation ?? m.extendedTextMessage?.text ?? m.imageMessage?.caption ?? m.videoMessage?.caption ?? m.documentMessage?.caption ?? '').toString();
}

/** What a reply quotes: {quoted_id, quoted} (the quoted words, short), or nothing. */
function quotedOf(m, type) {
	const ctx = m?.[type]?.contextInfo;
	if (!ctx?.quotedMessage) return {};
	const q = textOf(ctx.quotedMessage).slice(0, 300);
	return { quoted_id: ctx.stanzaId ?? null, quoted: q || (ctx.quotedMessage.audioMessage ? '🎤 voice note' : '…') };
}

/** How many times a forwarded message was passed on: {forwarded: n}, or nothing. */
function forwardedOf(m, type) {
	const ctx = m?.[type]?.contextInfo;
	const n = num(ctx?.forwardingScore) ?? 0;
	return ctx?.isForwarded || n > 0 ? { forwarded: Math.max(1, n) } : {};
}

/** A number from protobuf (a Long, a string or a number), or null. */
function num(x) {
	if (x === null || x === undefined) return null;
	const n = typeof x === 'object' && typeof x.toNumber === 'function' ? x.toNumber() : Number(x);
	return Number.isFinite(n) ? n : null;
}

/** WhatsApp's tiny preview of a photo, video or document (a few KB of JPEG), base64; none when big. */
function thumbOf(t) {
	if (!t || !t.length) return null;
	const b64 = Buffer.from(t).toString('base64');
	return b64.length <= 24_000 ? b64 : null;
}

/** What the page needs to show a photo, video, document, sticker or voice note before it's loaded. */
function mediaOf(x) {
	if (!x) return {};
	const media = Object.fromEntries(
		Object.entries({ mime: x.mimetype ?? null, name: x.fileName ?? null, size: num(x.fileLength), w: num(x.width), h: num(x.height), pages: num(x.pageCount), seconds: num(x.seconds) }).filter(([, v]) => v !== null && v !== '')
	);
	// The same sticker or GIF sent again has the same file: the page shows it once in its tray.
	if (x.fileSha256?.length) media.sha = Buffer.from(x.fileSha256).toString('hex').slice(0, 16);
	const thumb = thumbOf(x.jpegThumbnail);
	return { media, ...(thumb ? { thumb } : {}) };
}

/** The kinds kept as WhatsApp sent them (media.mjs): their file can be fetched later, and they can be passed on. */
export const KEPT_KINDS = ['image', 'video', 'gif', 'document', 'sticker', 'audio', 'location', 'contact'];

// albumMessage only announces the photos and videos that follow as their own messages; a call log
// is a call (the `call` event); an RSVP or a poll vote changes another message.
const SKIP = ['protocolMessage', 'reactionMessage', 'senderKeyDistributionMessage', 'pollUpdateMessage', 'keepInChatMessage', 'pinInChatMessage', 'encReactionMessage',
	'albumMessage', 'callLogMesssage', 'eventResponseMessage', 'encEventResponseMessage', 'messageHistoryBundle', 'placeholderMessage'];

/** Words worth showing from a message type Agentum doesn't know: its text, caption, title or name. */
function anyText(x, depth = 0) {
	if (!x || typeof x !== 'object' || depth > 3) return '';
	for (const k of ['text', 'caption', 'contentText', 'hydratedContentText', 'title', 'name', 'description', 'selectedDisplayText', 'displayName']) {
		if (typeof x[k] === 'string' && x[k].trim()) return x[k];
	}
	for (const v of Object.values(x)) {
		if (v && typeof v === 'object' && !Buffer.isBuffer(v) && !(v instanceof Uint8Array)) {
			const t = anyText(v, depth + 1);
			if (t) return t;
		}
	}
	return '';
}

/**
 * A Baileys message as Agentum keeps it:
 * {id, chat, chat_kind, ts, from_me, sender, sender_name, kind, text, seconds?, voice?, forwarded?}
 */
export function parseMessage(msg, lidToPn) {
	const jid = preferPn(msg?.key?.remoteJid, msg?.key?.remoteJidAlt, lidToPn);
	const chat_kind = chatKind(jid);
	if (!chat_kind || !msg.key.id) return null;
	const m = normalizeMessageContent(msg.message);
	if (!m) return null;
	// A group message often carries the sender's new key next to its content
	// (senderKeyDistributionMessage first): the content is what counts, not the key.
	const type = Object.keys(m).find((k) => k !== 'messageContextInfo' && k !== 'senderKeyDistributionMessage') ?? Object.keys(m)[0];
	if (!type || SKIP.includes(type)) return null;
	const from_me = Boolean(msg.key.fromMe);
	const sender = chat_kind === 'group' ? preferPn(msg.key.participant ?? msg.participant ?? null, msg.key.participantAlt, lidToPn) : from_me ? null : jid;
	const base = { id: msg.key.id, chat: jid, chat_kind, ts: seconds(msg.messageTimestamp), from_me, sender, sender_name: from_me ? null : (msg.pushName ?? null),
		...(msg.verifiedBizName ? { business: true } : {}), ...quotedOf(m, type), ...forwardedOf(m, type) };
	const cap = (t) => (t ?? '').toString().slice(0, 8000);
	switch (type) {
		case 'conversation':
			return { ...base, kind: 'text', text: cap(m.conversation) };
		case 'extendedTextMessage':
			return { ...base, kind: 'text', text: cap(m.extendedTextMessage?.text) };
		case 'imageMessage':
			return { ...base, kind: 'image', text: cap(m.imageMessage?.caption), ...mediaOf(m.imageMessage) };
		case 'videoMessage':
			// WhatsApp's GIFs are silent mp4 videos marked to loop.
			return { ...base, kind: m.videoMessage?.gifPlayback ? 'gif' : 'video', text: cap(m.videoMessage?.caption), ...mediaOf(m.videoMessage) };
		case 'documentMessage':
			return { ...base, kind: 'document', text: cap(m.documentMessage?.caption || m.documentMessage?.fileName), ...mediaOf(m.documentMessage) };
		case 'audioMessage':
			return { ...base, kind: 'audio', text: '', seconds: m.audioMessage?.seconds ?? null, voice: Boolean(m.audioMessage?.ptt), ...mediaOf(m.audioMessage) };
		case 'stickerMessage':
			return { ...base, kind: 'sticker', text: '', ...mediaOf(m.stickerMessage) };
		case 'locationMessage':
		case 'liveLocationMessage': {
			const l = m[type];
			return { ...base, kind: 'location', text: cap([l?.name, l?.address].filter(Boolean).join(', ') || `${l?.degreesLatitude}, ${l?.degreesLongitude}`) };
		}
		case 'contactMessage':
			return { ...base, kind: 'contact', text: cap(m.contactMessage?.displayName) };
		case 'pollCreationMessage':
		case 'pollCreationMessageV2':
		case 'pollCreationMessageV3':
			return { ...base, kind: 'poll', text: cap(m[type]?.name) };
		case 'ptvMessage': // a round video note
			return { ...base, kind: 'video', text: '', ...mediaOf(m.ptvMessage) };
		case 'lottieStickerMessage':
			return { ...base, kind: 'sticker', text: '' };
		case 'contactsArrayMessage':
			return { ...base, kind: 'contact', text: cap((m.contactsArrayMessage?.contacts ?? []).map((c) => c.displayName).filter(Boolean).join(', ') || m.contactsArrayMessage?.displayName) };
		case 'eventMessage': {
			const e = m.eventMessage;
			// The hub writes its start in your time zone (`event_at`, seconds) after the name.
			const start = num(e?.startTime);
			return { ...base, kind: 'event', text: cap(['📅 ' + (e?.name ?? 'Event'), e?.location?.name, e?.description].filter(Boolean).join(' · ')), ...(start ? { event_at: start } : {}) };
		}
		case 'groupInviteMessage':
			return { ...base, kind: 'text', text: cap(`Invitation to the group ${m.groupInviteMessage?.groupName ?? ''}`.trim()) };
		case 'requestPaymentMessage':
		case 'sendPaymentMessage':
			return { ...base, kind: 'text', text: cap(`💸 payment ${anyText(m[type])}`.trim()) };
		default: {
			// Business buttons, lists and templates, replies to them, products, orders…: their words.
			const text = anyText(m[type]);
			return { ...base, kind: text ? 'text' : 'other', text: cap(text), ...(text ? {} : { type }) };
		}
	}
}
