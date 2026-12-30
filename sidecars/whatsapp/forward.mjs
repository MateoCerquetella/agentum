// Passing a message on, as WhatsApp does: the same message (its file isn't uploaded again) with
// how many times it was passed on, which is what shows "Forwarded" on the other side. Baileys adds
// one to that count, except for your own messages, as WhatsApp does.
import { normalizeMessageContent } from 'baileys';

/** The one part of a message that's its content, without what only served to deliver it (keys, secrets). */
function contentOf(message) {
	const m = normalizeMessageContent(message);
	const type = Object.keys(m ?? {}).find((k) => m[k] && k !== 'messageContextInfo' && k !== 'senderKeyDistributionMessage');
	return type ? { type, content: m[type] } : null;
}

/** What a message says about its file (its type, its name); none for words, a place or a contact. */
export function fileOf(message) {
	const c = contentOf(message)?.content;
	return c?.mimetype ? c : null;
}

const VIEW_ONCE = ['viewOnceMessage', 'viewOnceMessageV2', 'viewOnceMessageV2Extension'];

/** Whether a message was sent to be seen once: WhatsApp never lets those be passed on. */
export function viewOnce(message) {
	const inner = message?.ephemeralMessage?.message ?? message;
	return VIEW_ONCE.some((k) => inner?.[k]) || Boolean(contentOf(message)?.content?.viewOnce);
}

/** A kept message (media.mjs) as Baileys forwards it. `fresh`: sent as yours, with no "Forwarded" (a sticker or a GIF from your tray). */
export function passOn(msg, fresh = false) {
	const c = contentOf(msg?.message);
	if (!c) return null;
	const { contextInfo, ...content } = c.content;
	const score = fresh ? 0 : Number(contextInfo?.forwardingScore ?? 0);
	return { forward: { key: { fromMe: fresh || Boolean(msg.key?.fromMe) }, message: { [c.type]: { ...content, contextInfo: { forwardingScore: score } } } } };
}

/** Words as Baileys forwards them; `times`: how often they had been passed on when you got them. */
export function wordsOn(text, times, fromMe) {
	return { forward: { key: { fromMe: Boolean(fromMe) }, message: { extendedTextMessage: { text: String(text).slice(0, 65000), contextInfo: { forwardingScore: Number(times) || 0 } } } } };
}
