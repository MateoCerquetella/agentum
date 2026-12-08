// The person must never show as online because Agentum is linked: the socket never announces
// presence. (Read statically: index.mjs connects on import.)
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const src = readFileSync(new URL('./index.mjs', import.meta.url), 'utf8');

test('the socket never marks the person online', () => {
	assert.match(src, /markOnlineOnConnect:\s*false/);
	assert.doesNotMatch(src, /sendPresenceUpdate\(\s*['"]available/);
});
