import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { generateWAMessageContent } from 'baileys';
import { fileOf, passOn, viewOnce, wordsOn } from './forward.mjs';
import { parseMessage } from './parse.mjs';
import { toGif } from './convert.mjs';

const ANA = '5491122334455@s.whatsapp.net';
/** What goes out, as Baileys builds it, and what the other side's Agentum would read from it. */
const sent = async (content) => {
	const message = await generateWAMessageContent(content, {});
	return { message, read: parseMessage({ key: { remoteJid: ANA, id: 'F1', fromMe: false }, messageTimestamp: 1, message }) };
};

test('words passed on are marked, and counted up to "many times"', async () => {
	assert.equal((await sent(wordsOn('mirá esto', 0, false))).read.forwarded, 1);
	assert.equal((await sent(wordsOn('cadena', 4, false))).read.forwarded, 5);
	const own = (await sent(wordsOn('lo escribí yo', 0, true))).read;
	assert.deepEqual([own.text, own.forwarded], ['lo escribí yo', undefined]);
});

test('a file goes as it is: the same one, marked, without the keys or the quote it came with', async () => {
	const kept = { key: { remoteJid: '1@g.us', id: 'M1', fromMe: false }, message: {
		senderKeyDistributionMessage: { groupId: '1@g.us' },
		imageMessage: { caption: 'el asado', mimetype: 'image/jpeg', directPath: '/v/1', fileSha256: Buffer.from('abcdefgh'), contextInfo: { stanzaId: 'Q1', quotedMessage: { conversation: 'algo privado' } } } } };
	const { message, read } = await sent(passOn(kept));
	assert.deepEqual([read.kind, read.text, read.forwarded, read.quoted, read.media.sha], ['image', 'el asado', 1, undefined, '6162636465666768']);
	assert.equal(message.imageMessage.directPath, '/v/1');
	assert.ok(!message.senderKeyDistributionMessage);
	// Your own photo isn't marked, and a sticker from your tray isn't either, however often it was passed on.
	assert.equal((await sent(passOn({ ...kept, key: { fromMe: true } }))).read.forwarded, undefined);
	const sticker = { key: { fromMe: false }, message: { stickerMessage: { mimetype: 'image/webp', contextInfo: { isForwarded: true, forwardingScore: 7 } } } };
	assert.equal((await sent(passOn(sticker))).read.forwarded, 8);
	assert.equal((await sent(passOn(sticker, true))).read.forwarded, undefined);
	assert.equal((await sent(passOn({ key: {}, message: { locationMessage: { degreesLatitude: -34.6, degreesLongitude: -58.4, name: 'Plaza' } } }))).read.text, 'Plaza');
});

test('a file is found wherever WhatsApp wraps it, so an old one can be asked for again', () => {
	assert.equal(fileOf({ ephemeralMessage: { message: { imageMessage: { mimetype: 'image/jpeg' } } } }).mimetype, 'image/jpeg');
	assert.equal(fileOf({ documentWithCaptionMessage: { message: { documentMessage: { mimetype: 'application/pdf', fileName: 'a.pdf' } } } }).fileName, 'a.pdf');
	assert.equal(fileOf({ messageContextInfo: {}, stickerMessage: { mimetype: 'image/webp' } }).mimetype, 'image/webp');
	assert.ok(!fileOf({ locationMessage: { degreesLatitude: 1 } }) && !fileOf({ conversation: 'hola' }) && !fileOf(null));
});

test('what was sent to be seen once is never passed on', () => {
	assert.ok(viewOnce({ viewOnceMessageV2: { message: { imageMessage: {} } } }));
	assert.ok(viewOnce({ ephemeralMessage: { message: { viewOnceMessage: { message: { videoMessage: {} } } } } }));
	assert.ok(viewOnce({ imageMessage: { viewOnce: true } }));
	assert.ok(!viewOnce({ imageMessage: { caption: 'hola' } }) && !viewOnce({ conversation: 'hola' }));
});

test('a GIF is a silent looping video on WhatsApp', { skip: spawnSync('ffmpeg', ['-version']).error ? 'no ffmpeg here' : false }, async () => {
	const read = parseMessage({ key: { remoteJid: ANA, id: 'G1' }, messageTimestamp: 1, message: { videoMessage: { gifPlayback: true, mimetype: 'video/mp4', width: 200, height: 120 } } });
	assert.deepEqual([read.kind, read.media.w], ['gif', 200]);
	const gif = (size) => spawnSync('ffmpeg', ['-loglevel', 'error', '-f', 'lavfi', '-i', `testsrc=size=${size}:rate=5:duration=0.4`, '-f', 'gif', 'pipe:1']).stdout;
	const sides = (input) => spawnSync('ffprobe', ['-v', 'error', '-show_entries', 'stream=codec_name,width,height', '-of', 'csv=p=0', 'pipe:0'], { input }).stdout.toString().trim();
	const mp4 = await toGif(gif('5x3'), 'image/gif');
	assert.equal(sides(mp4), 'h264,4,2', 'H.264 wants even sides');
	assert.equal(sides(await toGif(gif('1000x500'), 'image/gif')), 'h264,640,320', 'a big one is made smaller');
	assert.equal(sides(await toGif(gif('300x800'), 'image/gif')), 'h264,240,640', 'a tall one too');
	assert.equal(await toGif(mp4, 'video/mp4'), mp4);
	await assert.rejects(toGif(Buffer.from('not a gif'), 'image/gif'), /couldn't convert the GIF/);
});
