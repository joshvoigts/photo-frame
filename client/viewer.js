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

// Photos held in memory around the current one. Three either side, which
// has to be at least as wide as AHEAD below: `trim` runs the moment a
// photo arrives and drops anything further than this from the index on
// the glass, so a cache narrower than the window would throw away the
// photo it had just gone to the trouble of asking for.
var KEEP = 3;

// How far ahead to ask for photos, in slides.
//
// This is the whole margin between a swipe that is ready and a swipe that
// waits. A photo is asked for when the window first reaches it, so at two
// the photo two slides ahead is not on the wire until the glass is one
// slide away from it — and a want costs a disk read, a transfer, a decode
// and a scale, which is most of a swipe cycle on its own. Swipe twice in
// a row without pausing and the second one arrives to find its photo
// still coming.
//
// Three gives the photo you are about to pull two swipe cycles instead of
// one. It costs one more bitmap held, and a bitmap held here is the size
// of the glass rather than the size of the photo.
var AHEAD = 3;

// How far back to ask for photos, in slides. One, because that is the
// photo a swipe back pulls in — and it has to be asked for *before* the
// swipe, not when it starts. A want that leaves with the finger spends
// its first few hundred milliseconds on a wire and a decode with the gap
// already open and black behind the photo being pulled.
//
// Both neighbours are wanted whichever way the glass happens to be
// pointing: by the time a drag has locked to an axis there is no time
// left to fetch anything, and a display that only asks for the photo it
// is about to be pulled towards is a display that always waits for it.
var BEHIND = 1;

// How far a drag has to travel before it commits to being horizontal or
// vertical. Small on purpose: the photo has to start following the finger
// almost at once for the pull to read as the photo's own.
var LOCK = 8;

// How far across the glass a drag has to go before letting go hands the
// photo over. A third of the way, which is roughly where a photo roll
// decides it.
var COMMIT = 1 / 3;

// How fast the finger has to be moving, in CSS pixels per millisecond,
// for a short fast flick to count as a page however little it travelled.
var FLICK = 0.5;

// How long the finger may sit still before it lifts for its speed to be
// forgotten. A drag that stops and then lets go should spring back, not
// flick on the strength of how it was moving a moment ago.
var STILL = 80;

// The gap between two photos while they move, as a fraction of the glass
// rather than a fixed count of pixels, so the same hairline reads the
// same on a phone and from across a room.
var GAP = 0.02;

// Vertical travel, in CSS pixels, that shows or hides the info plate.
// Longer than LOCK on purpose: paging is what this frame is for, so a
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

// The clock the animation reads. `requestAnimationFrame` is iOS 6 and
// later; anything older gets a timer close enough to 60Hz to matter.
function requestFrame(fn) {
  if (window.requestAnimationFrame) window.requestAnimationFrame(fn);
  else if (window.webkitRequestAnimationFrame) {
    window.webkitRequestAnimationFrame(fn);
  } else setTimeout(fn, 16);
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
var cache = new Map(); // photo index -> bitmap scaled for this glass
var names = new Map(); // photo index -> file name
// Photo index -> the EXIF lines read off its bytes. Held beside `names`
// and cleared with it: both are a few strings per photo, and both are
// only ever read for the photo on the glass.
var metas = new Map();
// Indices asked for and not yet answered. An entry is dropped when the
// photo arrives, so this stays small; one that will not decode is left
// here instead, which is what stops a broken file being read off the
// disk again on every tick.
var asked = {};
// When the photo on screen went missing, 0 while it is there.
var waitingSince = 0;
var shown = -1; // index painted right now
// A finger on the glass pulling the photo sideways, and the travel the
// glass is heading into once that finger lifts. Both are null whenever
// the slideshow is simply showing a photo, which is most of the time.
var drag = null;
var slide = null;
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
  requestPaint();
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
  var off = offset();
  if (off === 0) {
    if (!cache.has(shown)) {
      // Black and silent says nothing about why; a word says plenty. Which
      // word also splits the failure in two: a socket that will not open is
      // a network or a dead server, a socket that stays open and says
      // nothing is the server itself.
      if (!loaded) hint('Connecting\u2026');
      else if (view.total === 0) hint('No photos');
      else if (stalled()) hint('No answer\u2026');
      return;
    }
    drawSlide(shown, 0);
    return;
  }
  // Mid-swipe the glass holds two photos at once: the one being pulled,
  // and the one coming in behind it across the gap. Which one comes in is
  // simply which way the pull is going, so there is no separate notion of
  // a "next" photo to keep track of.
  var dir = off < 0 ? 1 : -1;
  drawSlide(view.index, off);
  drawSlide(neighbour(view.index, dir), off + dir * pitch());
}

