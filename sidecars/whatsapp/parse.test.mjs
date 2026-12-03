import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chatKind, phoneOf, parseMessage, textOf, preferPn } from './parse.mjs';

const key = (remoteJid, extra = {}) => ({ remoteJid, id: 'ABC', fromMe: false, ...extra });

test('chats: people and groups; no status, channels or broadcasts', () => {
	assert.equal(chatKind('5491122334455@s.whatsapp.net'), 'dm');
	assert.equal(chatKind('123456789@lid'), 'dm');
	assert.equal(chatKind('120363000000000000@g.us'), 'group');
	assert.equal(chatKind('status@broadcast'), null);
	assert.equal(chatKind('120363000000000000@newsletter'), null);
	assert.equal(phoneOf('5491122334455:12@s.whatsapp.net'), '5491122334455');
	assert.equal(phoneOf('123456789@lid'), null);
});

test('text, captions, voice notes, disappearing messages', () => {
	const t = parseMessage({ key: key('5491122334455@s.whatsapp.net'), pushName: 'Ana', messageTimestamp: 1795000000, message: { conversation: 'see you Thursday at 7?' } });
	assert.deepEqual(t, { id: 'ABC', chat: '5491122334455@s.whatsapp.net', chat_kind: 'dm', ts: 1795000000, from_me: false, sender: '5491122334455@s.whatsapp.net', sender_name: 'Ana', kind: 'text', text: 'see you Thursday at 7?' });
	const mine = parseMessage({ key: key('5491122334455@s.whatsapp.net', { fromMe: true }), messageTimestamp: { toNumber: () => 1795000100 }, message: { extendedTextMessage: { text: 'yes!' } } });
	assert.equal(mine.from_me, true);
	assert.equal(mine.sender, null);
	assert.equal(mine.ts, 1795000100);
	const voice = parseMessage({ key: key('5491122334455@s.whatsapp.net'), messageTimestamp: 1, message: { audioMessage: { seconds: 42, ptt: true } } });
	assert.equal(voice.kind, 'audio');
	assert.equal(voice.voice, true);
	assert.equal(voice.seconds, 42);
	const eph = parseMessage({ key: key('5491122334455@s.whatsapp.net'), messageTimestamp: 1, message: { ephemeralMessage: { message: { conversation: 'gone soon' } } } });
	assert.equal(eph.text, 'gone soon');
	const img = parseMessage({ key: key('120363000000000000@g.us', { participant: '5491100000000@s.whatsapp.net' }), messageTimestamp: 1, message: { imageMessage: { caption: 'the invoice' } } });
	assert.equal(img.kind, 'image');
	assert.equal(img.sender, '5491100000000@s.whatsapp.net');
});

test('reactions, receipts, edits and status updates are not kept', () => {
	assert.equal(parseMessage({ key: key('5491122334455@s.whatsapp.net'), message: { reactionMessage: { text: '👍' } } }), null);
	assert.equal(parseMessage({ key: key('5491122334455@s.whatsapp.net'), message: { protocolMessage: { type: 0 } } }), null);
	assert.equal(parseMessage({ key: key('status@broadcast'), message: { conversation: 'my story' } }), null);
	assert.equal(parseMessage({ key: key('5491122334455@s.whatsapp.net'), message: null }), null);
});

test('a reply keeps what it quotes; businesses are marked', () => {
	const r = parseMessage({ key: key('5491122334455@s.whatsapp.net', { fromMe: true }), messageTimestamp: 1,
		message: { extendedTextMessage: { text: 'dale, mañana', contextInfo: { stanzaId: 'Q1', quotedMessage: { conversation: '¿me mandás la factura?' } } } } });
	assert.equal(r.quoted_id, 'Q1');
	assert.equal(r.quoted, '¿me mandás la factura?');
	const b = parseMessage({ key: key('5491100000000@s.whatsapp.net'), verifiedBizName: 'Banco X', messageTimestamp: 1, message: { conversation: 'Tu código es 482913' } });
	assert.equal(b.business, true);
	assert.equal(textOf({ ephemeralMessage: { message: { extendedTextMessage: { text: 'editado' } } } }), 'editado');
});

test('a person new-style @lid id becomes their number when WhatsApp gives it', () => {
	assert.equal(preferPn('111@lid', '5491122334455@s.whatsapp.net'), '5491122334455@s.whatsapp.net');
	assert.equal(preferPn('111@lid', undefined, new Map([['111@lid', '5491100000000@s.whatsapp.net']])), '5491100000000@s.whatsapp.net');
	assert.equal(preferPn('111@lid'), '111@lid');
	assert.equal(preferPn('120363@g.us', 'x@s.whatsapp.net'), '120363@g.us');
	const r = parseMessage({ key: { remoteJid: '111@lid', remoteJidAlt: '5491122334455@s.whatsapp.net', id: 'L1', fromMe: false }, pushName: 'Ana', messageTimestamp: 1, message: { conversation: 'hola' } });
	assert.equal(r.chat, '5491122334455@s.whatsapp.net');
	assert.equal(r.sender, '5491122334455@s.whatsapp.net');
	const g = parseMessage({ key: { remoteJid: '120363@g.us', participant: '222@lid', participantAlt: '5491100000001@s.whatsapp.net', id: 'G1' }, messageTimestamp: 1, message: { conversation: 'hola grupo' } });
	assert.equal(g.sender, '5491100000001@s.whatsapp.net');
});

