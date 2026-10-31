// The website's few moving parts: the twin dots (a port of TwinDots in
// app/lib/src/pair_band.dart), the bar, the appearance menu and the demos.

const reduceMotion = matchMedia('(prefers-reduced-motion: reduce)');
const prefersDark = matchMedia('(prefers-color-scheme: dark)');
const root = document.documentElement;

const isDark = () =>
  root.dataset.theme ? root.dataset.theme === 'dark' : prefersDark.matches;

// ---- The twin dots ---------------------------------------------------------

// Where the dots rest in a state: the gap between them (in dot sizes) and
// each one's opacity. The same poses as the app.
const POSES = {
  connected: { gap: 0.14, phone: 1, desktop: 1 },
  searching: { gap: 1.5, phone: 1, desktop: 0.55 },
};
const PERIOD = { connected: 4200, searching: 1600 };

const easeOutBack = (t) => 1 + 2.70158 * (t - 1) ** 3 + 1.70158 * (t - 1) ** 2;
const easeInOutCubic = (t) => (t < 0.5 ? 4 * t ** 3 : 1 - (-2 * t + 2) ** 3 / 2);
const easeOut = (t) => 1 - (1 - t) ** 2;
const easeInOut = (t) => (t < 0.5 ? 2 * t * t : 1 - (-2 * t + 2) ** 2 / 2);

class Twins {
  constructor(canvas, state) {
    this.canvas = canvas;
    this.ctx = canvas.getContext('2d');
    this.state = state;
    this.pose = { ...POSES[state] };
    this.from = this.pose;
    this.changed = 0;
    this.visible = true;
    this.frame = this.frame.bind(this);
    new ResizeObserver(() => this.resize()).observe(canvas);
    new IntersectionObserver(([e]) => {
      this.visible = e.isIntersecting;
      this.kick();
    }).observe(canvas);
  }

  set(state) {
    if (state === this.state) return;
    this.from = { ...this.pose };
    this.state = state;
    this.changed = performance.now();
    this.kick();
  }

  resize() {
    const box = this.canvas.getBoundingClientRect();
    const ratio = devicePixelRatio || 1;
    this.canvas.width = Math.round(box.width * ratio);
    this.canvas.height = Math.round(box.height * ratio);
    this.ctx.setTransform(ratio, 0, 0, ratio, 0, 0);
    this.width = box.width;
    this.height = box.height;
    this.paint(performance.now());
  }

  kick() {
    if (!this.running) {
      this.running = true;
      requestAnimationFrame(this.frame);
    }
  }

  frame(now) {
    this.paint(now);
    // Only while someone can see it: no motion off screen or in a hidden tab.
    if (this.visible && !document.hidden && !reduceMotion.matches) {
      requestAnimationFrame(this.frame);
    } else {
      this.running = false;
    }
  }

  paint(now) {
    if (!this.width) return;
    const still = reduceMotion.matches;
    const target = POSES[this.state];
    const together = this.state === 'connected';
    // Gliding to the new pose; meeting overshoots a little, then settles.
    let t = still ? 1 : Math.min(1, (now - this.changed) / 900);
    t = together ? easeOutBack(t) : easeInOutCubic(t);
    const at = (a, b) => a + (b - a) * t;
    this.pose = {
      gap: at(this.from.gap, target.gap),
      phone: Math.min(1, Math.max(0, at(this.from.phone, target.phone))),
      desktop: Math.min(1, Math.max(0, at(this.from.desktop, target.desktop))),
    };
    const wave = still ? 0 : (now % PERIOD[this.state]) / PERIOD[this.state];

    const dark = isDark();
    const phone = dark ? '#6EA8FF' : '#FFFFFF';
    const desktop = '#8CE8C8';
    const ctx = this.ctx;
    const size = this.width / 4.8;
    const radius = size / 2;
    const cx = this.width / 2;
    const cy = this.height / 2;
    const swing = (1 - Math.cos(wave * 2 * Math.PI)) / 2; // 0 → 1 → 0
    let lean = 0;
    let breath = 1;
    if (together) breath = 1 + 0.06 * swing;
    else lean = size * 0.4 * easeInOut(swing);
    const half = (this.pose.gap * size) / 2 + radius;
    const left = cx - half + lean;
    const right = cx + half;

    ctx.clearRect(0, 0, this.width, this.height);
    if (together) {
      // A soft glow around the pair, breathing with it.
      const r = radius * 1.3;
      ctx.save();
      ctx.filter = `blur(${radius * 0.7}px)`;
      ctx.fillStyle = rgba(desktop, 0.1 + 0.08 * swing);
      ctx.beginPath();
      ctx.roundRect(left - r, cy - r, right - left + 2 * r, 2 * r, r);
      ctx.fill();
      ctx.restore();
    } else {
      // Rings going out from the phone, calling for the other.
      for (const start of [0, 0.5]) {
        const k = (wave + start) % 1;
        ctx.beginPath();
        ctx.arc(left, cy, radius * (1 + 1.6 * easeOut(k)), 0, 2 * Math.PI);
        ctx.lineWidth = Math.max(1, size / 30);
        ctx.strokeStyle = rgba(phone, 0.5 * (1 - k) * this.pose.phone);
        ctx.stroke();
      }
    }
    const dot = (x, color, opacity) => {
      // A soft shadow under each dot lifts it off the band.
      ctx.save();
      ctx.filter = `blur(${radius * 0.25}px)`;
      ctx.fillStyle = `rgba(0,0,0,${0.16 * opacity})`;
      ctx.beginPath();
      ctx.arc(x, cy + radius * 0.12, radius * breath, 0, 2 * Math.PI);
      ctx.fill();
      ctx.restore();
      ctx.fillStyle = rgba(color, opacity);
      ctx.beginPath();
      ctx.arc(x, cy, radius * breath, 0, 2 * Math.PI);
      ctx.fill();
    };
    dot(left, phone, this.pose.phone);
    dot(right, desktop, this.pose.desktop);
  }
}