// A photo, scaled once for the glass it will be shown on.
//
// The bytes arrive as an `Image`, and that is not what a swipe wants to
// blit. Scaling here, at the moment the bytes land, takes two costs off
// the move.
//
// The first is the photo's first draw. A full-resolution source has to be
// decoded and resampled on the main thread the first time anything draws
// it, and a swipe is the first time it is drawn — so the pause lands just
// before the new photo comes into view, which is the one moment a swipe
// cannot spare. Scaling alone does not buy this, though: see the flush
// below, because a scale that is only queued buys nothing at all.
//
// The second is every draw after. A swipe blits two photos on each of its
// frames, and a full-resolution source means two resamples of megapixels
// apiece, sixty times a second. A canvas the size of the glass turns each
// of those into a copy.
//
// It is also far less to hold. A decoded photo costs four bytes a pixel
// at the size it arrived; this costs four bytes a pixel at the size it is
// shown, which on a wall display is a fraction of it.
function scaleFor(photo) {
  var nw = photo.naturalWidth;
  var nh = photo.naturalHeight;
  var scale = Math.min(W / nw, H / nh);
  // Device pixels rather than CSS pixels, so the blit during a swipe
  // lands one to one and the browser resamples nothing at all.
  var w = Math.max(1, Math.round(nw * scale * DPR));
  var h = Math.max(1, Math.round(nh * scale * DPR));
  var out = document.createElement('canvas');
  out.width = w;
  out.height = h;
  var og = out.getContext('2d');
  og.drawImage(photo, 0, 0, w, h);
  // Make the scale happen here, rather than at the first draw.
  //
  // `drawImage` into a canvas that is not on screen is queued, not done.
  // The decode of `photo` and the resample down to the glass are both
  // still outstanding when this returns, and they are paid by whichever
  // paint first draws the result — which on this glass is a hundred and
  // sixty to two hundred milliseconds, and which is the worst moment
  // available: a swipe's first frame, finger already down, the neighbour
  // half way across the gap.
  //
  // Reading one pixel back is the flush. It costs a pixel and moves that
  // cost onto the arrival, where the glass is at rest and nothing is
  // waiting for it.
  try {
    og.getImageData(0, 0, 1, 1);
  } catch (e) {
    // A canvas the browser refuses to read is still one it will draw. All
    // that is lost is the head start.
  }
  return out;
}

// One photo, laid out centred and then pulled `dx` pixels sideways. One
// uniform scale, over the black already laid down: the photo keeps its
// own shape and fills as much of the glass as it can. Nothing is
// letterboxed on the way here, which is why a portrait shot fills a
// portrait screen instead of arriving with bars baked in.
//
// What is held is already the size the glass wants, so this scale comes
// out at one over DPR and the blit lands one to one with nothing for the
// browser to resample. A glass resized since the photo was scaled simply
// resamples what it holds — cheap, because what it holds is display-sized
// rather than the photo that arrived.
function drawSlide(index, dx) {
  var frame = cache.get(index);
  if (!frame) return;
  var scale = Math.min(W / frame.width, H / frame.height);
  var w = frame.width * scale;
  var h = frame.height * scale;
  // Snapped to whole device pixels. A blit that lands on the pixel grid is
  // a copy; one that lands between pixels is resampled, every pixel of it.
  // The price is that a drag moves in whole device pixels rather than
  // continuously — one pixel at DPR 1, half a CSS pixel at DPR 2 — which
  // reads as crispness rather than as stepping.
  var x = Math.round(((W - w) / 2 + dx) * DPR) / DPR;
  var y = Math.round(((H - h) / 2) * DPR) / DPR;
  g.drawImage(frame, x, y, w, h);
}

