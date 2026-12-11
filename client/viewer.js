'use strict';

// ---------------------------------------------------------------
// Photo frame client.
//
// The server is a catalog: it hands over the bytes of whichever photo a
// display asks for, and nothing else. Everything else happens here. This
// page keeps its own clock, its own place in the order and its own cache,
// so a display that is swiping quickly is never waiting behind another
// display's render, and one display moving on never drags the others
// with it.
//
// ES5 throughout, on purpose. An iPad 2 stops at iOS 9.3, and Safari
// there has no arrow functions, no template literals and no block-scoped
// declarations. One `=>` is a syntax error that kills the whole file,
// which on a black page looks exactly like a server that never answered.
// ---------------------------------------------------------------

var canvas = document.querySelector('#photo');
var g = canvas.getContext('2d', { alpha: false });
var DPR = window.devicePixelRatio || 1;

// Photos held in memory around the current one. Two either side: the
// next few are already asked for, and the ones just paged past are still
// here, so a swipe back paints from memory instead of asking again.
var KEEP = 2;

// How far ahead to ask for photos, in slides. Asking further would fill
// the cache with bitmaps nothing has looked at yet, and a decoded photo
// costs four bytes a pixel.
var AHEAD = 2;

// Horizontal travel, in CSS pixels, that counts as a page.
var SWIPE = 40;

// Vertical travel, in CSS pixels, that shows or hides the info plate.
// Longer than SWIPE on purpose: paging is what this frame is for, so a
// vertical drag has to be a deliberate one before it means anything.
var SWIPE_V = 60;

// How much further one axis must lead the other before a drag is read as
// vertical rather than horizontal. This is the bias towards paging: a
// swipe that drifts upwards still pages, and one that drifts sideways
// does not reveal.
var LEAD = 1.5;

// How long the info plate stays up once it is switched on, so a stray
// swipe cannot leave it on the wall for days.
var INFO_FOR = 60 * 1000;

// How often the clock is read. The interval is at least a second, so
// half a second is fine enough to move on promptly, and it is also what
// notices the plate expiring and a photo that never turns up.
var TICK = 500;

// How long the photo on screen may be missing before the glass says so.
// A photo normally arrives in milliseconds, so half a minute means the
// server is up and not answering.
var STALL = 30 * 1000;

// Frame header: the photo's index, little endian.
var HEADER = 4;

// The clock every timer here reads. `performance.now()` is monotonic, so
// a device that corrects its wall clock mid-slide neither stalls nor
// races; `Date.now()` would, and a wall display does sync its clock.
// Nothing in this file compares a reading against the time of day.
function now() {
  return window.performance && window.performance.now
    ? window.performance.now()
    : Date.now();
}

// What the server told us, plus the place and the clock this display
// keeps for itself. `changedAt` is when the current photo went up and
// `pausedUntil` when a swipe's hold ends; the next advance is derived
// from those two, so there is no countdown left to drift.
var view = {
  total: 0,
  seed: 0,
  interval_ms: 0,
  pause_ms: 0,
  index: 0,
  changedAt: 0,
  pausedUntil: 0,
};
var loaded = false; // true once the server has said what it has
var infoUntil = 0; // when the plate takes itself down, 0 while it is off
var infoBox = document.querySelector('#info');
var cache = new Map(); // photo index -> decoded photo
var names = new Map(); // photo index -> file name
// Indices asked for and not yet answered. An entry is dropped when the
// photo arrives, so this stays small; one that will not decode is left
// here instead, which is what stops a broken file being read off the
// disk again on every tick.
var asked = {};
// When the photo on screen went missing, 0 while it is there.
var waitingSince = 0;
var shown = -1; // index painted right now
var socket = null;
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
  // What belongs on the glass is settled here rather than by each
  // caller, so no path can forget it.
  reveal();
  g.fillStyle = '#000000';
  g.fillRect(0, 0, W, H);
  drawPhoto();
  drawOverlays();
  renderInfo();
}

// True while the photo on screen has been wanted and nothing came. The
// clock keeps turning either way, so this is the only sign left that the
// server has stopped answering.
function stalled() {
  return waitingSince !== 0 && now() - waitingSince >= STALL;
}