test('photos, documents and stickers carry what the page needs before loading them', () => {
	const thumb = Buffer.from('fake-jpeg');
	const img = parseMessage({ key: key('5491122334455@s.whatsapp.net'), messageTimestamp: 1, message: { imageMessage: { caption: 'look', mimetype: 'image/jpeg', width: 1200, height: 900, fileLength: { toNumber: () => 204800 }, jpegThumbnail: thumb } } });
	assert.deepEqual(img.media, { mime: 'image/jpeg', size: 204800, w: 1200, h: 900 });
	assert.equal(img.thumb, thumb.toString('base64'));
	const doc = parseMessage({ key: key('5491122334455@s.whatsapp.net'), messageTimestamp: 1, message: { documentMessage: { fileName: 'factura.pdf', mimetype: 'application/pdf', fileLength: '51200', pageCount: 2 } } });
	assert.deepEqual(doc.media, { mime: 'application/pdf', name: 'factura.pdf', size: 51200, pages: 2 });
	assert.equal(doc.text, 'factura.pdf');
	assert.equal(doc.thumb, undefined);
	const big = parseMessage({ key: key('5491122334455@s.whatsapp.net'), messageTimestamp: 1, message: { videoMessage: { seconds: 12, jpegThumbnail: Buffer.alloc(40_000) } } });
	assert.equal(big.thumb, undefined);
	assert.equal(big.media.seconds, 12);
});

test("a group message that also carries the sender's key is still kept", () => {
	const g = parseMessage({ key: key('120363000000000000@g.us', { participant: '5491100000000@s.whatsapp.net' }), messageTimestamp: 1, pushName: 'Sol',
		message: { senderKeyDistributionMessage: { groupId: '120363000000000000@g.us' }, conversation: 'yy comió dago??' } });
	assert.equal(g.kind, 'text');
	assert.equal(g.text, 'yy comió dago??');
	assert.equal(parseMessage({ key: key('120363000000000000@g.us'), messageTimestamp: 1, message: { senderKeyDistributionMessage: { groupId: 'x' } } }), null);
});

test('one chat per person: a LID or a device suffix becomes the number', () => {
	const map = new Map([['274379841757307@lid', '5491132879882@s.whatsapp.net']]);
	assert.equal(preferPn('274379841757307@lid', undefined, map), '5491132879882@s.whatsapp.net');
	assert.equal(preferPn('5491132879882:12@s.whatsapp.net', undefined, map), '5491132879882@s.whatsapp.net');
	assert.equal(preferPn('99999@lid', '5491100000000:3@s.whatsapp.net', map), '5491100000000@s.whatsapp.net');
	assert.equal(preferPn('99999@lid', undefined, map), '99999@lid');
	const m = parseMessage({ key: { remoteJid: '274379841757307@lid', id: 'X', fromMe: false }, messageTimestamp: 1, message: { conversation: 'hola' } }, map);
	assert.equal(m.chat, '5491132879882@s.whatsapp.net');
});

test('albums, round videos, events, contact lists, business buttons; the rest keeps its words or its type', () => {
	const at = (message) => parseMessage({ key: key('5491122334455@s.whatsapp.net'), messageTimestamp: 1, message });
	assert.equal(at({ albumMessage: { expectedImageCount: 3 } }), null); // its photos come on their own
	assert.equal(at({ ptvMessage: { seconds: 12, mimetype: 'video/mp4' } }).kind, 'video');
	const ev = at({ eventMessage: { name: 'Asado', startTime: 1796500800, location: { name: 'Casa de Ana' } } });
	assert.equal(ev.kind, 'event');
	assert.deepEqual([ev.text, ev.event_at], ['📅 Asado · Casa de Ana', 1796500800]);
	assert.equal(at({ contactsArrayMessage: { contacts: [{ displayName: 'Ana' }, { displayName: 'Juan' }] } }).text, 'Ana, Juan');
	assert.equal(at({ buttonsResponseMessage: { selectedDisplayText: 'Confirmar turno' } }).text, 'Confirmar turno');
	assert.deepEqual([at({ interactiveMessage: { body: { text: 'Tu pedido está en camino' } } }).kind, at({ interactiveMessage: { body: { text: 'Tu pedido está en camino' } } }).text], ['text', 'Tu pedido está en camino']);
	assert.equal(at({ pollCreationMessageV2: { name: '¿Pizza o empanadas?' } }).kind, 'poll');
	const odd = at({ somethingNewMessage: { thumbnail: Buffer.from('x') } });
	assert.deepEqual([odd.kind, odd.text, odd.type], ['other', '', 'somethingNewMessage']);
});
