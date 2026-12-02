'use strict';

// ---------------------------------------------------------------
// Photo frame client.
//
// The server decodes, scales and letterboxes each photo, then sends the
// finished frame as a JPEG over the websocket. Nothing here ever
// downloads a photo file: the page only holds the handful of frames the
// server has sent, so a library of thousands of photos costs a few
// megabytes.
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

// Frame header: the photo's index, little endian.
const HEADER = 4;

let view = { index: 0, total: 0, paused: false };
let loaded = false; // true once the server has said what it has
let cache = new Map(); // photo index -> decoded frame
let shown = -1; // index painted right now
let socket = null;
let syncTimer = 0;

// ---------------------------------------------------------------
// Drawing
//
// One canvas, repainted top to bottom: black, then the photo, then
// whatever sits over it. Coordinates are CSS pixels because the canvas
// transform scales by DPR, so a 24px caption is 24px on screen.
// ---------------------------------------------------------------

let W = 1;
let H = 1;

function resize() {
  W = Math.max(1, window.innerWidth);
  H = Math.max(1, window.innerHeight);
  const backingWidth = Math.round(W * DPR);
  const backingHeight = Math.round(H * DPR);
  if (canvas.width !== backingWidth || canvas.height !== backingHeight) {
    canvas.width = backingWidth;
    canvas.height = backingHeight;
  }
  // Setting the size resets the transform, so reapply it every time.
  g.setTransform(DPR, 0, 0, DPR, 0, 0);
  paint();
}

function paint() {
  g.fillStyle = '#000000';
  g.fillRect(0, 0, W, H);
  drawPhoto();
  drawOverlays();
}

function drawPhoto() {
  const frame = cache.get(shown);
  if (!frame) {
    if (loaded && view.total === 0) hint('No photos');
    return;
  }
  // One uniform scale, centred: the frame keeps the shape the server
  // gave it, so nothing is ever stretched.
  const frameWidth = frame.naturalWidth;
  const frameHeight = frame.naturalHeight;
  const scale = Math.min(W / frameWidth, H / frameHeight);
  const w = frameWidth * scale;
  const h = frameHeight * scale;
  g.drawImage(frame, (W - w) / 2, (H - h) / 2, w, h);
}

// Everything that is not the photo goes here, drawn over it: captions, a
// clock, a border, a fade. It runs on every repaint, so keep it cheap;
// anything animated can call paint() from its own loop.
function drawOverlays() {}

function hint(text) {
  g.fillStyle = '#555555';
  g.font = Math.round(H / 26) + 'px system-ui, sans-serif';
  g.textAlign = 'center';
  g.textBaseline = 'middle';
  g.fillText(text, W / 2, H / 2);
}

// ---------------------------------------------------------------
// Frames
// ---------------------------------------------------------------

function onFrame(buffer) {
  if (buffer.byteLength <= HEADER) return;
  const index = new DataView(buffer).getUint32(0, true);

  // Hand the bytes to an Image so the browser's own decoder does the work
  // off the main thread; drawImage then blits the decoded bitmap without
  // a line of per-pixel JavaScript.
  const blob = new Blob([buffer.slice(HEADER)], { type: 'image/jpeg' });
  const url = URL.createObjectURL(blob);
  const photo = new Image();
  photo.onload = () => {
    URL.revokeObjectURL(url);
    cache.set(index, photo);
    trim();
    if (index === view.index) {
      shown = index;
      paint();
    }
  };
  photo.onerror = () => URL.revokeObjectURL(url);
  photo.src = url;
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