// The photo to draw: the one the slideshow is on once it has arrived,
// and otherwise the last one that did. Without this the index moves on
// while the glass keeps the old photo, because a photo already held is
// never asked for again and so never repaints.
function reveal() {
  if (cache.has(view.index)) shown = view.index;
}

function drawPhoto() {
  var frame = cache.get(shown);
  if (!frame) {
    // Black and silent says nothing about why; a word says plenty. Which
    // word also splits the failure in two: a socket that will not open is
    // a network or a dead server, a socket that stays open and says
    // nothing is the server itself.
    if (!loaded) hint('Connecting\u2026');
    else if (view.total === 0) hint('No photos');
    else if (stalled()) hint('No answer\u2026');
    return;
  }
  // One uniform scale, centred, over the black already laid down: the
  // photo keeps its own shape and fills as much of the glass as it can.
  // Nothing is letterboxed on the way here, which is why a portrait shot
  // fills a portrait screen instead of arriving with bars baked in.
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

// The info plate: the photo's file name and where this display thinks it
// is. It is a real element rather than canvas text so the name can be
// dragged out with a mouse. Only the words that changed are rewritten,
// since replacing the text would drop whatever is selected.
function renderInfo() {
  infoBox.hidden = infoUntil === 0;
  if (infoUntil === 0) return;
  var lines = [
    names.get(view.index) || '(no photo)',
    (view.index + 1) + ' of ' + view.total +
      (view.pausedUntil > now()
        ? ' \u2022 paused'
        : ' \u2022 ' + Math.round(view.interval_ms / 1000) + 's'),
  ];
  if (stalled()) lines.push('no answer from the server');
  var text = lines.join('\n');
  if (infoBox.textContent !== text) infoBox.textContent = text;
}

// The plate is not a mode anyone should be stuck in: a swipe puts it up,
// and `tick` takes it down again once its minute is up. Whether it is up
// is `infoUntil` and nothing else, so showing and hiding are the same
// assignment seen from two directions.
function setInfo(on) {
  infoUntil = on ? now() + INFO_FOR : 0;
  renderInfo();
}

function toggleInfo() {
  setInfo(infoUntil === 0);
}

function hint(text) {
  g.fillStyle = '#555555';
  g.font = Math.round(H / 26) + 'px system-ui, sans-serif';
  g.textAlign = 'center';
  g.textBaseline = 'middle';
  g.fillText(text, W / 2, H / 2);
}

// ---------------------------------------------------------------
// The clock
//
// This is the whole slideshow. Every half second it reads the clock
// against two instants and moves on when the interval has passed; a
// swipe sets the second one and holds it. Nothing is counted down, so a
// device that slept for an hour catches up in one step instead of racing
// through a thousand slides.
// ---------------------------------------------------------------

function tick() {
  var t = now();
  if (infoUntil !== 0 && t >= infoUntil) {
    infoUntil = 0;
  }
  if (view.pausedUntil !== 0 && t >= view.pausedUntil) {
    view.pausedUntil = 0;
    // The photo the viewer stopped on gets its full time from here.
    view.changedAt = t;
  }
  if (view.total !== 0 && view.interval_ms !== 0) {
    var behind = Math.floor((t - view.changedAt) / view.interval_ms);
    if (behind > 0) {
      view.index = (view.index + behind) % view.total;
      view.changedAt += behind * view.interval_ms;
    }
  }
  var missing = !cache.has(view.index);
  if (missing && waitingSince === 0) waitingSince = t;
  else if (!missing && waitingSince !== 0) waitingSince = 0;
  prefetch();
  paint();
}

// ---------------------------------------------------------------
// Paging
// ---------------------------------------------------------------

// Wraps in both directions, so paging back from the first photo lands on
// the last.
function moveTo(delta) {
  if (view.total === 0) return;
  view.index =
    ((view.index + delta) % view.total + view.total) % view.total;
  view.changedAt = now();
}

// A swipe left pulls the next photo in, like a photo roll. It moves this
// display only: whatever other glass is on the wall keeps its own place.
function page(delta) {
  moveTo(delta);
  view.pausedUntil = now() + view.pause_ms;
  // Ask at once rather than at the next tick, so the photo under the
  // finger is the first thing on the wire, and paint at once too, so a
  // swipe back onto a photo already held does not wait half a second.
  prefetch();
  paint();
}

// ---------------------------------------------------------------
// Photos
// ---------------------------------------------------------------

// Asks for the photo on screen and the ones after it. Anything already
// held or already asked for is left alone, so this is cheap enough to
// call on every tick.
function prefetch() {
  if (view.total === 0) return;
  for (var d = 0; d <= AHEAD; d++) {
    var index = (view.index + d) % view.total;
    if (cache.has(index) || asked[index]) continue;
    // Only marked once it is actually on the wire: a want that never
    // left would otherwise sit in `asked` until the socket came back.
    if (send({ type: 'want', index: index })) asked[index] = true;
  }
}

// The name of a photo, which only the info plate wants. It rides beside
// the pixels rather than inside them, so a frame stays a bare index and
// the file's own bytes, and the two halves can be applied in either
// order.
function onPhoto(index, name) {
  names.set(index, name);
  if (index === view.index) renderInfo();
}

// The type of the bytes a photo arrived as. The server forwards the file
// untouched, so this is whichever of the four the library holds, and
// naming it is worth the few lines: a blob that claims to be a JPEG and
// is not may be refused rather than sniffed.
function mime(b) {
  if (b[0] === 0xff && b[1] === 0xd8) return 'image/jpeg';
  if (b[0] === 0x89 && b[1] === 0x50) return 'image/png';
  if (b[0] === 0x47 && b[1] === 0x49) return 'image/gif';
  if (b[0] === 0x52 && b[1] === 0x49 && b[8] === 0x57 && b[9] === 0x45) {
    return 'image/webp';
  }
  return 'application/octet-stream';
}

function onFrame(buffer) {
  if (buffer.byteLength <= HEADER) return;
  var head = new DataView(buffer);
  var index = head.getUint32(0, true);
  // A hide may have landed while this was being read, so the index can
  // name a photo that is no longer there. Anything not asked for is not
  // ours to keep.
  if (!asked[index] || index >= view.total) {
    delete asked[index];
    return;
  }

  // Hand the bytes to an Image so the browser's own decoder does the
  // work off the main thread; drawImage then blits the decoded bitmap
  // without a line of per-pixel JavaScript. A Uint8Array is the Blob
  // part older Safari takes without argument; a bare ArrayBuffer is not
  // always one.
  var bytes = new Uint8Array(buffer.slice(HEADER));
  var blob = new Blob([bytes], { type: mime(bytes) });
  var url = URL.createObjectURL(blob);
  var photo = new Image();
  photo.onload = function () {
    URL.revokeObjectURL(url);
    // Only now is the want spent. Until the bitmap exists the index is
    // still marked, so a photo that takes a second to decode is not read
    // off the disk again on the next tick.
    delete asked[index];
    cache.set(index, photo);
    trim();
    // Paint when the photo that just landed is the one on the glass.
    if (cache.has(view.index)) paint();
  };
  photo.onerror = function () {
    URL.revokeObjectURL(url);
    // Left in `asked` on purpose: a photo that will not decode is asked
    // for once and then left to stay black, rather than being read off
    // the disk again every half second for as long as the server runs.
  };
  photo.src = url;
}

function distance(a, b) {
  var total = Math.max(1, view.total);
  var d = Math.abs(a - b) % total;
  return Math.min(d, total - d);
}

// Drops photos far from the current one. The one on screen and the one
// the slideshow has moved on to always stay.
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

function onWelcome(msg) {
  // A restart draws a new order, and a hide shifts every position after
  // the gap, so either one makes what is held name the wrong photo. The
  // seed and the count together are the tell: same seed and same count
  // means the same order, which is the case worth keeping the cache for
  // — a wifi blip on a wall display should not cost a black frame.
  if (msg.seed !== view.seed || msg.total !== view.total) {
    cache.clear();
    names.clear();
    if (view.index >= msg.total) view.index = 0;
  }
  view.total = msg.total;
  view.seed = msg.seed;
  view.interval_ms = msg.interval_ms;
  view.pause_ms = msg.pause_ms;
  loaded = true;
  // Wants in flight on the old socket will never answer, so everything
  // is askable again.
  asked = {};
  view.changedAt = now();
  view.pausedUntil = 0;
  // The wait belongs to the order that just ended; whatever is asked
  // for next starts its own clock.
  waitingSince = 0;
  paint();
  prefetch();
}

// A photo left the library, so every position at or after the gap now
// names a different file. The gap itself keeps its number and holds the
// photo that followed, which is why the index only steps back when the
// gap was behind it.
//
// What is held is dropped rather than shifted down a place. Renumbering
// the cache would be a few lines, but the photos scroll off within a
// minute anyway and asking again is cheaper than being clever about it.
function onRemoved(index) {
  if (view.total === 0) return;
  view.total -= 1;
  if (index < view.index) view.index -= 1;
  if (view.index >= view.total) view.index = 0;
  cache.clear();
  names.clear();
  asked = {};
  waitingSince = 0;
  paint();
  prefetch();
}

function onMessage(text) {
  var msg;
  try {
    msg = JSON.parse(text);
  } catch (err) {
    return;
  }
  if (msg.type === 'welcome') onWelcome(msg);
  else if (msg.type === 'photo') onPhoto(msg.index, msg.name);
  else if (msg.type === 'removed') onRemoved(msg.index);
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
    // Nothing is arriving any more, so say so if there is nothing to
    // draw. The place is kept: the page never reloaded, so the photo on
    // the glass is still the right one.
    loaded = false;
    paint();
    // A frame on a wall runs for months: reconnect without being asked.
    setTimeout(connect, 1000);
  };
}

