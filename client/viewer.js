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

// How far the finger may travel, in CSS pixels, and still count as a tap.
var TAP = 12;

// How quickly three taps must follow each other, in milliseconds.
var TAP_WINDOW = 700;

// How long to wait for the current frame before asking for it again.
var SYNC_AFTER = 2000;

// Grace added to one slide's own time before the screen goes blank. The
// server says something at least once every interval — a state message on
// every advance, and another when a pause ends — so a whole interval with
// no word means the slideshow stopped rather than the photo being a long
// one. Ten minutes of that, and the wall goes blank.
var BLACKOUT = 10 * 60 * 1000;

// How often the watchdog reads the clock. It only paints when the answer
// flips, so this can be frequent without waking the canvas.
var WATCH = 5 * 1000;

// How long the debug plate stays up once it is switched on, so a stray
// triple tap cannot leave it on the wall for days.
var DEBUG_FOR = 60 * 1000;

// Frame header: the photo's index, little endian.
var HEADER = 4;

var view = {
  index: 0,
  total: 0,
  interval_ms: 0,
  paused: false,
  name: '',
};
var loaded = false; // true once the server has said what it has
var debugUntil = 0; // when the plate takes itself down, 0 while it is off
var debugBox = document.querySelector('#debug');
var cache = new Map(); // photo index -> decoded frame
var BLANK = -1; // the value of shown while the screen is blank on purpose
var shown = BLANK; // index painted right now
var heard = 0; // last word from the server, 0 until there has been one
var socket = null;
var syncTimer = 0;
var hideButton = document.querySelector('#hide');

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
  renderDebug();
}

// True while the server has stopped talking. One case is quiet on purpose:
// a swipe holds the slideshow, and while it holds nothing is sent, so
// blanking the screen then would blank the photo somebody asked to look at.
// The device's clock can jump forward on a sync and trip this early; the
// next message from the server lifts it again.
function blackout() {
  return (
    heard !== 0 &&
    !view.paused &&
    Date.now() - heard >= view.interval_ms + BLACKOUT
  );
}

// Messages are what normally repaint the screen, so the moment the
// slideshow stops there is no event left to notice it stopping. This is the
// one that reads the clock, and keeps the rule "the screen is blank exactly
// while blackout() holds" true between messages.
function watch() {
  // The debug plate expires on the same clock tick, so an accidental
  // activation cleans itself up without a timer of its own.
  if (debugUntil !== 0 && Date.now() >= debugUntil) {
    debugUntil = 0;
    renderDebug();
  }
  var quiet = blackout();
  if (quiet === (shown === BLANK)) return;
  shown = quiet ? BLANK : view.index;
  paint();
}

