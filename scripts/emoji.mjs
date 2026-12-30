// Every emoji for WhatsApp's picker → crates/agentum/public/emoji.json, with the words that find
// each one in English and Spanish. Run it again when Unicode adds some (and raise NEWEST once
// phones show them):
//   bun scripts/emoji.mjs <folder of emojibase-data>    # npm pack emojibase-data, unpacked
// The names are Unicode's (CLDR), as emojibase-data packs them (MIT, Miles Johnson).
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const dir = process.argv[2];
if (!dir) throw new Error('usage: bun scripts/emoji.mjs <folder of emojibase-data>');
const read = (lang) => JSON.parse(readFileSync(join(dir, lang, 'data.json'), 'utf8'));
/** Newer ones still show as an empty box on many devices. */
const NEWEST = 15.1;
/** WhatsApp's sections, in its order: [name, its button, emojibase's groups]. */
const SECTIONS = [
	['Smileys & people', '😀', [0, 1]],
	['Animals & nature', '🐻', [3]],
	['Food & drink', '🍔', [4]],
	['Activity', '⚽', [6]],
	['Travel & places', '🚗', [5]],
	['Objects', '💡', [7]],
	['Symbols', '❤️', [8]],
	['Flags', '🏳️', [9]]
];

const [en, es] = [read('en'), new Map(read('es').map((e) => [e.hexcode, e]))];
const plain = (t = '') => {
	const words = t.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase().split(/[^\p{L}\p{N}]+/u);
	return [...new Set(words.filter(Boolean))];
};
/** [its name in English, in Spanish, the other words that find it]. */
const words = (e) => {
	const names = [e, es.get(e.hexcode)].map((x) => plain(x?.label));
	const others = plain([e, es.get(e.hexcode)].flatMap((x) => x?.tags ?? []).join(' '));
	return [...names, others.filter((w) => !names.flat().includes(w))].map((x) => x.join(' '));
};
const out = SECTIONS.map(([name, icon, groups]) => [
	name,
	icon,
	groups.flatMap((g) =>
		en
			.filter((e) => e.group === g && e.version <= NEWEST)
			.sort((a, b) => a.order - b.order)
			// The 1: it comes in skin tones (one tone for the whole emoji, not one for each of two people).
			.map((e) => [e.emoji, ...words(e), ...(e.skins?.some((s) => Number.isInteger(s.tone)) ? [1] : [])])
	)
]);
writeFileSync(new URL('../crates/agentum/public/emoji.json', import.meta.url), JSON.stringify(out));
console.log(out.reduce((n, s) => n + s[2].length, 0), 'emojis');