function send(msg) {
  if (socket && socket.readyState === WebSocket.OPEN) {
    socket.send(JSON.stringify(msg));
    return true;
  }
  return false;
}

// ---------------------------------------------------------------
// Gestures
//
// Paging is the activity this frame exists for, so the two gestures are
// not weighted equally. A drag pages whenever the horizontal travel leads
// and clears SWIPE. A vertical drag has to clear the longer SWIPE_V *and*
// out-lead the horizontal by LEAD before it shows or hides the plate.
// Between the two bars a drag does nothing rather than guessing, which is
// the cheap way to be wrong about an ambiguous swipe.
// ---------------------------------------------------------------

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
  // Horizontal leads: a page, whatever else the finger did vertically.
  if (Math.abs(dx) >= SWIPE && Math.abs(dx) >= Math.abs(dy)) {
    page(dx < 0 ? 1 : -1);
    return;
  }
  // Vertical has to lead by more than that and clear its own longer bar.
  // Up shows the plate and down hides it, the way the Photos app does.
  if (Math.abs(dy) >= SWIPE_V && Math.abs(dy) >= Math.abs(dx) * LEAD) {
    setInfo(dy < 0);
  }
}

// `touch-action: none` is iOS 13 and later, so on the iPad 2 Safari still
// owns the gesture: a drag that it reads as a pan ends the touch with
// touchcancel instead of touchend, and the swipe never arrives. Claiming
// touchmove here is what makes the drag ours on iOS 9.
function onTouchMove(event) {
  event.preventDefault();
}

