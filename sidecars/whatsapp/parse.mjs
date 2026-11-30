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

const SKIP = ['protocolMessage', 'reactionMessage', 'senderKeyDistributionMessage', 'pollUpdateMessage', 'keepInChatMessage', 'pinInChatMessage', 'encReactionMessage'];

/**
 * A Baileys message as Agentum keeps it:
 * {id, chat, chat_kind, ts, from_me, sender, sender_name, kind, text, seconds?, voice?}
 */
export function parseMessage(msg) {
	const jid = msg?.key?.remoteJid;
	const chat_kind = chatKind(jid);
	if (!chat_kind || !msg.key.id) return null;
	const m = normalizeMessageContent(msg.message);
	if (!m) return null;
	const type = Object.keys(m).find((k) => k !== 'messageContextInfo');
	if (!type || SKIP.includes(type)) return null;
	const from_me = Boolean(msg.key.fromMe);
	const sender = chat_kind === 'group' ? (msg.key.participant ?? msg.participant ?? null) : from_me ? null : jid;
	const base = { id: msg.key.id, chat: jid, chat_kind, ts: seconds(msg.messageTimestamp), from_me, sender, sender_name: from_me ? null : (msg.pushName ?? null) };
	const cap = (t) => (t ?? '').toString().slice(0, 8000);
	switch (type) {
		case 'conversation':
			return { ...base, kind: 'text', text: cap(m.conversation) };
		case 'extendedTextMessage':
			return { ...base, kind: 'text', text: cap(m.extendedTextMessage?.text) };
		case 'imageMessage':
			return { ...base, kind: 'image', text: cap(m.imageMessage?.caption) };
		case 'videoMessage':
			return { ...base, kind: 'video', text: cap(m.videoMessage?.caption) };
		case 'documentMessage':
			return { ...base, kind: 'document', text: cap(m.documentMessage?.caption || m.documentMessage?.fileName) };
		case 'audioMessage':
			return { ...base, kind: 'audio', text: '', seconds: m.audioMessage?.seconds ?? null, voice: Boolean(m.audioMessage?.ptt) };
		case 'stickerMessage':
			return { ...base, kind: 'sticker', text: '' };
		case 'locationMessage':
		case 'liveLocationMessage': {
			const l = m[type];
			return { ...base, kind: 'location', text: cap([l?.name, l?.address].filter(Boolean).join(', ') || `${l?.degreesLatitude}, ${l?.degreesLongitude}`) };
		}
		case 'contactMessage':
			return { ...base, kind: 'contact', text: cap(m.contactMessage?.displayName) };
		case 'pollCreationMessage':
		case 'pollCreationMessageV3':
			return { ...base, kind: 'poll', text: cap(m[type]?.name) };
		default:
			return { ...base, kind: 'other', text: '' };
	}
}
