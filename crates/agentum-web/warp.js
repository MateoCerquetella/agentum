// The loading screen: an ASCII warp through the stars, in the look's colours, from the first paint
// until the page is drawn. It leaves with a surge and an ASCII shockwave that rolls the app in; a
// click or a key ends it at once. Reduced motion, or signed out: none, just what's under it.
//
// One file, twice: index.html runs it on the page, and it runs itself again as a worker that draws
// on an OffscreenCanvas, so the stars keep moving while the app starts (on the page without one).
// It came from the old CERQ app (web/src/warp), and was lost in the move to Rust: only its CSS came.
(function () {
  'use strict';
  const BURST_MS = 420; // the shockwave's run from the centre to the corners
  const MIN_MS = 700; // less than this is a flash
  const REST_MS = 900; // how long after the app is up it waits for the page's data (skeletons take over)
  const MAX_MS = 15000; // the app never came up: show what's under it

  // ---------------------------------------------------------------- the drawing
  const ASPECT = 0.6;
  const TINT = ['h', 'h', 'h', 'h', 'p', 'p', 'g', 'w'];
  const WAVE = ['.', ':', '+', '*', '#', '@']; // the shockwave's front, outer edge first

  /** palette: [key, colour] pairs. f faint trail, b base, p primary, g positive, w warm, h highlight. */
  function startWarp(canvas, o) {
    const ctx = canvas.getContext('2d');
    let W = 0, H = 0, dpr = 1, FS = 13, CW = 0, cols = 0, rows = 0, cx = 0, cy = 0, R = 0;
    function size(w, h, ratio) {
      W = w; H = h; dpr = Math.min(2, ratio || 1);
      FS = W < 600 ? 10 : 13; CW = FS * ASPECT;
      canvas.width = Math.round(W * dpr); canvas.height = Math.round(H * dpr);
      cols = Math.max(40, Math.floor(W / CW)); rows = Math.max(20, Math.floor(H / FS));
      cx = (cols - 1) / 2; cy = (rows - 1) / 2; R = rows * 0.5;
    }
    size(o.width, o.height, o.dpr);

    let seed = 4242;
    const rnd = () => { seed = (seed * 16807) % 2147483647; return seed / 2147483647; };
    function spawn(s, fresh) {
      const a = rnd() * 6.2832, d = 0.06 + Math.pow(rnd(), 0.7) * 1.3;
      s.x = Math.cos(a) * d; s.y = Math.sin(a) * d;
      s.z = fresh ? 0.15 + rnd() * 0.85 : 1;
      s.c = TINT[(rnd() * TINT.length) | 0];
      return s;
    }
    const stars = Array.from({ length: o.stars }, () => spawn({}, true));
    const dirChar = (dx, dy) => {
      const deg = ((Math.atan2(dy, dx * ASPECT) * 180) / Math.PI + 360) % 180;
      return deg < 22.5 || deg >= 157.5 ? '-' : deg < 67.5 ? '\\' : deg < 112.5 ? '|' : '/';
    };

    let chars = [], cls = [], drawn = 0, last = 0, t0 = 0, boost = 0, running = true, timer = 0;
    let burstAsked = false, burstT = 0;

    function frame(t) {
      if (!running) return;
      timer = requestAnimationFrame(frame);
      if (t - drawn < 33) return; // ~30 fps
      drawn = t;
      if (!t0) t0 = t;
      const dt = Math.min(50, t - (last || t)); last = t;
      const ramp = Math.min(1, (t - t0) / 1500), ease = ramp * ramp * (3 - 2 * ramp); // a drift into warp
      const v = (0.00012 + 0.00095 * ease) * (1 + boost);
      const n = cols * rows;
      if (chars.length !== n) { chars = new Array(n); cls = new Array(n); }
      chars.fill(' '); cls.fill('a');
      for (const st of stars) {
        const zPrev = st.z;
        st.z -= v * dt;
        if (st.z <= 0.02) { spawn(st, false); continue; }
        const zTail = Math.min(1, zPrev + v * dt * (1.5 + 5 * ease));
        const hx = cx + ((st.x / st.z) * R) / ASPECT, hy = cy + (st.y / st.z) * R;
        const tx = cx + ((st.x / zTail) * R) / ASPECT, ty = cy + (st.y / zTail) * R;
        if (hx < -2 || hy < -2 || hx > cols + 1 || hy > rows + 1) { spawn(st, false); continue; }
        const near = 1 - st.z;
        const steps = Math.max(1, Math.round(Math.max(Math.abs(hx - tx), Math.abs(hy - ty))));
        const ch = dirChar(hx - tx, hy - ty);
        for (let j = 0; j <= steps; j++) {
          const f = j / steps, x = Math.round(tx + (hx - tx) * f), y = Math.round(ty + (hy - ty) * f);
          if (x < 0 || y < 0 || x >= cols || y >= rows) continue;
          const i = y * cols + x;
          if (j === steps) {
            chars[i] = near > 0.8 ? '@' : near > 0.55 ? '*' : near > 0.3 ? '+' : '·';
            cls[i] = near > 0.35 ? st.c : 'b';
          } else if (cls[i] === 'a') { // trails never cover a brighter star
            chars[i] = ease < 0.25 ? '·' : ch;
            cls[i] = f > 0.55 && near > 0.4 ? (st.c === 'h' ? 'b' : st.c) : 'f';
          }
        }
      }
      let inside = null;
      if (burstAsked) { // the exit: an uneven ring of characters, the app coming in behind it
        if (!burstT) burstT = t;
        const bp = Math.min(1, (t - burstT) / BURST_MS), be = bp < 0.5 ? 4 * bp * bp * bp : 1 - Math.pow(-2 * bp + 2, 3) / 2;
        const rad = be * (Math.hypot((cols * ASPECT) / 2, rows / 2) + 6), BAND = 4.5;
        inside = new Uint8Array(n);
        for (let y = 0; y < rows; y++) for (let x = 0; x < cols; x++) {
          const dx = (x - cx) * ASPECT, dy = y - cy, a = Math.atan2(dy, dx);
          const edge = rad + Math.sin(a * 5 + t * 0.004) * 1.3 + Math.sin(a * 11 - t * 0.007) * 0.8 + (((x * 73856093) ^ (y * 19349663)) % 7) * 0.12;
          const dd = edge - Math.hypot(dx, dy), k = y * cols + x;
          if (dd > BAND) { inside[k] = 1; chars[k] = ' '; }
          else if (dd > 0) {
            const wi = Math.min(WAVE.length - 1, Math.floor((dd / BAND) * WAVE.length));
            chars[k] = WAVE[wi]; cls[k] = wi >= 4 ? 'h' : wi >= 2 ? 'p' : 'b';
          }
        }
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      const glow = ctx.createRadialGradient(W / 2, H / 2, 0, W / 2, H / 2, Math.hypot(W, H) * 0.39);
      glow.addColorStop(0, o.glow); glow.addColorStop(1, o.bg);
      ctx.fillStyle = glow;
      ctx.fillRect(0, 0, W, H);
      ctx.font = FS + 'px "JetBrains Mono", ui-monospace, monospace';
      ctx.textBaseline = 'top';
      const ox = (W - cols * CW) / 2, oy = (H - rows * FS) / 2;
      if (inside) { // a hole in the sky, one rect per run of cells: the app shows through it
        for (let r = 0; r < rows; r++) {
          for (let c = 0, start = -1; c <= cols; c++) {
            const isIn = c < cols && inside[r * cols + c];
            if (isIn && start < 0) start = c;
            if (!isIn && start >= 0) {
              const l = start === 0 ? 0 : ox + start * CW, e = c === cols ? W : ox + c * CW;
              const y0 = r === 0 ? 0 : oy + r * FS, y1 = r === rows - 1 ? H : oy + (r + 1) * FS;
              ctx.clearRect(l - 0.5, y0 - 0.5, e - l + 1, y1 - y0 + 1);
              start = -1;
            }
          }
        }
      }
      for (const [key, colour] of o.palette) {
        ctx.fillStyle = colour;
        for (let q = 0; q < n; q++) {
          if (cls[q] === key && chars[q] !== ' ') ctx.fillText(chars[q], ox + (q % cols) * CW, oy + ((q / cols) | 0) * FS);
        }
      }
    }
    timer = requestAnimationFrame(frame);
    return {
      size,
      punch: () => { boost = 1.6; },
      burst: () => { burstAsked = true; },
      stop: () => { running = false; cancelAnimationFrame(timer); },
    };
  }

  // ---------------------------------------------------------------- in the worker
  if (typeof document === 'undefined') {
    try { // the page's font, if the worker can load it (else the system's monospace)
      const face = new FontFace('JetBrains Mono', 'url(/JetBrainsMono-Regular.woff2)');
      self.fonts.add(face); face.load().catch(() => {});
    } catch (e) {}
    let w = null;
    self.onmessage = ({ data: d }) => {
      if (d.type === 'init') w = startWarp(d.canvas, d.opts);
      else if (w) { w[d.type](...(d.args || [])); if (d.type === 'stop') self.close(); }
    };
    return;
  }

  // ---------------------------------------------------------------- on the page
  const src = document.currentScript && document.currentScript.src;
  let on = false;
  try { on = !!localStorage.getItem('agentum.in'); } catch (e) {}
  // The quick note opens to type in at once.
  if (!on || matchMedia('(prefers-reduced-motion: reduce)').matches || /[?&]quick=1/.test(location.search)) return;

  const box = document.createElement('div');
  box.className = 'agentum-warp';
  box.setAttribute('aria-hidden', 'true');
  box.innerHTML = '<canvas></canvas><div class="word">agentum</div>';
  document.body.appendChild(box);

  // The look's colours, as the canvas can take them (tokens can be oklch() or color-mix()).
  const probe = document.createElement('i');
  box.appendChild(probe);
  const colour = (c) => { probe.style.color = ''; probe.style.color = c; return getComputedStyle(probe).color; };
  const mix = (a, b, k) => colour(`color-mix(in srgb, var(--${a}) ${k}%, var(--${b}))`);
  const opts = {
    bg: colour('var(--bg)'), glow: mix('primary', 'bg', 16),
    palette: [['f', mix('subdue', 'bg', 75)], ['b', colour('var(--base)')], ['p', colour('var(--primary)')], ['g', colour('var(--positive)')], ['w', mix('hi', 'warm', 60)], ['h', colour('var(--hi)')]],
    stars: innerWidth < 600 ? 170 : 320,
    width: innerWidth, height: innerHeight, dpr: devicePixelRatio || 1,
  };
  probe.remove();

  const canvas = box.firstChild;
  let warp;
  try {
    const worker = new Worker(src);
    const off = canvas.transferControlToOffscreen();
    worker.postMessage({ type: 'init', canvas: off, opts }, [off]);
    const send = (type) => (...args) => worker.postMessage({ type, args });
    warp = { size: send('size'), punch: send('punch'), burst: send('burst'), stop: send('stop') };
  } catch (e) {
    warp = startWarp(canvas, opts);
  }
  const resized = () => warp.size(innerWidth, innerHeight, devicePixelRatio || 1);
  addEventListener('resize', resized);

  // app.rs takes #boot away once it knows who you are; then the page has REST_MS to get its data.
  const t0 = performance.now();
  let up = 0, gone = false, poll = 0;
  const waiting = () => [...document.querySelectorAll('#root .main .sk, #root .main .sk-nums')].some((e) => e.getClientRects().length);
  function look() {
    const t = performance.now();
    if (!up && !document.getElementById('boot') && document.getElementById('root').childElementCount) up = t;
    // Two frames after it's up at least: the page has asked for its data by then.
    const ready = up && t - up > 60 && (t - up > REST_MS || !waiting());
    if ((ready && t - t0 >= MIN_MS) || t - t0 > MAX_MS) leave();
    else poll = setTimeout(look, 50);
  }
  function leave() {
    if (gone) return;
    gone = true;
    clearTimeout(poll);
    removeEventListener('keydown', leave, true);
    warp.punch();
    warp.burst();
    box.classList.add('bursting');
    setTimeout(() => box.classList.add('out'), BURST_MS - 60);
    setTimeout(() => { removeEventListener('resize', resized); warp.stop(); box.remove(); }, BURST_MS + 260);
  }
  box.addEventListener('pointerdown', leave);
  addEventListener('keydown', leave, true);
  look();
})();