function onTouchCancel() {
  // The browser took the gesture, so there is no swipe to read.
  touch = null;
}

function onKeyDown(event) {
  if (event.key === 'ArrowRight') page(1);
  else if (event.key === 'ArrowLeft') page(-1);
  else if (event.key === 'i' || event.key === 'I') {
    // The keyboard half of the info toggle; a touch display swipes up and
    // down instead (see onTouchEnd()).
    toggleInfo();
  }
}

// ---------------------------------------------------------------
// Hiding
// ---------------------------------------------------------------

// Hiding changes the photo library itself, so it asks first: a stray tap
// on a wall display should never move a file. This display names the
// photo it is looking at, and every display is told about the gap.
//
// It also refuses while the glass and the slideshow disagree. `shown` can
// lag `view.index` after a reconnect or a photo that has not arrived; in
// that case the photo you can see is not the one being asked about, so
// there is no honest answer to "hide this one".
function settled() {
  return shown === view.index && cache.has(shown);
}

function onHideClick() {
  if (!settled()) return;
  if (!window.confirm('Hide ' + (names.get(view.index) || 'this photo') + '?')) {
    return;
  }
  send({ type: 'hide', index: view.index });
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
// instead of waiting for the next photo.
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
// The slideshow lives here now: this is the only timer, and it is what
// moves the photo, puts it on the glass, trims the cache, expires the
// plate and notices a server that has stopped answering.
setInterval(tick, TICK);