function drawPhoto() {
  // Once the server has gone quiet there is nothing to draw, however
  // recently it was talking: a photo that never changes only pretends the
  // slideshow is still running.
  var frame = blackout() ? null : cache.get(shown);
  if (!frame) {
    // Black and silent says nothing about why; a word says plenty. Which
    // word also splits the failure in two: a socket that will not open is
    // a network or a dead server, a socket that stays open and says
    // nothing is the slideshow itself.
    if (!loaded) hint('Connecting\u2026');
    else if (view.total === 0) hint('No photos');
    else if (blackout()) hint('No answer\u2026');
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
// anything animated can call paint() from its own loop. Text that wants
// to be selectable belongs in the HTML overlay instead, not the canvas.
function drawOverlays() {}

// The debug plate: the photo's file name and where the slideshow thinks
// it is. It is a real element rather than canvas text so the name can be
// dragged out with a mouse. Only the words that changed are rewritten,
// since replacing the text would drop whatever is selected.
function renderDebug() {
  debugBox.hidden = debugUntil === 0;
  if (debugUntil === 0) return;
  var lines = [
    view.name || '(no photo)',
    (view.index + 1) + ' of ' + view.total +
      (view.paused
        ? ' \u2022 paused'
        : ' \u2022 ' + Math.round(view.interval_ms / 1000) + 's'),
  ];
  if (blackout()) lines.push('no answer from the server');
  var text = lines.join('\n');
  if (debugBox.textContent !== text) debugBox.textContent = text;
}

// The plate is not a mode anyone should be stuck in: a stray triple tap
// puts it up, and `watch` takes it down again once its minute is up.
function toggleDebug() {
  debugUntil = debugUntil ? 0 : Date.now() + DEBUG_FOR;
  renderDebug();
}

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

  // A hidden photo leaves the order, so a frame that was still decoding
  // when the count changed may now name a different photo. The count is
  // the tell, and such a frame is dropped rather than painted.
  var era = view.total;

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
    if (view.total !== era) return;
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
  // A hidden photo leaves the order, so every position after it now
  // names a different file. The count is the tell, and dropping the
  // cache is cheaper than working out which frames shifted.
  if (state.total !== view.total) cache.clear();
  view = state;
  loaded = true;
  trim();
  if (cache.has(view.index)) {
    shown = view.index;
    paint();
  } else {
    scheduleSync();
  }
  renderDebug();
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
    // Any word from the server is proof the slideshow is still turning.
    heard = Date.now();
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
var lastTap = 0;
var taps = 0;

function onTouchStart(event) {
  if (event.touches.length !== 1) {
    touch = null;
    return;
  }
  var first = event.touches[0];
  touch = { x: first.clientX, y: first.clientY };
}

// A tap pages nothing, so it is free to be a gesture of its own: three in
// quick succession toggle the debug plate, the touch answer to the D key.
// The window is short enough that three separate taps on a photo do not
// trip it, and long enough for a slow triple tap.
function tap() {
  var now = Date.now();
  taps = now - lastTap > TAP_WINDOW ? 1 : taps + 1;
  lastTap = now;
  if (taps < 3) return;
  taps = 0;
  toggleDebug();
}

function onTouchEnd(event) {
  if (!touch) return;
  var last = event.changedTouches[0];
  var dx = last.clientX - touch.x;
  var dy = last.clientY - touch.y;
  touch = null;
  // Barely moved: a tap, not a drag.
  if (dx * dx + dy * dy < TAP * TAP) {
    tap();
    return;
  }
  // Anything that moved breaks a run of taps.
  taps = 0;
  // Mostly-vertical drags are not pages either.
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
  // The browser took the gesture, so whatever run of taps was going is over.
  taps = 0;
}

function onKeyDown(event) {
  if (event.key === 'ArrowRight') page(1);
  else if (event.key === 'ArrowLeft') page(-1);
  else if (event.key === 'd' || event.key === 'D') {
    // The keyboard half of the debug toggle; a touch display triple-taps
    // instead (see tap()).
    toggleDebug();
  }
}

// ---------------------------------------------------------------
// Hiding
// ---------------------------------------------------------------

// Hiding changes the photo library itself, so it asks first: a stray tap
// on a wall display should never move a file. The server does the moving
// and replies with a new state, which shifts every later photo.
//
// It also refuses while the glass and the state disagree. `shown` can lag
// `view.index` after a reconnect or a dropped frame, and a hide leaves the
// old pixels under the same index until the next frame arrives; in both
// cases the photo you can see is not the one the server calls current, so
// there is no honest answer to "hide this one".
function settled() {
  return (
    shown !== BLANK && shown === view.index && cache.has(shown)
  );
}

function onHideClick() {
  if (!settled()) return;
  if (!window.confirm('Hide ' + (view.name || 'this photo') + '?')) {
    return;
  }
  send({ type: 'hide' });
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
hideButton.addEventListener('click', onHideClick, false);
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
// Nothing else is on a timer here: the slideshow's own messages drive the
// screen, and this only checks that they keep coming.
setInterval(watch, WATCH);
