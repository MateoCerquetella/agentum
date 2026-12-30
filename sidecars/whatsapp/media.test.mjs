import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createCipheriv } from 'node:crypto';
import { getMediaKeys } from 'baileys';
import { fetchFile } from './media.mjs';

test('a file gone from WhatsApp comes back from your phone, or you are told', async (t) => {
	// A photo as WhatsApp keeps it: encrypted with the message's key, a signature at the end.
	const mediaKey = Buffer.alloc(32, 7);
	const photo = Buffer.from('a photo that takes more than one block');
	const { iv, cipherKey } = await getMediaKeys(mediaKey, 'image');
	const lock = createCipheriv('aes-256-cbc', cipherKey, iv);
	const kept = Buffer.concat([lock.update(photo), lock.final(), Buffer.alloc(10)]);
	let asked = [];
	t.mock.method(globalThis, 'fetch', async (url, { headers }) => {
		asked.push([new URL(url).pathname, headers.Range].filter(Boolean).join(' '));
		if (!url.includes('/here')) return new Response(null, { status: url.includes('/gone') ? 410 : 500 });
		return new Response(headers.Range ? kept.subarray(0, 17) : kept);
	});
	const msg = (path) => ({ key: { id: 'P1' }, message: { imageMessage: { url: `https://mmg.whatsapp.net${path}`, directPath: path, mediaKey, mimetype: 'image/jpeg' } } });
	const phone = async (m) => { m.message.imageMessage.directPath = '/here'; };
	const never = () => assert.fail('nobody had to ask the phone');

	assert.deepEqual(await fetchFile(msg('/here'), never), photo);
	assert.deepEqual(await fetchFile(msg('/gone'), phone), photo);
	assert.deepEqual(asked, ['/here', '/gone', '/here']);

	// Before it's passed on, only its first bytes: a long video doesn't fit in the service's memory.
	asked = [];
	const old = msg('/gone');
	await fetchFile(old, phone, { first: true });
	assert.deepEqual([asked, old.message.imageMessage.directPath], [['/gone bytes=0-16', '/here bytes=0-16'], '/here']);

	await assert.rejects(fetchFile(msg('/gone'), () => new Promise(() => {}), { wait: 5 }), /open WhatsApp on your phone/, 'a phone that is off');
	await assert.rejects(fetchFile(msg('/gone'), async () => { throw new Error('no'); }), /open WhatsApp on your phone/, 'a phone that has it no more');
	await assert.rejects(fetchFile(msg('/broken'), never), /Failed to fetch/);
});
