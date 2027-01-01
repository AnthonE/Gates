// The demo in a real browser (Playwright's Chromium, WebGL2):
//   node demo/check.mjs shots [dir]   one picture of every effect
//   node demo/check.mjs gaps          a steady hum through each audio path
//                                     while every frame is late, and how much
//                                     of it was silence
// Build the page first: demo/build_web.sh
import { createServer } from 'node:http';
import { readFile, mkdir } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { extname, join } from 'node:path';

const { chromium } = createRequire(import.meta.url)('playwright');
const root = new URL('../target/web/', import.meta.url).pathname;
const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.wasm': 'application/wasm' };
const server = createServer(async (q, r) => {
  let path = new URL(q.url, 'http://x').pathname;
  if (path === '/') path = '/index.html';
  try {
    const body = await readFile(join(root, path));
    r.writeHead(200, { 'content-type': TYPES[extname(path)] ?? 'application/octet-stream' });
    r.end(body);
  } catch { r.writeHead(404).end(); }
}).listen(0);
const base = `http://127.0.0.1:${server.address().port}/`;

// Every sound sent to the speakers also goes to a counter on the audio
// thread: how many 128-frame blocks came, and how many were pure silence.
const TAP = () => {
  const src = `registerProcessor('tap', class extends AudioWorkletProcessor {
    constructor() { super(); this.n = 0; this.quiet = 0; this.run = 0; this.worst = 0; this.on = false;
      this.port.onmessage = () => { this.n = this.quiet = this.run = this.worst = 0; }; }
    process([i]) {
      let top = 0;
      for (const c of i) for (const s of c) top = Math.max(top, Math.abs(s));
      if (top > 1e-5) { this.on = true; this.run = 0; }
      else if (this.on) { this.quiet++; this.worst = Math.max(this.worst, ++this.run); }
      if (this.on && ++this.n % 100 === 0) this.port.postMessage({ n: this.n, quiet: this.quiet, worst: this.worst });
      return true;
    } });`;
  window.taps = [];
  const Real = window.AudioContext;
  const connect = AudioNode.prototype.connect;
  window.AudioContext = class extends Real {
    constructor(...a) {
      super(...a);
      const t = { early: [], node: null, said: null };
      this.tap = t;
      window.taps.push(t);
      this.audioWorklet.addModule(URL.createObjectURL(new Blob([src], { type: 'text/javascript' }))).then(() => {
        t.node = new AudioWorkletNode(this, 'tap', { numberOfOutputs: 0 });
        t.node.port.onmessage = (e) => { t.said = { ...e.data, rate: this.sampleRate }; };
        for (const n of t.early.splice(0)) connect.call(n, t.node);
      });
    }
  };
  AudioNode.prototype.connect = function (to, ...rest) {
    const t = this.context.tap;
    if (t && to === this.context.destination) t.node ? connect.call(this, t.node) : t.early.push(this);
    return connect.call(this, to, ...rest);
  };
};

const browser = await chromium.launch();
async function open(query, size, tap) {
  const page = await browser.newPage({ viewport: size });
  page.on('console', (m) => { if (['error', 'warning'].includes(m.type()) && !/GPU stall|GL Driver/.test(m.text())) console.log(`  [${m.type()}] ${m.text().slice(0, 300)}`); });
  page.on('pageerror', (e) => { if (!String(e).includes('control flow')) { console.log('  [page]', String(e).slice(0, 300)); process.exitCode = 1; } });
  if (tap) await page.addInitScript(TAP);
  await page.goto(base + query);
  await page.waitForSelector('canvas[width]');
  await page.waitForTimeout(4000);
  return page;
}

async function gaps(query) {
  const page = await open(query, { width: 320, height: 200 }, true);
  await page.mouse.click(160, 120);
  await page.waitForTimeout(3000);
  await page.evaluate(() => { for (const t of window.taps) t.node?.port.postMessage(0); });
  const frames = page.evaluate(() => new Promise((done) => {
    let n = 0; const t0 = performance.now();
    const f = () => { n++; performance.now() - t0 > 8000 ? done((performance.now() - t0) / n) : requestAnimationFrame(f); };
    requestAnimationFrame(f);
  }));
  const ms = await frames;
  const heard = (await page.evaluate(() => window.taps.map((t) => t.said))).filter(Boolean);
  await page.close();
  return heard.map((t) => ({ frame_ms: +ms.toFixed(0), heard_s: +((t.n * 128) / t.rate).toFixed(1), silent_pct: +((100 * t.quiet) / t.n).toFixed(1), worst_gap_ms: +((t.worst * 128000) / t.rate).toFixed(0) }));
}

const [what = 'shots', dir = new URL('../target/shots', import.meta.url).pathname] = process.argv.slice(2);
if (what === 'gaps') {
  const only = process.argv[3];
  for (const stall of only ? [+only] : [0, 60, 150]) {
    for (const [name, q] of [['bevy_audio', '&bevy_audio=1'], ['bevy_worklet_audio', '']]) {
      console.log(`${stall} ms stall`, name.padEnd(19), JSON.stringify(await gaps(`?stall=${stall}${q}`)));
    }
  }
} else {
  await mkdir(dir, { recursive: true });
  // Slow motion: a software GPU draws a few frames a second, and a muzzle
  // flash lives for a twentieth of one.
  const page = await open('?speed=0.1', { width: 800, height: 500 });
  const names = ['Sparks', 'Dust', 'Plume', 'Muzzle', 'Explosion', 'Splash', 'Blood', 'Leaves', 'Pickup', 'Magic', 'Fire', 'Smoke'];
  const keys = [...'1234567890', 'Minus', 'Equal'];
  for (const [i, n] of names.entries()) {
    await page.keyboard.press(keys[i]);
    await page.waitForTimeout(250);
    await page.mouse.move(400, 320);
    await page.mouse.click(400, 320, { delay: 60 });
    for (const when of ['a', 'b']) {
      await page.waitForTimeout(300);
      await page.screenshot({ path: join(dir, `${n}-${when}.png`) });
    }
    await page.waitForTimeout(2200);
  }
  console.log(`${names.length} pictures in ${dir}`);
}
await browser.close();
server.close();
