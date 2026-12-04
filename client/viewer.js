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
//
// ES5 throughout, on purpose. An iPad 2 stops at iOS 9.3, and Safari
// there has no arrow functions, no template literals and no block-scoped
// declarations. One `=>` is a syntax error that kills the whole file,
// which on a black page looks exactly like a server that never answered.
// ---------------------------------------------------------------

var canvas = document.querySelector('#photo');
var g = canvas.getContext('2d', { alpha: false });
var DPR = window.devicePixelRatio || 1;

// Frames kept in memory around the current photo. One wider than the
// server's own ±1 window: those extra slots are photos already paged
// past, so a second swipe back still paints from memory instead of
// waiting on a render. Forward it buys nothing, but trim() cannot tell
// the two directions apart.
var KEEP = 2;

// Horizontal travel, in CSS pixels, that counts as a page.
var SWIPE = 40;

// How long to wait for the current frame before asking for it again.
var SYNC_AFTER = 2000;

// Frame header: the photo's index, little endian.
var HEADER = 4;

var view = { index: 0, total: 0, paused: false };
var loaded = false; // true once the server has said what it has
var cache = new Map(); // photo index -> decoded frame
var shown = -1; // index painted right now
var socket = null;
var syncTimer = 0;

// ---------------------------------------------------------------
// Drawing
//
// One canvas, repainted top to bottom: black, then the photo, then
// whatever sits over it. Coordinates are CSS pixels because the canvas
// transform scales by DPR, so a 24px caption is 24px on screen.
// ---------------------------------------------------------------

var W = 1;
var H = 1;

function resize() {
  W = Math.max(1, window.innerWidth);
  H = Math.max(1, window.innerHeight);
  var backingWidth = Math.round(W * DPR);
  var backingHeight = Math.round(H * DPR);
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
  var frame = cache.get(shown);
  if (!frame) {
    // Black and silent says nothing about why; a word says plenty.
    if (!loaded) hint('Connecting\u2026');
    else if (view.total === 0) hint('No photos');
    return;
  }
  // One uniform scale, centred: the frame keeps the shape the server
  // gave it, so nothing is ever stretched.
  var frameWidth = frame.naturalWidth;
  var frameHeight = frame.naturalHeight;
  var scale = Math.min(W / frameWidth, H / frameHeight);
  var w = frameWidth * scale;
  var h = frameHeight * scale;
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
  var index = new DataView(buffer).getUint32(0, true);

  // Hand the bytes to an Image so the browser's own decoder does the work
  // off the main thread; drawImage then blits the decoded bitmap without
  // a line of per-pixel JavaScript. A Uint8Array is the Blob part older
  // Safari takes without argument; a bare ArrayBuffer is not always one.
  var jpeg = new Uint8Array(buffer.slice(HEADER));
  var blob = new Blob([jpeg], { type: 'image/jpeg' });
  var url = URL.createObjectURL(blob);
  var photo = new Image();
  photo.onload = function () {
    URL.revokeObjectURL(url);
    cache.set(index, photo);
    trim();
    if (index === view.index) {
      shown = index;
      paint();
    }
  };
  photo.onerror = function () {
    URL.revokeObjectURL(url);
  };
  photo.src = url;
}

function distance(a, b) {
  var total = Math.max(1, view.total);
  var d = Math.abs(a - b) % total;
  return Math.min(d, total - d);
}

// Drops frames far from the current photo. The one on screen and the one
// the server says is current always stay.
function trim() {
  var doomed = [];
  cache.forEach(function (frame, index) {
    if (index === view.index || index === shown) return;
    if (distance(index, view.index) > KEEP) doomed.push(index);
  });
  for (var i = 0; i < doomed.length; i++) cache.delete(doomed[i]);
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
  syncTimer = setTimeout(function () {
    syncTimer = 0;
    if (!cache.has(view.index)) send({ type: 'sync' });
  }, SYNC_AFTER);
}

function onMessage(text) {
  var msg;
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
  var scheme = location.protocol === 'https:' ? 'wss://' : 'ws://';
  socket = new WebSocket(scheme + location.host + '/ws');
  socket.binaryType = 'arraybuffer';
  socket.onmessage = function (event) {
    if (typeof event.data === 'string') onMessage(event.data);
    else onFrame(event.data);
  };
  socket.onclose = function () {
    socket = null;
    // Nothing is arriving any more, so say so if there is nothing to draw.
    loaded = false;
    paint();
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
  send({ type: 'step', delta: delta });
}

var touch = null;

function onTouchStart(event) {
  if (event.touches.length !== 1) {
    touch = null;
    return;
  }
  var first = event.touches[0];
  touch = { x: first.clientX, y: first.clientY };
}

function onTouchEnd(event) {
  if (!touch) return;
  var last = event.changedTouches[0];
  var dx = last.clientX - touch.x;
  var dy = last.clientY - touch.y;
  touch = null;
  // Taps and mostly-vertical drags are not pages.
  if (Math.abs(dx) < SWIPE) return;
  if (Math.abs(dx) < Math.abs(dy) * 1.5) return;
  page(dx < 0 ? 1 : -1);
}

// `touch-action: none` is iOS 13 and later, so on the iPad 2 Safari still
// owns the gesture: a drag that it reads as a pan ends the touch with
// touchcancel instead of touchend, and the swipe never arrives. Claiming
// touchmove here is what makes the drag ours on iOS 9.
function onTouchMove(event) {
  event.preventDefault();
}

function onTouchCancel() {
  touch = null;
}

function onKeyDown(event) {
  if (event.key === 'ArrowRight') page(1);
  else if (event.key === 'ArrowLeft') page(-1);
}

// ---------------------------------------------------------------
// Wiring
// ---------------------------------------------------------------

window.addEventListener('resize', resize);
// iOS reports the old size while the rotation is still in progress.
window.addEventListener('orientationchange', function () {
  setTimeout(resize, 200);
});
window.addEventListener('keydown', onKeyDown);
// A wall display wakes up mid-slide: repaint whatever we already hold
// instead of waiting for the next message.
document.addEventListener('visibilitychange', function () {
  if (document.visibilityState === 'visible') resize();
});
// No options object as the third argument: Safari 9 reads any object as
// `useCapture`. The handlers that matter do call preventDefault, so on
// iOS the drag is a page and not a scroll.
canvas.addEventListener('touchstart', onTouchStart, false);
canvas.addEventListener('touchmove', onTouchMove, false);
canvas.addEventListener('touchend', onTouchEnd, false);
canvas.addEventListener('touchcancel', onTouchCancel, false);

resize();
connect();