function rgba(hex, alpha) {
  const n = parseInt(hex.slice(1), 16);
  return `rgba(${n >> 16},${(n >> 8) & 255},${n & 255},${alpha})`;
}

// The hero's dots look for each other, then meet: the page's one bold motion.
// Pressing them parts them to do it again.
const heroButton = document.getElementById('twins');
const status = document.getElementById('twins-status');
const hero = new Twins(heroButton.querySelector('canvas'), 'searching');
let meeting;
function search() {
  hero.set('searching');
  status.classList.remove('together');
  status.querySelector('.pill-text').textContent = 'Looking for your desktop…';
  clearTimeout(meeting);
  meeting = setTimeout(() => {
    hero.set('connected');
    status.classList.add('together');
    status.querySelector('.pill-text').textContent = 'Together';
  }, reduceMotion.matches ? 0 : 2400);
}
search();
heroButton.addEventListener('click', search);

const twins = [
  hero,
  ...[...document.querySelectorAll('.dots.small canvas')].map((c) => new Twins(c, 'connected')),
];
prefersDark.addEventListener('change', () => twins.forEach((t) => t.paint(performance.now())));

// ---- The bar takes the band's color once the page scrolls under it ---------

const bar = document.getElementById('bar');
const heroBand = document.querySelector('.hero');
function underBar() {
  bar.classList.toggle('under', heroBand.getBoundingClientRect().bottom < bar.offsetHeight);
}
addEventListener('scroll', underBar, { passive: true });
underBar();

// ---- Appearance: Match system, Light or Dark, like the apps ----------------

const appearance = document.getElementById('appearance');
const menu = document.getElementById('appearance-menu');
const ICON = { system: 'brightness_auto', light: 'light_mode', dark: 'dark_mode' };

function mode() {
  return root.dataset.theme || 'system';
}

function showMode() {
  const m = mode();
  appearance.querySelector('.icon').dataset.i = ICON[m];
  for (const item of menu.children) item.setAttribute('aria-checked', item.dataset.mode === m);
}

function pick(m) {
  if (m === 'system') delete root.dataset.theme;
  else root.dataset.theme = m;
  try {
    if (m === 'system') localStorage.removeItem('tawam-appearance');
    else localStorage.setItem('tawam-appearance', m);
  } catch {}
  showMode();
  for (const t of twins) t.paint(performance.now());
}

function openMenu(open) {
  menu.hidden = !open;
  appearance.setAttribute('aria-expanded', open);
  if (open) menu.querySelector('[aria-checked=true]')?.focus();
}

appearance.addEventListener('click', () => openMenu(menu.hidden));
menu.addEventListener('click', (e) => {
  const item = e.target.closest('[data-mode]');
  if (!item) return;
  pick(item.dataset.mode);
  openMenu(false);
  appearance.focus();
});
menu.addEventListener('keydown', (e) => {
  const items = [...menu.children];
  const i = items.indexOf(document.activeElement);
  if (e.key === 'ArrowDown') items[(i + 1) % items.length].focus();
  else if (e.key === 'ArrowUp') items[(i - 1 + items.length) % items.length].focus();
  else return;
  e.preventDefault();
});
addEventListener('keydown', (e) => {
  if (e.key === 'Escape' && !menu.hidden) {
    openMenu(false);
    appearance.focus();
  }
});
addEventListener('click', (e) => {
  if (!menu.hidden && !e.target.closest('.appearance')) openMenu(false);
});

showMode();

// ---- Demos: each runs its steps while it's on screen -----------------------

const wait = (ms) => new Promise((r) => setTimeout(r, ms));

function demo(id, steps, last) {
  const el = document.getElementById(id);
  if (reduceMotion.matches) {
    // No motion: each demo shows how it ends.
    el.dataset.step = last;
    el.querySelectorAll('.typed').forEach((t) => (t.textContent = t.dataset.text));
    return;
  }
  let seen = false;
  let running = false;
  new IntersectionObserver(([e]) => {
    seen = e.isIntersecting;
    if (seen && !running) loop();
  }, { threshold: 0.4 }).observe(el);
  async function loop() {
    running = true;
    while (seen) {
      for (const [step, ms] of steps) {
        if (typeof step === 'function') await step(el);
        else el.dataset.step = step;
        await wait(ms);
      }
    }
    running = false;
  }
}

demo('demo-clipboard', [['0', 900], ['1', 900], ['2', 500], ['3', 2600]], '3');
demo('demo-files', [['0', 700], ['1', 2600], ['2', 4200], ['3', 700]], '2');
demo('demo-call', [['0', 900], ['1', 700], ['2', 500], ['3', 1400], ['4', 2400]], '4');
// Music: one loop pauses for the call, the next turns it down, and so on.
demo('demo-music', [
  [(el) => {
    el.dataset.mode = el.dataset.step === undefined || el.dataset.mode === 'duck' ? 'pause' : 'duck';
    el.dataset.step = '0';
  }, 1600],
  ['1', 900], ['2', 500], ['3', 2600], ['4', 1800],
], '3');
demo('demo-reply', [
  [(el) => { el.dataset.step = '0'; el.querySelector('.typed').textContent = ''; }, 1000],
  [async (el) => {
    const typed = el.querySelector('.typed');
    for (const ch of typed.dataset.text) {
      typed.textContent += ch;
      await wait(70 + Math.random() * 60);
    }
  }, 500],
  ['2', 2600],
], '2');