// Everything that is not the photo goes here, drawn over it: captions, a
// clock, a border, a fade. It runs on every repaint, so keep it cheap;
// anything animated asks for a frame from `requestPaint` and is redrawn
// here. Text that wants to be selectable belongs in the HTML overlay
// instead, not the canvas.
function drawOverlays() {}

// The info plate: the photo's file name, where this display thinks it
// is, and whatever the file itself says about how it was taken. It is a
// real element rather than canvas text so the name can be dragged out
// with a mouse. Only the words that changed are rewritten, since
// replacing the text would drop whatever is selected.
function renderInfo() {
  var hidden = infoUntil === 0;
  // Only written when it changes. This runs on every repaint, and setting
  // the attribute would invalidate style in the middle of a drag.
  if (infoBox.hidden !== hidden) infoBox.hidden = hidden;
  if (hidden) return;
  var lines = [
    names.get(view.index) || '(no photo)',
    (view.index + 1) + ' of ' + view.total +
      (view.pausedUntil > now()
        ? ' \u2022 paused'
        : ' \u2022 ' + Math.round(view.interval_ms / 1000) + 's'),
  ];
  if (stalled()) lines.push('no answer from the server');
  var meta = metas.get(view.index);
  if (meta) {
    // A blank line, so the plate reads as a name and then a list.
    lines.push('');
    for (var i = 0; i < meta.length; i++) {
      lines.push(padTo(meta[i].label) + meta[i].value);
    }
  }
  var text = lines.join('\n');
  if (infoBox.textContent !== text) infoBox.textContent = text;
}

// Labels lined up in a column, which a monospace plate is for.
function padTo(label) {
  var text = label + ':';
  while (text.length < 15) text += ' ';
  return text;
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
  // A hold is a hold. `pausedUntil` is only ever left non-zero while it
  // is still ahead of the clock, since the expiry above clears it, so
  // this one reading is the whole question of whether to move on. Without
  // it the slideshow keeps stepping through photos for the length of the
  // hold and the plate says "paused" the whole time.
  var held = view.pausedUntil !== 0;
  if (view.total !== 0 && view.interval_ms !== 0 && !drag && !slide && !held) {
    var behind = Math.floor((t - view.changedAt) / view.interval_ms);
    if (behind > 0) {
      view.changedAt += behind * view.interval_ms;
      advance(behind);
    }
  }
  var missing = !cache.has(view.index);
  if (missing && waitingSince === 0) waitingSince = t;
  else if (!missing && waitingSince !== 0) waitingSince = 0;
  prefetch();
  requestPaint();
}

// ---------------------------------------------------------------
// Paging
//
// Two ways to change photo and only one of them moves. A finger on the
// glass pulls the photo: while one moves the glass holds two of them —
// the one leaving and the one arriving — both shifted by the same
// offset, and that one number is the whole state: the finger's travel
// while a finger is down, an eased travel while a photo is landing, and
// zero in every moment between. Nothing counts frames and nothing has to
// remember where the photo started from but the offset itself.
//
// The clock's own advance is a cut. There is no finger to pull from and
// no travel to hand over to, so it only names the next photo; `reveal`
// puts it on the glass the moment its bytes are there, and until then
// the photo already held stays up rather than going black.
// ---------------------------------------------------------------

// The index `delta` places from `index`, wrapping in both directions, so
// paging back from the first photo lands on the last.
function neighbour(index, delta) {
  var total = Math.max(1, view.total);
  return ((index + delta) % total + total) % total;
}

// The distance a photo travels to hand the glass over: the width of the
// glass plus the gap that shows between the two while they move.
function pitch() {
  return W + Math.max(8, Math.round(W * GAP));
}

// How far the photo on the glass is pulled from where it belongs.
function offset() {
  if (drag) return drag.axis === 'x' ? drag.dx : 0;
  if (!slide) return 0;
  var t = (now() - slide.at) / slide.ms;
  if (t >= 1) return slide.to;
  // Eased out: the travel leaves at the speed it arrived with and slows
  // into place, which is what a photo roll does.
  var k = 1 - t;
  k = 1 - k * k * k;
  return slide.from + (slide.to - slide.from) * k;
}

