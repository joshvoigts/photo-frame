'use strict';

// ---------------------------------------------------------------
// Photo frame client.
//
// The server decodes, scales and letterboxes each photo, then sends the
// finished RGBA pixels over the websocket. Nothing here ever downloads a
// photo file: the page only holds the handful of frames the server has
// sent, so a library of thousands of photos costs a few megabytes.
//
// The server also owns the slideshow: it decides which photo is up, how
// long a swipe holds it, and sends the next frame before it is needed.
// ---------------------------------------------------------------

const canvas = document.querySelector('#photo');
const g = canvas.getContext('2d', { alpha: false });
const DPR = window.devicePixelRatio || 1;

// Frames kept in memory either side of the current photo, matching the
// server's prefetch window so a swipe paints immediately.
const KEEP = 2;

// Horizontal travel, in CSS pixels, that counts as a page.
const SWIPE = 40;

// How long to wait for the current frame before asking for it again.
const SYNC_AFTER = 2000;

// Frame header: index, width, height, little endian.
const HEADER = 8;

let view = { index: 0, total: 0, paused: false };
let loaded = false; // true once the server has said what it has
let cache = new Map(); // photo index -> canvas holding its pixels
let shown = -1; // index painted right now
let socket = null;
let syncTimer = 0;

// ---------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------

function resize() {
  const width = Math.max(1, Math.round(window.innerWidth * DPR));
  const height = Math.max(1, Math.round(window.innerHeight * DPR));
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
  }
  paint();
}

function paint() {
  const width = canvas.width;
  const height = canvas.height;
  g.fillStyle = '#000000';
  g.fillRect(0, 0, width, height);
  const frame = cache.get(shown);
  if (!frame) {
    if (loaded && view.total === 0) hint('No photos');
    return;
  }
  // One uniform scale, centred: the frame keeps the shape the server
  // gave it, so nothing is ever stretched.
  const scale = Math.min(width / frame.width, height / frame.height);
  const w = frame.width * scale;
  const h = frame.height * scale;
  g.drawImage(frame, (width - w) / 2, (height - h) / 2, w, h);
}

function hint(text) {
  g.fillStyle = '#555555';
  g.font = Math.round(canvas.height / 26) + 'px system-ui, sans-serif';
  g.textAlign = 'center';
  g.textBaseline = 'middle';
  g.fillText(text, canvas.width / 2, canvas.height / 2);
}

// ---------------------------------------------------------------
// Frames
// ---------------------------------------------------------------

function onFrame(buffer) {
  if (buffer.byteLength < HEADER) return;
  const head = new DataView(buffer);
  const index = head.getUint32(0, true);
  const width = head.getUint16(4, true);
  const height = head.getUint16(6, true);
  const bytes = width * height * 4;
  if (width === 0 || height === 0) return;
  if (buffer.byteLength < HEADER + bytes) return;

  // Land the pixels in an offscreen canvas once, then blit that canvas
  // every time we draw: cheap on old hardware, unlike decoding per paint.
  const pixels = new Uint8ClampedArray(buffer, HEADER, bytes);
  const off = document.createElement('canvas');
  off.width = width;
  off.height = height;
  off.getContext('2d').putImageData(
    new ImageData(pixels, width, height), 0, 0);
  cache.set(index, off);
  trim();
  if (index === view.index) {
    shown = index;
    paint();
  }
}

function distance(a, b) {
  const total = Math.max(1, view.total);
  const d = Math.abs(a - b) % total;
  return Math.min(d, total - d);
}

// Drops frames far from the current photo. The one on screen and the one
// the server says is current always stay.
function trim() {
  for (const index of cache.keys()) {
    if (index === view.index || index === shown) continue;
    if (distance(index, view.index) > KEEP) cache.delete(index);
  }
}

// ---------------------------------------------------------------
// Server messages
// ---------------------------------------------------------------

function onState(state) {
  view = state;
  loaded = true;
  trim();
  if (cache.has(view.index)) {
    shown = view.index;
    paint();
  } else {
    scheduleSync();
  }
}

// The server normally pushes the current frame unprompted. If it never
// arrives (a reconnect, an evicted frame, a dropped message) ask for it.
function scheduleSync() {
  if (syncTimer) return;
  syncTimer = setTimeout(() => {
    syncTimer = 0;
    if (!cache.has(view.index)) send({ type: 'sync' });
  }, SYNC_AFTER);
}

function onMessage(text) {
  let msg;
  try {
    msg = JSON.parse(text);
  } catch (err) {
    return;
  }
  if (msg.type === 'welcome' || msg.type === 'state') onState(msg.state);
}

// ---------------------------------------------------------------
// Connection
// ---------------------------------------------------------------

function connect() {
  const scheme = location.protocol === 'https:' ? 'wss://' : 'ws://';
  socket = new WebSocket(scheme + location.host + '/ws');
  socket.binaryType = 'arraybuffer';
  socket.onmessage = (event) => {
    if (typeof event.data === 'string') onMessage(event.data);
    else onFrame(event.data);
  };
  socket.onclose = () => {
    socket = null;
    // A frame on a wall runs for months: reconnect without being asked.
    setTimeout(connect, 1000);
  };
}

function send(msg) {
  if (socket && socket.readyState === WebSocket.OPEN) {
    socket.send(JSON.stringify(msg));
  }
}

// ---------------------------------------------------------------
// Paging
// ---------------------------------------------------------------

// A swipe left pulls the next photo in, like a photo roll. The server
// moves and holds the slideshow, so paging is one message either way.
function page(delta) {
  send({ type: 'step', delta });
}

let touch = null;

function onTouchStart(event) {
  if (event.touches.length !== 1) {
    touch = null;
    return;
  }
  const first = event.touches[0];
  touch = { x: first.clientX, y: first.clientY };
}

function onTouchEnd(event) {
  if (!touch) return;
  const last = event.changedTouches[0];
  const dx = last.clientX - touch.x;
  const dy = last.clientY - touch.y;
  touch = null;
  // Taps and mostly-vertical drags are not pages.
  if (Math.abs(dx) < SWIPE) return;
  if (Math.abs(dx) < Math.abs(dy) * 1.5) return;
  page(dx < 0 ? 1 : -1);
}

function onKeyDown(event) {
  if (event.key === 'ArrowRight') page(1);
  else if (event.key === 'ArrowLeft') page(-1);
}

// ---------------------------------------------------------------
// Wiring
// ---------------------------------------------------------------

window.addEventListener('resize', resize);
window.addEventListener('orientationchange', resize);
window.addEventListener('keydown', onKeyDown);
// A wall display wakes up mid-slide: repaint whatever we already hold
// instead of waiting for the next message.
document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'visible') resize();
});
canvas.addEventListener('touchstart', onTouchStart, { passive: true });
canvas.addEventListener('touchend', onTouchEnd, { passive: true });
canvas.addEventListener('touchcancel', () => { touch = null; },
  { passive: true });

resize();
connect();
