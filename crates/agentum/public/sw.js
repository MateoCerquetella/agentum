// Agentum service worker: installable PWA, offline fallback for the app shell
// only. API calls and pages' data are never cached.
// v2: the shell is refreshed on every page load. v1 kept the copy from the day it
// installed, so a device that lost the hub (no VPN, untrusted cert) got a months-old
// app and its old sign-in instead of "Can't reach Agentum".
const CACHE = 'agentum-shell-v2';
self.addEventListener('install', (e) => { self.skipWaiting(); e.waitUntil(caches.open(CACHE).then((c) => c.add('/'))); });
self.addEventListener('activate', (e) => { e.waitUntil(caches.keys().then((ks) => Promise.all(ks.filter((k) => k !== CACHE).map((k) => caches.delete(k)))).then(() => self.clients.claim())); });

// The page just loaded becomes the offline copy, and assets of older builds go.
async function keepShell(r) {
  const c = await caches.open(CACHE);
  const html = await r.clone().text();
  await c.put('/', r);
  const live = new Set(html.match(/\/assets\/[^"'\s)]+/g) || []);
  for (const req of await c.keys()) {
    const p = new URL(req.url).pathname;
    if (p.startsWith('/assets/') && !live.has(p)) await c.delete(req);
  }
}

self.addEventListener('fetch', (e) => {
  const u = new URL(e.request.url);
  if (e.request.method !== 'GET' || u.origin !== location.origin || u.pathname.startsWith('/api/')) return;
  if (u.pathname.startsWith('/assets/')) {
    e.respondWith(caches.open(CACHE).then(async (c) => (await c.match(e.request)) || fetch(e.request).then((r) => { if (r.ok) c.put(e.request, r.clone()); return r; })));
    return;
  }
  if (e.request.mode === 'navigate') {
    const got = fetch(e.request).then((r) => [r, r.ok && (r.headers.get('content-type') || '').startsWith('text/html') ? r.clone() : null]);
    e.respondWith(got.then(([r]) => r).catch(() => caches.match('/')));
    e.waitUntil(got.then(([, copy]) => copy && keepShell(copy)).catch(() => {}));
  }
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