// Which way the glass is being pulled, 0 while it is settled. A drag says
// so as soon as the finger moves and a settle keeps saying it until the
// photo lands. Only the repaint on a photo's arrival needs it: the window
// `prefetch` asks for no longer moves with the glass, so both neighbours
// are held whatever way it points.
function pulling() {
  if (drag && drag.axis === 'x' && drag.dx !== 0) return drag.dx < 0 ? 1 : -1;
  return slide ? slide.dir : 0;
}

// Sends the glass to `to`, starting from `from` at `v` pixels a
// millisecond. `dir` is the photo that lands when the travel ends, or 0
// for a pull that springs back to where it came from. Only a finger gets
// here; the clock cuts instead, see `advance`.
function travel(dir, from, v) {
  var to = -dir * pitch();
  // A pull that never moved and never meant anything. Note this is not
  // `from === to`: a drag carried all the way to the clamp is already
  // sitting on `to`, and still has to land.
  if (dir === 0 && from === 0) return;
  var span = Math.abs(to - from);
  slide = {
    dir: dir,
    from: from,
    to: to,
    at: now(),
    // Long enough to read as movement and short enough not to feel stuck,
    // and matched to the speed the finger left off, so a flick lands
    // quickly and a slow drag lands gently.
    ms: Math.max(150, Math.min(300, (3 * span) / Math.max(0.6, Math.abs(v)))),
  };
  requestPaint();
}

// The travel has ended. A photo that was handed over is now the one on
// the glass, and its own interval starts from here.
function land() {
  var dir = slide.dir;
  slide = null;
  if (dir === 0) return;
  view.index = neighbour(view.index, dir);
  view.changedAt = now();
  prefetch();
}

// The animation loop, and the only thing that paints. Nothing draws
// directly: every caller asks for a frame and `step` does the drawing, so
// a burst of touch events collapses into one repaint and the canvas is
// always written on the display's own cadence. Painting from a touch
// handler or from a timer is what tears a swipe — the glass is then
// composited whenever the browser gets to it, which is not when the photo
// was moved, and a frame can catch it halfway between two positions of
// the same move.
var queued = false;

function requestPaint() {
  if (queued) return;
  queued = true;
  requestFrame(step);
}

function step() {
  queued = false;
  if (slide && now() - slide.at >= slide.ms) land();
  paint();
  // A photo still travelling asks for the next frame itself. A finger on
  // the glass does not: it is repainted by the touchmove that moved it,
  // and a drag held still costs nothing.
  if (slide) requestPaint();
}

// Moves the slideshow on by `delta` photos, with nothing moving: the
// index changes and the glass swaps as soon as the photo is there to be
// drawn. A display that slept through its own intervals lands the same
// way as one that watched the clock, and an hour of slides is never
// animated.
function advance(delta) {
  view.index = neighbour(view.index, delta);
  prefetch();
}

// Paging by key. It moves this display only: whatever other glass is on
// the wall keeps its own place.
function page(delta) {
  if (view.total === 0 || drag || slide) return;
  advance(delta);
  view.pausedUntil = now() + view.pause_ms;
  // Ask at once rather than at the next tick, so the photo is the first
  // thing on the wire.
  prefetch();
  // And repaint at once, because a photo already held needs no wire at
  // all: without this the glass waits for the half-second tick to notice
  // the index moved.
  requestPaint();
}

// The finger has left the glass. A pull past a third of the way across,
// or a fast enough flick, hands the photo over; anything else springs
// back to where it came from.
function release(dx, vx) {
  var dir = dx < 0 ? 1 : -1;
  if (Math.abs(dx) < 1) dir = vx < 0 ? 1 : -1;
  var over = Math.abs(dx) >= pitch() * COMMIT || Math.abs(vx) >= FLICK;
  travel(over ? dir : 0, dx, vx);
  if (over) view.pausedUntil = now() + view.pause_ms;
}

