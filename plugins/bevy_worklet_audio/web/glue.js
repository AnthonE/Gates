// The page's half of bevy_worklet_audio: the audio context, the worklet and
// what is handed to it. The mixing is on the audio thread (processor.js), so
// a slow frame on this one doesn't break the sound up.

const RATE = 48000; // mixer.rs's RATE
// Frames' commands kept while the worklet starts. More than this and it is
// never going to.
const WAITING = 7200;
// A one-shot asked for just after a click waits this long for the context
// that click starts. Older than this it is stale, and dropped.
const HOLD_MS = 1000;
// What a browser counts as a gesture: any one may start the sound.
const GESTURES = ['pointerdown', 'pointerup', 'mousedown', 'touchend', 'keydown', 'click'];

// mixer.rs's `encode`: a command is its tag, then this many bytes.
const T_PLAY = 1;
const PLACE = 16;
const AFTER_TAG = { 1: 2 + PLACE + 4, 2: 1 + 2 + PLACE, 3: 1 + PLACE, 4: 1, 5: 4 };

let ctx = null;
let node = null;
let failed = false;
let gestured = -Infinity;
const clips = [];
const waiting = [];
const held = [];
const st = { decoded: 0, undecodable: 0, unheard: 0, mixer: null };

const isRunning = () => ctx !== null && ctx.state === 'running';

function fail(what, e) {
  failed = true;
  clips.length = waiting.length = held.length = 0;
  console.warn(`bevy_worklet_audio: no sound: ${what}${e ? `: ${e.message ?? e}` : ''}`);
}

// What lasts (a loop, the volume), then the one-shots, then how many of those.
function sieve(bytes) {
  const lasting = [];
  const shots = [];
  let n = 0;
  for (let i = 0; i < bytes.length;) {
    const end = i + 1 + AFTER_TAG[bytes[i]];
    if (!(end <= bytes.length)) break;
    const shot = bytes[i] === T_PLAY;
    for (; i < end; i++) (shot ? shots : lasting).push(bytes[i]);
    if (shot) n++;
  }
  return [Uint8Array.from(lasting), Uint8Array.from(shots), n];
}

function flushHeld() {
  if (!node || !isRunning()) return;
  const now = performance.now();
  for (const [at, bytes, n] of held.splice(0)) {
    if (now - at <= HOLD_MS) node.port.postMessage({ kind: 'cmds', bytes }, [bytes.buffer]);
    else st.unheard += n;
  }
}

function wake() {
  gestured = performance.now();
  if (ctx.state !== 'running' && ctx.state !== 'closed') ctx.resume().catch(() => {});
}

export function start(processor, wasm) {
  if (ctx || failed) return;
  // Ours to keep: the wasm this came from may move its memory.
  const bytes = wasm.slice().buffer;
  try {
    ctx = new AudioContext({ sampleRate: RATE, latencyHint: 'interactive' });
  } catch {
    try { ctx = new AudioContext(); } catch (e) { return fail('no Web Audio in this browser', e); }
  }
  if (!ctx.audioWorklet) return fail('no AudioWorklet here (the page must be on https or localhost)');
  for (const g of GESTURES) addEventListener(g, wake, { capture: true });
  addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible' && gestured > 0 && !isRunning()) ctx.resume().catch(() => {});
  });
  ctx.addEventListener('statechange', flushHeld);
  (async () => {
    const url = URL.createObjectURL(new Blob([processor], { type: 'text/javascript' }));
    try { await ctx.audioWorklet.addModule(url); } finally { URL.revokeObjectURL(url); }
    const made = new AudioWorkletNode(ctx, 'bevy-worklet-audio', { numberOfInputs: 0, outputChannelCount: [2] });
    made.onprocessorerror = (e) => fail('the mixer stopped', e);
    made.port.onmessage = ({ data: m }) => {
      if (m.kind === 'stats') st.mixer = m.s;
      else if (m.fatal) fail('the mixer did not start', m.why);
      else console.warn('bevy_worklet_audio:', m.why);
    };
    made.port.postMessage({ kind: 'init', bytes }, [bytes]);
    made.connect(ctx.destination);
    node = made;
    for (const [m, t] of clips.splice(0)) node.port.postMessage(m, t);
    for (const [m, t] of waiting.splice(0)) node.port.postMessage(m, t);
    flushHeld();
  })().catch((e) => fail('the mixer did not start', e));
}

/** Decode a whole sound file, off this thread, into the mixer as clip `id`. */
export function install(id, name, file) {
  if (!ctx || failed) return;
  ctx.decodeAudioData(file.slice().buffer).then((buf) => {
    if (failed) return;
    const pcm = new Float32Array(buf.length);
    for (let c = 0; c < buf.numberOfChannels; c++) {
      const ch = buf.getChannelData(c);
      for (let i = 0; i < pcm.length; i++) pcm[i] += ch[i] / buf.numberOfChannels;
    }
    const m = { kind: 'install', id, rate: buf.sampleRate, pcm };
    if (node) node.port.postMessage(m, [pcm.buffer]);
    else clips.push([m, [pcm.buffer]]);
    st.decoded++;
  }, () => {
    st.undecodable++;
    console.warn(`bevy_worklet_audio: this browser can't decode ${name}`);
  });
}

/** A frame's commands. A browser holds the sound until the first click: what
 * lasts waits for it, and one-shots are dropped, or every one since the page
 * loaded would go off at once. */
export function send(view) {
  if (!ctx || failed) return;
  let bytes = view.slice();
  if (!node || !isRunning()) {
    const [lasting, shots, n] = sieve(bytes);
    if (n && performance.now() - gestured < HOLD_MS) held.push([performance.now(), shots, n]);
    else st.unheard += n;
    if (!lasting.length) return;
    bytes = lasting;
  }
  const m = { kind: 'cmds', bytes };
  if (node) return node.port.postMessage(m, [bytes.buffer]);
  waiting.push([m, [bytes.buffer]]);
  if (waiting.length > WAITING) fail('the mixer did not start');
}

export function running() {
  return !failed && node !== null && isRunning();
}

/** For tests and a debug overlay: what was decoded and dropped, and the
 * mixer's own count (mixer.rs's `Stats`, in order). */
export function stats() {
  return { ...st, state: failed ? 'failed' : ctx?.state ?? 'none' };
}
