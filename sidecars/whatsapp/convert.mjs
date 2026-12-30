// Files as WhatsApp wants them (ffmpeg): a recording as a voice note, a GIF as the silent looping
// video WhatsApp calls a GIF.
import { spawn } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

/** A recording as WhatsApp's voice notes are: Ogg/Opus, mono (Ogg/Opus already goes as it is). */
export async function toVoice(buf, mime) {
	if (/ogg/i.test(mime) && /opus/i.test(mime)) return buf;
	return convert(buf, 'ogg', ['-vn', '-ac', '1', '-ar', '48000', '-c:a', 'libopus', '-b:a', '32k'], 'recording');
}

/** A GIF as mp4 (H.264 needs even sides; no sound). An mp4 goes as it is. No side over 640, and two
 * threads: a big one took 430 MB, more than the service may use (deploy/agentum-wa.service), and
 * the link went down with it. This takes about 100. */
export async function toGif(buf, mime) {
	if (/mp4/i.test(mime)) return buf;
	const size = "scale='min(640,iw)':'min(640,ih)':force_original_aspect_ratio=decrease:force_divisible_by=2";
	return convert(buf, 'mp4', ['-an', '-vf', size, '-c:v', 'libx264', '-preset', 'veryfast', '-threads', '2', '-pix_fmt', 'yuv420p', '-movflags', '+faststart'], 'GIF');
}

// Through files: an mp4 can't be written to a pipe in one piece.
async function convert(buf, ext, args, what) {
	const dir = await mkdtemp(join(tmpdir(), 'agentum-wa-'));
	try {
		const [from, to] = [join(dir, 'in'), join(dir, `out.${ext}`)];
		await writeFile(from, buf);
		await new Promise((ok, no) => {
			const ff = spawn('ffmpeg', ['-hide_banner', '-loglevel', 'error', '-i', from, ...args, to]);
			let err = '';
			ff.stderr.on('data', (d) => (err += d));
			ff.on('error', (e) => no(new Error(`ffmpeg: ${e.message}`)));
			ff.on('close', (code) => (code === 0 ? ok() : no(new Error(`ffmpeg couldn't convert the ${what}: ${err.trim().slice(0, 200)}`))));
		});
		return await readFile(to);
	} finally {
		await rm(dir, { recursive: true, force: true });
	}
}