// ---------------------------------------------------------------
// Photos
// ---------------------------------------------------------------

// Asks for the photo on screen, the one before it and the three after it.
// The window does not move with the glass: both neighbours are held
// before a swipe starts, so letting go of a finger pulls a photo that is
// already decoded and sitting in `cache`. Anything already held or
// already asked for is left alone, so this is cheap enough to call on
// every tick.
//
// The photo on the glass is asked for first. Arrivals are handled in the
// order they come back and each one costs a scale, so on a cold start the
// one being looked at should not queue behind the one behind it.
function prefetch() {
  if (view.total === 0) return;
  askFor(view.index);
  for (var d = -BEHIND; d <= AHEAD; d++) askFor(neighbour(view.index, d));
}

// One photo onto the wire, unless it is already held or already asked
// for. Asking twice for the same index is free, which is why `prefetch`
// can name the current photo and then walk the whole window over it.
function askFor(index) {
  if (cache.has(index) || asked[index]) return;
  // Only marked once it is actually on the wire: a want that never
  // left would otherwise sit in `asked` until the socket came back.
  if (send({ type: 'want', index: index })) asked[index] = true;
}

// The name of a photo, which only the info plate wants. It rides beside
// the pixels rather than inside them, so a frame stays a bare index and
// the file's own bytes, and the two halves can be applied in either
// order.
function onPhoto(index, name) {
  names.set(index, name);
  if (index === view.index) renderInfo();
}

