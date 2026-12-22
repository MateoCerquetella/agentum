// Agentum service worker: installable PWA, the app shell offline, and Notes offline.
// Notes (and the sign-in check that opens the app) go through notes-offline.js
// (plugins/floatnote/web/src/offline.js, built by build-web.sh): the phone keeps every
// note, edits wait while the hub can't be reached, and go out when it answers again.
// No other API call or page data is cached.
// v2: the shell is refreshed on every page load. v1 kept the copy from the day it
// installed, so a device that lost the hub (no VPN, untrusted cert) got a months-old
// app and its old sign-in instead of "Can't reach Agentum".
const CACHE = 'agentum-shell-v2';
// Without it (a build that didn't make it), the worker still works, Notes online only.
try { importScripts('/notes-offline.js'); } catch (e) {}
const notes = self.agentumNotesOffline;
self.addEventListener('install', (e) => { self.skipWaiting(); e.waitUntil(caches.open(CACHE).then((c) => c.add('/'))); });
self.addEventListener('activate', (e) => { e.waitUntil(caches.keys().then((ks) => Promise.all(ks.filter((k) => k !== CACHE).map((k) => caches.delete(k)))).then(() => self.clients.claim())); });

// The page just loaded becomes the offline copy, and assets of older builds go. The
// build's assets and fonts are all kept (fetched now if missing), so the app opens
// offline even before a page used them: the note editor, which the Notes panel script
// loads on demand, and the theme's fonts too.
async function keepShell(r) {
  const c = await caches.open(CACHE);
  const html = await r.clone().text();
  await c.put('/', r);
  const live = new Set(html.match(/\/assets\/[^"'\s)]+/g) || []);
  for (const p of [...live].filter((p) => /\/floatnote-panel-[^/]+\.js$/.test(p))) {
    const panel = (await c.match(p)) || (await fetch(p).catch(() => null));
    if (!panel || !panel.ok) continue;
    await c.put(p, panel.clone());
    for (const m of (await panel.text()).match(/(?:\.\/|\/assets\/)floatnote-[\w-]+\.(?:js|css)/g) || []) live.add('/assets/' + m.replace(/^\.\/|^\/assets\//, ''));
  }
  for (const p of [...live].filter((p) => p.endsWith('.css'))) {
    const got = (await c.match(p)) || (await fetch(p).catch(() => null));
    if (!got || !got.ok) continue;
    if (!(await c.match(p))) await c.put(p, got.clone());
    const css = await got.text();
    const font = /url\(\s*["']?(\/[^"')]+?\.woff2)/g;
    for (let m; (m = font.exec(css));) live.add(m[1]);
  }
  for (const req of await c.keys()) {
    const p = new URL(req.url).pathname;
    if (p.startsWith('/assets/') && !live.has(p)) await c.delete(req);
  }
  for (const p of live) {
    if (await c.match(p)) continue;
    const got = await fetch(p).catch(() => null);
    if (got && got.ok) await c.put(p, got);
  }
}

// The shell when the hub doesn't answer in time: a phone on mobile data with the VPN off
// can wait a minute for a hub address that never answers.
function shellOrNetwork(e, got) {
  const timeout = new Promise((resolve) => setTimeout(resolve, self.navigator.onLine === false ? 0 : 6000));
  return Promise.race([got.then(([r]) => r), timeout.then(() => caches.match('/'))])
    .then((r) => r || got.then(([r]) => r))
    .catch(() => caches.match('/'));
}

self.addEventListener('fetch', (e) => {
  const u = new URL(e.request.url);
  if (notes && u.origin === location.origin && notes.handles(e.request.method, u.pathname)) {
    e.respondWith(notes.respond(e.request, (p) => e.waitUntil(p)));
    return;
  }
  if (e.request.method !== 'GET' || u.origin !== location.origin || u.pathname.startsWith('/api/')) return;
  if (u.pathname.startsWith('/assets/') || u.pathname.startsWith('/fonts/') || u.pathname === '/JetBrainsMono-Regular.woff2') {
    e.respondWith(caches.open(CACHE).then(async (c) => (await c.match(e.request)) || fetch(e.request).then((r) => { if (r.ok) c.put(e.request, r.clone()); return r; })));
    return;
  }
  if (e.request.mode === 'navigate') {
    const got = fetch(e.request).then((r) => [r, r.ok && (r.headers.get('content-type') || '').startsWith('text/html') ? r.clone() : null]);
    e.respondWith(shellOrNetwork(e, got));
    e.waitUntil(got.then(([, copy]) => copy && keepShell(copy)).catch(() => {}));
  }
});

// A page saw the network come back (send the edits now), or just opened (say how Notes stands).
self.addEventListener('message', (e) => {
  if (!notes || !e.data) return;
  if (e.data.type === 'agentum:notes-wake') e.waitUntil(notes.wake());
  if (e.data.type === 'agentum:notes-state') e.waitUntil(notes.state());
});

// Web Push (mail, brief, plan, leave-by). Every push shows a notification:
// Safari revokes subscriptions that push silently.
self.addEventListener('push', (e) => {
  let m = {};
  try { m = e.data ? e.data.json() : {}; } catch { m = { body: e.data && e.data.text() }; }
  e.waitUntil(self.registration.showNotification(m.title || 'Agentum', {
    body: m.body || '', tag: m.tag || 'agentum', renotify: true, icon: '/icon-192.png', badge: '/badge-96.png', data: { url: m.url || '/' },
  }));
});

// A tap opens its page: in an open Agentum window if there is one.
self.addEventListener('notificationclick', (e) => {
  e.notification.close();
  const url = new URL((e.notification.data && e.notification.data.url) || '/', self.location.origin);
  if (url.origin !== self.location.origin) return;
  e.waitUntil((async () => {
    const wins = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    const win = wins.find((w) => new URL(w.url).origin === url.origin);
    if (win) { win.postMessage({ type: 'agentum:open', url: url.href }); return win.focus(); }
    return self.clients.openWindow(url.href);
  })());
});
