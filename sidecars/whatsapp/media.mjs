// The media messages agentum-wa has seen (photos, videos, documents, stickers, voice notes), kept
// as WhatsApp sent them so their file can be fetched later when the page asks (WhatsApp keeps the
// file, encrypted; the message holds the key). Only the message is kept here, never the file; the
// hub caches what it fetched. Older than KEEP_DAYS goes.
import { DatabaseSync } from 'node:sqlite';
import { join } from 'node:path';
import { BufferJSON, downloadMediaMessage } from 'baileys';

const KEEP_DAYS = Number(process.env.AGENTUM_WA_MEDIA_DAYS ?? 90);

export function openMedia(dir) {
	const db = new DatabaseSync(join(dir, 'media.db'));
	db.exec('PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS media (chat TEXT NOT NULL, id TEXT NOT NULL, ts INTEGER NOT NULL, msg TEXT NOT NULL, PRIMARY KEY (chat, id))');
	const put = db.prepare('INSERT OR REPLACE INTO media (chat, id, ts, msg) VALUES (?, ?, ?, ?)');
	const get = db.prepare('SELECT msg FROM media WHERE chat = ? AND id = ?');
	const prune = db.prepare('DELETE FROM media WHERE ts < ?');
	const count = db.prepare('SELECT count(*) AS n FROM media');
	const clear = db.prepare('DELETE FROM media');
	return {
		/** Keep a media message (as Baileys gave it) under the chat the hub knows it by. */
		save(chat, id, ts, msg) {
			if (!chat || !id || !msg?.message) return;
			put.run(chat, id, Number(ts) || Math.floor(Date.now() / 1000), JSON.stringify({ key: msg.key, message: msg.message, messageTimestamp: msg.messageTimestamp }, BufferJSON.replacer));
		},
		/** The message again, ready for fetchFile, or null. */
		find(chat, id) {
			const row = get.get(chat, id);
			return row ? JSON.parse(row.msg, BufferJSON.reviver) : null;
		},
		prune() {
			prune.run(Math.floor(Date.now() / 1000) - KEEP_DAYS * 86400);
		},
		/** Forget every media message (WhatsApp was unlinked). */
		clear() {
			clear.run();
		},
		size() {
			return count.get().n;
		}
	};
}

/** The file of a kept message; `first`: only its first bytes, which tell whether it's still there. One
 * that's gone from WhatsApp is asked for again from your phone (`again`: Baileys' updateMediaMessage,
 * which writes the new address into the message), for `wait` ms at most: a phone that's off answers
 * hours later. Baileys 7.0.0 would ask by itself, but looks for the error's code where it isn't. */
export async function fetchFile(msg, again, { first = false, wait = 25_000 } = {}) {
	const get = () => downloadMediaMessage(msg, 'buffer', first ? { startByte: 0, endByte: 1 } : {});
	try {
		return await get();
	} catch (e) {
		if (![403, 404, 410].includes(e?.output?.statusCode)) throw e;
	}
	let timer;
	const late = new Promise((r) => (timer = setTimeout(r, wait, false)));
	const back = await Promise.race([again(msg).then(() => true, () => false), late]);
	clearTimeout(timer);
	if (!back) throw new Error("WhatsApp no longer has that file, and your phone didn't send it again: open WhatsApp on your phone and try again.");
	return get();
}