// What the file says about itself, read out of the bytes that just
// arrived. The server sends a photo untouched and looks at none of it,
// so the display already holds every EXIF block it will ever see; this
// is the same Uint8Array the decoder is handed, read once on the way
// past. `readExif` cannot throw — a photo with no EXIF, or one whose
// block is malformed, simply contributes no lines — because an exception
// here would reach the page's error handler and paint red over a photo
// that arrived fine.
function readMeta(index, bytes) {
  if (typeof readExif !== 'function') return;
  var lines = readExif(bytes);
  if (!lines.length) return;
  metas.set(index, lines);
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
  // decode, and scale it down to the glass in the same breath. Scaling
  // here rather than at the first draw is the whole point: a photo that
  // is scaled when it lands is a canvas by the time anything wants it,
  // and a canvas blits one to one. A Uint8Array is the Blob part older
  // Safari takes without argument; a bare ArrayBuffer is not always one.
  var bytes = new Uint8Array(buffer.slice(HEADER));
  readMeta(index, bytes);
  var blob = new Blob([bytes], { type: mime(bytes) });
  var url = URL.createObjectURL(blob);
  var photo = new Image();
  photo.onload = function () {
    URL.revokeObjectURL(url);
    // Only now is the want spent. Until the bitmap exists the index is
    // still marked, so a photo that takes a second to decode is not read
    // off the disk again on the next tick.
    delete asked[index];
    cache.set(index, scaleFor(photo));
    trim();
    // Paint when the photo that just landed is the one on the glass, or
    // the one coming into the gap — which is the same test, since the
    // gap only exists in the direction the glass is being pulled.
    if (index === neighbour(view.index, pulling())) requestPaint();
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
    metas.clear();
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
  // A travel in flight would land on a photo the new order does not put
  // there, so the glass settles where it is instead.
  drag = null;
  slide = null;
  requestPaint();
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
  metas.clear();
  asked = {};
  waitingSince = 0;
  // Same reason as on a welcome: the positions have moved under the
  // glass, so nothing half-finished can be trusted to land right.
  drag = null;
  slide = null;
  requestPaint();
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
    requestPaint();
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
// not weighted equally. A drag locks to whichever axis leads first and
// the horizontal one pulls the photo with the finger, live, so the glass
// is already part-way through the move before the finger lifts. A
// vertical drag has to out-lead the horizontal by LEAD before it shows or
// hides the plate. Between the two bars a drag does nothing rather than
// guessing, which is the cheap way to be wrong about an ambiguous swipe.
// ---------------------------------------------------------------

function onTouchStart(event) {
  if (event.touches.length !== 1) {
    drag = null;
    return;
  }
  // A finger landing mid-travel takes the photo out of the glass's hands:
  // the travel is dropped rather than committed, so what the finger pulls
  // is the photo that is actually on the glass.
  slide = null;
  var first = event.touches[0];
  drag = {
    x0: first.clientX,
    y0: first.clientY,
    dx: 0,
    dy: 0,
    // Settled once and then held, so a drag that starts level and turns
    // does not change its mind halfway across the glass.
    axis: null,
    vx: 0,
    lastX: first.clientX,
    at: now(),
  };
  // The travel that was dropped above leaves the glass holding a photo
  // part-way across, and the state now says zero. Say so now rather than
  // let a finger that lands and then holds still stare at it.
  requestPaint();
}

// `touch-action: none` is iOS 13 and later, so on the iPad 2 Safari still
// owns the gesture: a drag that it reads as a pan ends the touch with
// touchcancel instead of touchend, and the swipe never arrives. Claiming
// touchmove here is what makes the drag ours on iOS 9 — and it is also
// where the photo follows the finger, since a drag that is only read at
// the end cannot pull anything.
function onTouchMove(event) {
  event.preventDefault();
  if (!drag || event.touches.length !== 1) return;
  var first = event.touches[0];
  var x = first.clientX;
  var y = first.clientY;
  var t = now();
  if (t > drag.at) {
    // Smoothed, so one jittery sample does not decide a flick.
    drag.vx = drag.vx * 0.6 + ((x - drag.lastX) / (t - drag.at)) * 0.4;
  }
  drag.lastX = x;
  drag.at = t;
  drag.dx = x - drag.x0;
  drag.dy = y - drag.y0;
  // No further than the photo it is pulling can travel: past a whole
  // pitch there is nothing left to show.
  var limit = pitch();
  if (drag.dx > limit) drag.dx = limit;
  else if (drag.dx < -limit) drag.dx = -limit;
  if (drag.axis === null) {
    if (Math.abs(drag.dx) >= LOCK && Math.abs(drag.dx) >= Math.abs(drag.dy)) {
      drag.axis = 'x';
    } else if (
      Math.abs(drag.dy) >= LOCK &&
      Math.abs(drag.dy) >= Math.abs(drag.dx) * LEAD
    ) {
      drag.axis = 'y';
    }
  }
  requestPaint();
}

function onTouchEnd(event) {
  if (!drag) return;
  var dx = drag.dx;
  var dy = drag.dy;
  var vx = drag.vx;
  var axis = drag.axis;
  var at = drag.at;
  drag = null;
  // Horizontal leads: a page, whatever else the finger did vertically.
  if (axis === 'x') {
    // A finger held still before it lifted has no speed to carry, however
    // fast it was moving a moment ago.
    if (now() - at > STILL) vx = 0;
    release(dx, vx);
    return;
  }
  // Vertical has to lead by more than that and clear its own longer bar.
  // Up shows the plate and down hides it, the way the Photos app does.
  if (Math.abs(dy) >= SWIPE_V && Math.abs(dy) >= Math.abs(dx) * LEAD) {
    setInfo(dy < 0);
  }
}

function onTouchCancel() {
  // The browser took the gesture, so there is no swipe to read. A photo
  // already pulled goes back where it came from rather than being left
  // half off the glass.
  if (!drag || drag.axis !== 'x') {
    drag = null;
    return;
  }
  var dx = drag.dx;
  var vx = drag.vx;
  drag = null;
  travel(0, dx, vx);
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
// It also refuses while the glass is moving or the slideshow and the
// glass disagree. `shown` can lag `view.index` after a reconnect or a
// photo that has not arrived, and a pull in flight has not decided which
// photo it is about; in either case the photo you can see is not the one
// being asked about, so there is no honest answer to "hide this one".
function settled() {
  return !drag && !slide && shown === view.index && cache.has(shown);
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
// moves the photo, trims the cache, expires the plate and notices a
// server that has stopped answering. It asks for a frame rather than
// drawing one, like everything else here. A photo travelling keeps
// asking for frames of its own and stops the moment it lands.
setInterval(tick, TICK);