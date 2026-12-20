'use strict';

// ---------------------------------------------------------------
// Photo frame client.
//
// The server is a catalog: it hands over the bytes of whichever photo a
// display asks for, and nothing else. Everything else happens here. This
// page keeps its own clock, its own place in the library, its own order for
// it and its own cache, so a display that is swiping quickly is never waiting
// behind another display's render, one display moving on never drags the
// others with it, and a wall rearranged on a phone leaves the photo in the
// hallway exactly where it was.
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

// How far back to ask for photos, in slides. Two: one because that is
// the photo a swipe back pulls in — and it has to be asked for *before*
// the swipe, not when it starts. A want that leaves with the finger
// spends its first few hundred milliseconds on a wire and a decode with
// the gap already open and black behind the photo being pulled.
//
// And two rather than one because the pinch opens a wall of six tiles,
// and six is this window: the photo on the glass, two behind it, three
// ahead. A wall made of what is already held is a wall that arrives
// instantly, which is the whole reason the grid is six rather than a
// scrolling thing that fetches as it goes.
//
// Both neighbours are wanted whichever way the glass happens to be
// pointing: by the time a drag has locked to an axis there is no time
// left to fetch anything, and a display that only asks for the photo it
// is about to be pulled towards is a display that always waits for it.
var BEHIND = 2;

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

// ---------------------------------------------------------------
// The wall of six
//
// Pinching two fingers together pulls the glass out to a wall of the six
// photos it already holds; spreading them puts one back. See `zoom`.
// ---------------------------------------------------------------

// Tiles on the wall: the prefetch window, which is the design rather than
// a coincidence. Six reads as a wall where seven reads as a row with an
// orphan, and deriving it from the window is what guarantees every tile is
// a photo that is already decoded — so opening the wall costs no wire at
// all, and neither does choosing one. Widen the window and the wall widens
// with it; the tiles stay full-size either way.
var TILES = BEHIND + 1 + AHEAD;

// How much further apart, or closer together, the two fingers have to
// travel before they have covered the whole way between one photo and the
// wall — as a fraction of where they started. Half, which is about how
// far a thumb and a finger will comfortably go on a glass.
var SPREAD = 0.5;

// Where a released pinch decides. Past it the glass commits to wherever
// it was heading; short of it the pinch was a wobble and springs back,
// which is the same forgiveness a short pull across the glass has.
var ZOOM_COMMIT = 0.5;

// Two fingers nearer than this are a smudge, not a pinch.
var MIN_TOUCH = 24;

// How long the wall takes to travel the rest of the way once the fingers
// leave it. Between the pull's 150 and 300ms: long enough to read as the
// glass moving, short enough that nobody thinks it has stopped.
var ZOOM_MS = 260;

// How far the wall fades up over the black as the pinch opens, as a
// fraction of the pinch. It is finished well before the photo has
// finished shrinking so that the two cross over rather than trading
// places in one frame, which is what makes the wall look like it was
// always behind the photo rather than drawn after it.
var SHEET_IN = 0.55;

// A finger that travels less than this, and lifts within this, chose
// something rather than swiping at the wall.
var TAP = 12;
var TAP_MS = 400;

// The wall takes itself back to being a frame once the viewer has
// stopped, the way the plate does. It holds for as long as a swipe holds
// the slideshow — one knob for "a person is looking at this" — with a
// floor, since `PHOTO_PAUSE=0` would otherwise hand the wall straight
// back before anyone could read a tile.
var BROWSE_MIN = 30 * 1000;

// How often the clock is read. The interval is at least a second, so
// half a second is fine enough to move on promptly, and it is also what
// notices the plate expiring and a photo that never turns up.
var TICK = 500;

// How long the photo on screen may be missing before the glass says so.
// A photo normally arrives in milliseconds, so half a minute means the
// server is up and not answering.
var STALL = 30 * 1000;

// Frame header: the photo's id, little endian.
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

// What the server told us, plus the place and the clock this display keeps
// for itself. `changedAt` is when the current photo went up and `pausedUntil`
// when a swipe's hold ends; the next advance is derived from those two, so
// there is no countdown left to drift. `index` is a place in `order` rather
// than a photo: see the listing below, which is why one number can mean two
// orders at once.
var view = {
  seed: 0,
  interval_ms: 0,
  pause_ms: 0,
  thumbs: false,
  index: 0,
  changedAt: 0,
  pausedUntil: 0,
};
var loaded = false; // true once the server has said what it has
var infoUntil = 0; // when the plate takes itself down, 0 while it is off
var infoBox = document.querySelector('#info');
// The library, as the server named it, in the order the server chose:
// `{i, n}` per photo, every photo, once, in the welcome. Names for photos
// that have never been fetched is what lets the wall say what it is showing
// and lets a sort happen without fetching anything to read.
var listing = [];
// The ids in the order *this* display is showing them — a rearrangement of
// `listing`, and the only thing a position means anything against. Two
// displays over the same library can be in different orders here, which is
// the whole point: rearranging a wall on a phone leaves the photo in the
// hallway where it was.
var order = [];
// id -> its place in `order`. Rebuilt whenever `order` is, so asking how far
// a held photo is from the one on the glass is one lookup rather than a
// search on the frame path.
var place = {};
// Which of `SORTS` is in force. Not sent anywhere: the order is this
// display's business.
var sort = 0;
// id -> bitmap scaled for this glass. Keyed by id and not by position, so a
// sort, a hide, or a display next door choosing a different order cannot
// make a held bitmap name the wrong picture.
var cache = new Map();
// id -> a small copy, loaded over HTTP, for the wall and nothing else. The
// wall is the one place this frame wants six pictures at once rather than
// one, and a thumbnail is a kilobyte where a keeper is a megabyte — so a
// tile can be filled without waiting on the prefetch window at all. The
// glass never draws from here: a photo you are looking at is the file.
var thumbs = new Map();
// Ids whose small copy has been asked for, whether it came back or not. A
// library with no thumbnails is ordinary, and without this a wall would ask
// again for every missing one on every frame it repaints.
var thumbAsked = {};
// id -> file name, filled in from the listing rather than one photo at a
// time, so the plate has a name for a photo nobody has ever asked for.
var names = {};
// id -> the EXIF lines read off its bytes. Held beside `names` and cleared
// with it: both are a few strings per photo, and both are only ever read for
// the photo on the glass.
var metas = new Map();
// Ids asked for and not yet answered. An entry is dropped when the photo
// arrives, so this stays small; one that will not decode is left here
// instead, which is what stops a broken file being read off the disk again
// on every tick.
var asked = {};
// When the photo on screen went missing, 0 while it is there.
var waitingSince = 0;
var shown = -1; // id painted right now
// A finger on the glass pulling the photo sideways, and the travel the
// glass is heading into once that finger lifts. Both are null whenever
// the slideshow is simply showing a photo, which is most of the time.
var drag = null;
var slide = null;
// How far the glass is out towards the wall, and — like the pull — only
// ever one number. It is the fingers' spread while two of them are down,
// an eased travel while the wall is landing, and 0 or 1 in every moment
// between. "Browsing" is derived from it (see `browsing()`), so there is
// no mode flag left to disagree with what the glass is actually showing.
var zoom = 0;
// Two fingers on the glass: where they started, and the wall they have
// reached so far. Null whenever there are not two fingers down.
var pinch = null;
// The wall travelling the rest of the way with no finger on it.
var zooming = null;
// The six photos baked into one canvas the size of the glass, and whether
// what is in it is still true. Baked rather than drawn per frame for the
// reason `scaleFor` exists: see `bake`.
var sheet = null;
var sheetDirty = true;
// The six cells the sheet was baked into, kept so a tap can be answered
// with the same arithmetic that drew them.
var sheetCells = [];
// A finger resting on the glass in the wall, waiting to find out whether
// it is a choice or a swipe.
var tap = null;
// When a hand last touched the wall, 0 while it is not on screen. The
// idle hold counts from here.
var touchedAt = 0;
var socket = null;
var hideButton = document.querySelector('#hide');

// ---------------------------------------------------------------
// The library, and the order this display puts it in
//
// The server hands over one order — the hashed shuffle — and every name.
// Sorting is therefore whatever the reading side wants, which is what keeps a
// wall private: the server answers for ids, and a phone rearranging its own
// list cannot move the photo hanging in the hallway.
// ---------------------------------------------------------------

// The orders the wall offers. `shuffle` is the order the server sent. The
// other two sort by name, which is a capture timestamp for a `photo-collect`
// library — its `final/` is named for when the photo was taken, and the stem
// sorts chronologically by design — and plain alphabetical for any other
// tree. Neither is a lie, and it is the only date a frame can know without
// opening forty thousand JPEGs to read one tag out of each.
var SORTS = ['shuffle', 'oldest', 'newest'];

// How many photos there are: the length of the order rather than a number
// kept next to it, so the two cannot disagree about how big the library is.
function count() {
  return order.length;
}

// The id at a place in this display's order.
function at(position) {
  return order[position];
}

// The id of the photo the slideshow is on, or -1 when there is nothing.
function current() {
  var id = order[view.index];
  return id === undefined ? -1 : id;
}

// Rebuilds `order` from `listing` under the sort in force, and `place` from
// the result. Done wholesale rather than spliced, and it is affordable: two
// thousand short strings sort in milliseconds, and a person changes the order
// far less often than the frame paints.
//
// `stayOn` is the photo the glass is showing, and the index is left pointing
// at it: a place means nothing once the order has moved, so this is the one
// moment all three callers want the same thing — a sort, a photo leaving, a
// socket coming back. A photo no longer in the list leaves the index where it
// was, which is now whatever slid into that place.
function applySort(stayOn) {
  order = listing.map(function (entry) {
    return entry.i;
  });
  if (sort !== 0) {
    order.sort(function (a, b) {
      var x = names[a] || '';
      var y = names[b] || '';
      // Names are not unique in the loosest sense — two folders, the same
      // file name — so the id settles anything the name cannot, and the
      // order stays the same one on every display.
      if (x === y) return a < b ? -1 : 1;
      return (x < y ? -1 : 1) * (sort === 1 ? 1 : -1);
    });
  }
  place = {};
  for (var i = 0; i < order.length; i++) place[order[i]] = i;
  if (place[stayOn] !== undefined) view.index = place[stayOn];
  if (view.index >= order.length) view.index = 0;
  // With the index back in the new order the distance rule has a new answer,
  // so this is the moment to apply it: after a sort the six tiles are six
  // different photos, and the window the old order held is over the line.
  // Trimming before the index is settled would throw away the photos about
  // to be asked for, which is the opposite of the point.
  trim();
}

// The wall's sort control: the next order under the same photo. Staying put
// is the whole reason the wire speaks ids — under positions this would have
// been a different picture, and the glass would blink for no reason.
function nextSort() {
  var was = current();
  // Rearranging the wall is somebody still looking at it, and a mouse gets
  // here without a touch ever setting `touchedAt`.
  touchedAt = now();
  sort = (sort + 1) % SORTS.length;
  applySort(was);
  invalidateSheet();
  prefetch();
  requestPaint();
}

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
  // The baked wall is the size of the glass it was baked for, and no
  // longer correct.
  invalidateSheet();
  requestPaint();
}

function paint() {
  // What belongs on the glass is settled here rather than by each
  // caller, so no path can forget it.
  reveal();
  g.fillStyle = '#000000';
  g.fillRect(0, 0, W, H);
  // One reading of the pinch, so the wall and the photo on it cannot
  // disagree about how far apart they are.
  var z = zoomNow();
  if (z === 0) {
    drawPhoto();
  } else {
    // Rebake only with nothing moving. A bake is six blits, and six blits
    // in the middle of a pinch is exactly the frame cost this file goes
    // out of its way to avoid everywhere else; a wall that fills in a
    // moment after the fingers leave it is the cheap version of that, and
    // it is the one that runs.
    if (sheetDirty && !pinch && !zooming) bake();
    drawWall(z);
  }
  drawOverlays();
  renderChrome();
  renderInfo();
}

// True while the photo on screen has been wanted and nothing came. The
// clock keeps turning either way, so this is the only sign left that the
// server has stopped answering.
function stalled() {
  return waitingSince !== 0 && now() - waitingSince >= STALL;
}

// The photo to draw: the one the slideshow is on once it has arrived, and
// otherwise the last one that did. Without this the position moves on while
// the glass keeps the old photo, because a photo already held is never asked
// for again and so never repaints.
function reveal() {
  var id = current();
  if (cache.has(id)) shown = id;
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
      else if (count() === 0) hint('No photos');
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
  drawSlide(current(), off);
  drawSlide(at(neighbour(view.index, dir)), off + dir * pitch());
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
function drawSlide(id, dx) {
  var frame = cache.get(id);
  if (!frame) return;
  var r = fitRect(frame, 0, 0, W, H);
  // Snapped to whole device pixels. A blit that lands on the pixel grid is
  // a copy; one that lands between pixels is resampled, every pixel of it.
  // The price is that a drag moves in whole device pixels rather than
  // continuously — one pixel at DPR 1, half a CSS pixel at DPR 2 — which
  // reads as crispness rather than as stepping.
  r.x = snap(r.x + dx);
  r.y = snap(r.y);
  g.drawImage(frame, r.x, r.y, r.w, r.h);
}

// A photo at the largest size that fits a box, centred in it. Nothing
// letterboxes on the way here, which is why a portrait shot fills a
// portrait screen instead of arriving with bars baked in — and why a tile
// keeps the same shape as the photo it will become when it is opened.
function fitRect(frame, x, y, w, h) {
  var scale = Math.min(w / frame.width, h / frame.height);
  var dw = frame.width * scale;
  var dh = frame.height * scale;
  return { x: x + (w - dw) / 2, y: y + (h - dh) / 2, w: dw, h: dh };
}

// Snapped to the device pixel grid. See `drawSlide`.
function snap(v) {
  return Math.round(v * DPR) / DPR;
}

// The easing everything that travels uses: leaves at the speed it
// arrived with and slows into place, which is what a photo roll does.
function easeOut(t) {
  var k = 1 - t;
  return 1 - k * k * k;
}

// Everything that is not the photo goes here, drawn over it: captions, a
// clock, a border, a fade. It runs on every repaint, so keep it cheap;
// anything animated asks for a frame from `requestPaint` and is redrawn
// here. Text that wants to be selectable belongs in the HTML overlay
// instead, not the canvas.
function drawOverlays() {}

// The hide button belongs to one photo. Over a wall of six there is no
// single photo to hide, so the × goes away with the glass rather than
// sitting there asking a question nothing can answer. Written only when
// it changes, like the plate.
function renderChrome() {
  var off = browsing();
  if (hideButton.hidden !== off) hideButton.hidden = off;
}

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
    names[current()] || '(no photo)',
    (view.index + 1) + ' of ' + count() + ' \u2022 ' + SORTS[sort] +
      (view.pausedUntil > now()
        ? ' \u2022 paused'
        : ' \u2022 ' + Math.round(view.interval_ms / 1000) + 's'),
  ];
  if (stalled()) lines.push('no answer from the server');
  var meta = metas.get(current());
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
  // The wall is a detour, not a destination. Like the plate it takes
  // itself away once whoever opened it has stopped, and the frame goes
  // back to being a frame — travelling rather than cutting, so a wall left
  // alone closes exactly the way a spread would have closed it. Checked
  // only when the wall is settled: a wall still moving is a wall somebody
  // has only just let go of, and it should finish wherever it was going.
  if (atWall() && touchedAt !== 0 &&
      t - touchedAt >= Math.max(view.pause_ms, BROWSE_MIN)) {
    closeWall();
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
  // Browsing holds the slideshow the way a finger on the glass does:
  // somebody in the wall is choosing, which is not the frame showing.
  if (count() !== 0 && view.interval_ms !== 0 && !drag && !slide &&
      !held && !browsing()) {
    var behind = Math.floor((t - view.changedAt) / view.interval_ms);
    if (behind > 0) {
      view.changedAt += behind * view.interval_ms;
      advance(behind);
    }
  }
  var missing = !cache.has(current());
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

// The place `delta` away from `place`, wrapping in both directions, so
// paging back from the first photo lands on the last. A place in this
// display's order, which is the only order these hands know.
function neighbour(from, delta) {
  var n = Math.max(1, count());
  return ((from + delta) % n + n) % n;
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
  return slide.from + (slide.to - slide.from) * easeOut(t);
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
  // The wall is a picture of the window, so a swipe that moves the window
  // has to say so like every other path that moves the index. Without this
  // a swipe is the one change the sheet is never told about: `bake` runs
  // when the sheet is dirty, the arrival that would have dirtied it is a
  // photo already held, and the wall opens on the six photos from before
  // the swipe with the outline still on the one the glass left behind.
  invalidateSheet();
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
  if (zooming && now() - zooming.at >= zooming.ms) {
    zoom = zooming.to;
    zooming = null;
    // The idle hold counts from the last finger on the wall, and a closed
    // wall has no hold left to count.
    if (zoom === 0) touchedAt = 0;
  }
  paint();
  // A photo still travelling asks for the next frame itself. A finger on
  // the glass does not: it is repainted by the touchmove that moved it,
  // and a drag held still costs nothing. A wall in flight is the same
  // story as a photo in flight, and stops asking the moment it lands.
  if (slide || zooming) requestPaint();
}

// Moves the slideshow on by `delta` photos, with nothing moving: the
// index changes and the glass swaps as soon as the photo is there to be
// drawn. A display that slept through its own intervals lands the same
// way as one that watched the clock, and an hour of slides is never
// animated.
function advance(delta) {
  view.index = neighbour(view.index, delta);
  // The wall marks which cell the slideshow is on, so a clock advance or a
  // key press moves that mark too.
  invalidateSheet();
  prefetch();
}

// Paging by key. It moves this display only: whatever other glass is on
// the wall keeps its own place.
function page(delta) {
  if (count() === 0 || drag || slide) return;
  // On the wall, paging by key is the outline moving from cell to cell:
  // somebody is choosing, so the wall's own idle hold counts from here.
  if (browsing()) touchedAt = now();
  advance(delta);
  hold();
  // Ask at once rather than at the next tick, so the photo is the first
  // thing on the wire.
  prefetch();
  // And repaint at once, because a photo already held needs no wire at
  // all: without this the glass waits for the half-second tick to notice
  // the index moved.
  requestPaint();
}

// A person is looking at this one. The slideshow holds for `pause_ms` and
// the photo gets its full interval when the hold ends — the same hold
// whether it came from a finger pulling a photo, a tap on a cell, or the
// wall handing the glass back.
function hold() {
  view.pausedUntil = now() + view.pause_ms;
}

// The finger has left the glass. A pull past a third of the way across,
// or a fast enough flick, hands the photo over; anything else springs
// back to where it came from.
function release(dx, vx) {
  var dir = dx < 0 ? 1 : -1;
  if (Math.abs(dx) < 1) dir = vx < 0 ? 1 : -1;
  var over = Math.abs(dx) >= pitch() * COMMIT || Math.abs(vx) >= FLICK;
  travel(over ? dir : 0, dx, vx);
  if (over) hold();
}

// ---------------------------------------------------------------
// The wall of six
//
// One number, exactly like the pull: `zoom` is 0 on a single photo and 1
// on a wall of the six this display is holding, and everything else is
// derived from it. Pinching the fingers together raises it, spreading
// them lowers it, and a release past halfway hands it the rest of the way
// on an ease.
//
// The wall is drawn as one canvas, baked once, and the photo the pinch
// started from rides on top of it between its own cell and the full
// glass. So the two ends of the animation are the two stills the viewer
// already knows — a photo, and a wall it is sitting in — and everything
// in between is one unscaled blit plus one photo moving.
// ---------------------------------------------------------------

// Any part of the pinch, at rest or in flight. Paging and the wall are
// never both possible, and this is the single test that keeps them apart.
function browsing() {
  return zoom !== 0 || pinch !== null || zooming !== null;
}

// The wall, settled, with no finger on it: the only moment a tap on a
// cell means anything.
function atWall() {
  return zoom === 1 && !pinch && !zooming;
}

// Where the pinch is right now: the fingers' own while they are down, the
// ease's while it runs, and the settled number otherwise.
function zoomNow() {
  if (pinch) return pinch.zoom;
  if (!zooming) return zoom;
  var t = (now() - zooming.at) / zooming.ms;
  if (t >= 1) return zooming.to;
  return zooming.from + (zooming.to - zooming.from) * easeOut(t);
}

// Sends the wall to `to` from `from`. By default `from` is wherever the wall
// is right now — the fingers' own spread, the ease mid-flight, or the settled
// number — because the keyboard has to grab an animation where it actually
// is. Starting from the settled number makes `Esc` a no-op while the wall is
// still opening: `zoom` is 0 until the travel lands, so asking to go to 0
// looks like it is already there.
function zoomTo(to, from) {
  if (from === undefined) from = zoomNow();
  zoom = from;
  if (from === to) return;
  zooming = { from: from, to: to, at: now(), ms: ZOOM_MS };
  requestPaint();
}

// The wall without a pinch, for a device with no second finger: a keyboard
// opening it and a mouse choosing from it. Same six photos, same bake at
// rest, same ease in — the gesture is only one of the drivers of `zoom`.
function openWall() {
  if (count() === 0) return;
  setInfo(false);
  if (sheetDirty) bake();
  touchedAt = now();
  zoomTo(1);
}

// Back to being a frame. The photo the glass comes back to gets its time
// the way it does after a swipe — which is what both paths want: a spread
// closes on the photo somebody was just looking at, an idle close on the
// one that was up when the wall opened, and a tap on the cell it chose.
function closeWall() {
  hold();
  zoomTo(0);
}

// Drop every hand off the glass: a pull, a travel, a pinch, a wall.
// Anything in flight belongs to a library that has just changed under it,
// and a wall baked from six photos whose positions have moved is a wall of
// six wrong photos.
function dropGestures() {
  drag = null;
  slide = null;
  pinch = null;
  tap = null;
  zooming = null;
  zoom = 0;
  touchedAt = 0;
  invalidateSheet();
}

// The six photos the wall is made of: this one, the two before it and the
// three after — the prefetch window and nothing else, which is the point.
// The same `neighbour` paging walks, so the two cannot drift apart: at the
// ends of the library the wall wraps the way a swipe does, and every tile is
// a photo `prefetch` has already asked for and `trim` has no reason to drop.
// Clamping the run instead would put two tiles on the wall that nothing ever
// asked for — black, and closed to a tap, for as long as the display sat on
// the first photo or the last. Nothing repeats, because the count is capped
// at the size of the library: a seam is what wraps buys, not a duplicate.
// Ids rather than places, because the cells, the taps and the cache all speak
// ids.
function tiles() {
  var list = [];
  if (count() === 0) return list;
  var n = Math.min(TILES, count());
  for (var i = 0; i < n; i++) {
    list.push(at(neighbour(view.index, i - BEHIND)));
  }
  return list;
}

// How much of the bottom of the wall belongs to the sort word. It is the
// only chrome the wall carries, and it is a tap target rather than a label,
// so it gets a height a thumb can land on instead of a line of text.
function stripH() {
  return Math.max(34, Math.round(H * 0.07));
}

// Three across in landscape, two in portrait, so a tile is close to square
// either way and the wall is one screen with nothing to scroll. The old glass
// gets 341×384 tiles in landscape, which is where the size comes from: big
// enough to tell two holiday snapshots apart at arm's length, small enough
// that six fit without asking the server for anything.
function cells(list) {
  var cols = W >= H ? 3 : 2;
  var rows = Math.ceil(list.length / cols);
  var pad = Math.max(4, Math.round(Math.min(W, H) * 0.012));
  var box = H - stripH();
  var cw = (W - pad * (cols + 1)) / cols;
  var ch = (box - pad * (rows + 1)) / rows;
  var out = [];
  for (var i = 0; i < list.length; i++) {
    out.push({
      id: list[i],
      x: pad + (i % cols) * (cw + pad),
      y: pad + Math.floor(i / cols) * (ch + pad),
      w: cw,
      h: ch,
    });
  }
  return out;
}

// A tile's small copy, and the one request it costs.
//
// The URL is the photo's own relative path under `/thumbs/`, which is where
// the server put it and the only mapping that survives a tree with
// subfolders. Each part is escaped on its own so a separator stays a
// separator, and `/thumbs/` decodes each part again — a space has to become
// `%20` to cross the wire and a space again before it names a file.
//
// Nothing waits on the answer. A tile with a small copy draws it, a tile
// without one draws the full photo it happens to hold or stays black exactly
// as it always did, and a thumbnail that is not there is never asked for
// twice.
function thumbUrl(name) {
  var parts = String(name).split('/');
  for (var i = 0; i < parts.length; i++) {
    parts[i] = encodeURIComponent(parts[i]);
  }
  return '/thumbs/' + parts.join('/');
}

function askThumb(id) {
  if (!view.thumbs || thumbAsked[id]) return;
  var name = names[id];
  if (!name) return;
  thumbAsked[id] = true;
  var photo = new Image();
  photo.onload = function () {
    thumbs.set(id, photo);
    invalidateSheet();
    requestPaint();
  };
  photo.src = thumbUrl(name);
}

// The six photos baked into one canvas the size of the glass.
//
// Same trade `scaleFor` makes, for the same reason: a pinch is an
// animation, and an animation may not lay out and resample six photos on
// every frame of itself. Baking spends those six blits once, at the
// moment the second finger lands — the glass is at rest then, which is
// the only moment this file is willing to pay in — and every frame after
// costs the one blit `drawWall` makes of a bitmap that is already the
// size it is being drawn at.
//
// Photograph names are deliberately not in here: the wall is photographs,
// and the name of the one you are on is what the plate is for. The one word
// it does carry is the sort, at the bottom. A photo that has not arrived is
// black until the next bake, which happens as soon as the fingers leave the
// glass.
function bake() {
  var list = tiles();
  sheetCells = cells(list);
  if (!sheet) sheet = document.createElement('canvas');
  sheet.width = Math.max(1, Math.round(W * DPR));
  sheet.height = Math.max(1, Math.round(H * DPR));
  var sg = sheet.getContext('2d');
  sg.setTransform(DPR, 0, 0, DPR, 0, 0);
  sg.fillStyle = '#000000';
  sg.fillRect(0, 0, W, H);
  for (var i = 0; i < sheetCells.length; i++) {
    var cell = sheetCells[i];
    // The small copy if there is one and the held photo otherwise. Either
    // way a tile is a decoded bitmap laid into a box, and a bake is the one
    // moment the frame is willing to pay for it. Asking only when there is
    // nothing to draw keeps the wire quiet: a wall of six photos already in
    // hand costs nothing extra, and one rearranged by a sort fetches the six
    // small copies it needs and no more.
    var frame = thumbs.get(list[i]) || cache.get(list[i]);
    // A photo that has not arrived gets nothing at all: no card, no name,
    // the black the rest of the glass is already. The wall is six
    // photographs on a black background and the ones that are not there yet
    // are simply not there.
    if (!frame) {
      askThumb(list[i]);
      continue;
    }
    sg.fillStyle = '#0b0b0b';
    sg.fillRect(cell.x, cell.y, cell.w, cell.h);
    var r = fitRect(frame, cell.x, cell.y, cell.w, cell.h);
    sg.drawImage(frame, snap(r.x), snap(r.y), r.w, r.h);
    if (list[i] === current()) {
      // The photo the slideshow is on, marked rather than centred: with
      // six there is no middle cell to put it in.
      sg.strokeStyle = 'rgba(255, 255, 255, 0.8)';
      sg.lineWidth = 2;
      sg.strokeRect(
        snap(cell.x + 1),
        snap(cell.y + 1),
        snap(cell.w - 2),
        snap(cell.h - 2)
      );
    }
  }
  // The sort, which is the only word on the wall and doubles as the control
  // that changes it: `chooseAt` reads a tap here before it reads a cell.
  // Baked rather than drawn per frame so a pinch never lays out text.
  sg.fillStyle = '#6a6a6a';
  sg.font = Math.max(12, Math.round(Math.min(W, H) / 42)) +
    'px system-ui, sans-serif';
  sg.textAlign = 'center';
  sg.textBaseline = 'middle';
  sg.fillText(SORTS[sort], W / 2, H - stripH() / 2);
  sheetDirty = false;
}

// The wall, and the one photo still travelling across it.
function drawWall(z) {
  if (!sheet) bake();
  if (sheet) {
    g.globalAlpha = z < SHEET_IN ? z / SHEET_IN : 1;
    // Drawn at the size it was baked at, which is the glass: a copy, not
    // a resample. This is the only wall draw any frame makes.
    g.drawImage(sheet, 0, 0, W, H);
    g.globalAlpha = 1;
  }
  drawZoom(shown, z);
}

// The photo the pinch grew out of, riding between its cell and the whole
// glass. It uses the same fit maths as `drawSlide` and as the tile in the
// sheet, so at `zoom === 1` it lands exactly over the cell the sheet drew
// for it and the handover between the two is invisible.
function drawZoom(id, z) {
  var frame = cache.get(id);
  if (!frame) return;
  var cell = cellOf(id);
  var to = cell
    ? fitRect(frame, cell.x, cell.y, cell.w, cell.h)
    : fitRect(frame, W / 2, H / 2, 0, 0);
  var big = fitRect(frame, 0, 0, W, H);
  // A photo the wall is not showing — the one still on the glass after a
  // hide, say — has no cell to travel into, so it fades instead.
  var alpha = cell ? 1 : 1 - z;
  if (alpha <= 0) return;
  if (alpha < 1) g.globalAlpha = alpha;
  g.drawImage(
    frame,
    snap(big.x + (to.x - big.x) * z),
    snap(big.y + (to.y - big.y) * z),
    Math.max(1, big.w + (to.w - big.w) * z),
    Math.max(1, big.h + (to.h - big.h) * z)
  );
  if (alpha < 1) g.globalAlpha = 1;
}

function cellOf(id) {
  for (var i = 0; i < sheetCells.length; i++) {
    if (sheetCells[i].id === id) return sheetCells[i];
  }
  return null;
}

// The wall is a picture of a moment, and anything can change it: a photo
// arriving, a photo leaving, the order changing, the position moving, the
// glass resizing. Rather than track which, every one of them says this and
// the next still frame rebakes.
function invalidateSheet() {
  sheetDirty = true;
}

// A tap chose a cell. Opening it is a page plus a hold, exactly as a swipe
// would have done it, and the wall closes back over it on the same ease a
// spread would have used.
//
// Only a cell with a picture in hand can be opened. The wall is a picture of
// what this display is holding, and a black tile is a photo that has not
// arrived yet — opening it anyway would close the wall over nothing, leave
// `drawZoom` with no bitmap to ride back, and let `reveal` quietly settle on
// a neighbour, so the viewer taps one photo and lands on another with no word
// about why. Refusing and staying on the wall is the honest half of that: the
// photo is already on the wire (`prefetch` walks the whole window), so the
// tile fills in and the same tap works a moment later. This happens most
// right after a sort, when the six tiles are six photos that were never in
// the old window.
function openCell(id) {
  if (!cache.has(id)) return;
  var to = place[id];
  if (to === undefined) return;
  if (to !== view.index) {
    view.index = to;
    invalidateSheet();
    // Ask now rather than at the next tick: the tile that is about to fill
    // the glass is the one photo that should already have been on the wire.
    prefetch();
  }
  closeWall();
}

// What a tap landed on: the sort strip first, then the cells. Six tests and
// one band, on a gesture that happens when a person decides something.
function chooseAt(x, y) {
  if (y >= H - stripH()) {
    nextSort();
    return;
  }
  for (var i = 0; i < sheetCells.length; i++) {
    var cell = sheetCells[i];
    if (x >= cell.x && x <= cell.x + cell.w && y >= cell.y &&
        y <= cell.y + cell.h) {
      openCell(cell.id);
      return;
    }
  }
}

// ---------------------------------------------------------------
// Photos
// ---------------------------------------------------------------

// Asks for the photo on screen, the two before it and the three after.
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
  if (count() === 0) return;
  askFor(at(view.index));
  for (var d = -BEHIND; d <= AHEAD; d++) askFor(at(neighbour(view.index, d)));
}

// One photo onto the wire, unless it is already held or already asked
// for. Asking twice for the same id is free, which is why `prefetch` can
// name the photo on the glass and then walk the whole window over it.
function askFor(id) {
  if (id === undefined || cache.has(id) || asked[id]) return;
  // Only marked once it is actually on the wire: a want that never
  // left would otherwise sit in `asked` until the socket came back.
  if (send({ type: 'want', id: id })) asked[id] = true;
}

// What the file says about itself, read out of the bytes that just
// arrived. The server sends a photo untouched and looks at none of it,
// so the display already holds every EXIF block it will ever see; this
// is the same Uint8Array the decoder is handed, read once on the way
// past. `readExif` cannot throw — a photo with no EXIF, or one whose
// block is malformed, simply contributes no lines — because an exception
// here would reach the page's error handler and paint red over a photo
// that arrived fine.
function readMeta(id, bytes) {
  if (typeof readExif !== 'function') return;
  var lines = readExif(bytes);
  if (!lines.length) return;
  metas.set(id, lines);
  if (id === current()) renderInfo();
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
  var id = head.getUint32(0, true);
  // A hide may have landed while this was being read, so the id can name a
  // photo that is no longer there. Anything not asked for is not ours to
  // keep — and unlike a position, an id cannot have quietly moved onto a
  // different photo in the meantime, which is the whole reason the frame can
  // afford to keep what it holds.
  if (!asked[id]) {
    delete asked[id];
    return;
  }
  // Hand the bytes to an Image so the browser's own decoder does the
  // decode, and scale it down to the glass in the same breath. Scaling
  // here rather than at the first draw is the whole point: a photo that
  // is scaled when it lands is a canvas by the time anything wants it,
  // and a canvas blits one to one. A Uint8Array is the Blob part older
  // Safari takes without argument; a bare ArrayBuffer is not always one.
  var bytes = new Uint8Array(buffer.slice(HEADER));
  readMeta(id, bytes);
  var blob = new Blob([bytes], { type: mime(bytes) });
  var url = URL.createObjectURL(blob);
  var photo = new Image();
  photo.onload = function () {
    URL.revokeObjectURL(url);
    // Only now is the want spent. Until the bitmap exists the id is
    // still marked, so a photo that takes a second to decode is not read
    // off the disk again on the next tick.
    delete asked[id];
    cache.set(id, scaleFor(photo));
    trim();
    // Paint when the photo that just landed is the one on the glass, or
    // the one coming into the gap — which is the same test, since the
    // gap only exists in the direction the glass is being pulled — or
    // when the wall is on screen, where every tile wants filling. The
    // rebake itself waits for the fingers to come off: see `paint`.
    if (id === at(neighbour(view.index, pulling())) || browsing()) {
      invalidateSheet();
      requestPaint();
    }
  };
  photo.onerror = function () {
    URL.revokeObjectURL(url);
    // Left in `asked` on purpose: a photo that will not decode is asked
    // for once and then left to stay black, rather than being read off
    // the disk again every half second for as long as the server runs.
  };
  photo.src = url;
}

// How far apart two places are, around the loop: paging forward from the
// last photo lands on the first, so the far end of the library is one page
// away rather than the whole of it.
function distance(a, b) {
  var n = Math.max(1, count());
  var d = Math.abs(a - b) % n;
  return Math.min(d, n - d);
}

// Drops photos far from the current one, in both of the shapes they are
// held in: the bitmap on the glass and the small copy the wall drew. The one
// on the glass and the one the glass is still showing always stay.
//
// The cache is keyed by id and `place` says where each id sits in this
// display's order, so a photo that has left the library has no place at all
// and falls out here without anything having to be told. That is what lets a
// hide cost one dropped entry rather than the whole cache, which is what it
// used to cost — and which is why hiding a photo on one display stopped
// blanking the others for a moment.
//
// The `thumbAsked` mark goes with it, which is what keeps that record the
// size of the window rather than the size of the library over a week of
// slideshow: a photo that comes back around asks again.
function trim() {
  var nowId = current();
  var doomed = [];
  var drop = function (frame, id) {
    if (id === nowId || id === shown) return;
    if (place[id] === undefined || distance(place[id], view.index) > KEEP) {
      doomed.push(id);
    }
  };
  cache.forEach(drop);
  thumbs.forEach(drop);
  for (var i = 0; i < doomed.length; i++) {
    cache.delete(doomed[i]);
    // Its EXIF came in with its bytes, so it goes out with them too.
    metas.delete(doomed[i]);
    thumbs.delete(doomed[i]);
    delete thumbAsked[doomed[i]];
  }
}

// ---------------------------------------------------------------
// Server messages
// ---------------------------------------------------------------

// True when a fresh listing puts different names on numbers this side has
// already seen. The seed alone does not answer that: ids are handed out in
// display order, so adding or removing a photo renumbers the photos after it
// even when the seed is pinned. A listing whose overlaps all agree — usually
// because a photo left while this display was off the wire — leaves the
// numbers it did not touch alone, and the cache can stay.
function wasRenumbered(photos) {
  for (var i = 0; i < photos.length; i++) {
    var known = names[photos[i].i];
    if (known !== undefined && known !== photos[i].n) return true;
  }
  return false;
}

function onWelcome(msg) {
  var was = current();
  // A restart usually numbers its photos afresh, so an id from an old run
  // belongs to some other file and everything held against those numbers
  // goes. The seed catches a new run, but not a run started on a changed
  // tree under a pinned `PHOTO_SEED`, so the names themselves are checked
  // too: an id this side already knows must still mean the same file. When
  // they agree, a reconnect after a hide somewhere else keeps the bitmaps it
  // has and the photograph it was looking at.
  var restart = !loaded || msg.seed !== view.seed ||
    (msg.photos ? wasRenumbered(msg.photos) : true);
  view.seed = msg.seed;
  view.interval_ms = msg.interval_ms;
  view.pause_ms = msg.pause_ms;
  view.thumbs = msg.thumbs === true;
  loaded = true;
  // The library in full. Names come from here rather than from each photo's
  // arrival, so the plate and the wall can speak of a photo nobody has ever
  // fetched — and so a sort has something to sort.
  listing = msg.photos || [];
  names = {};
  for (var i = 0; i < listing.length; i++) {
    names[listing[i].i] = listing[i].n;
  }
  applySort(was);
  if (restart) {
    // A new run, so every number means something else: nothing held can be
    // answered for, and the slideshow starts from the front rather than from
    // a place in an order that no longer exists.
    cache.clear();
    metas.clear();
    thumbs.clear();
    view.index = 0;
  }
  // Wants in flight on the old socket will never answer, so everything
  // is askable again — small copies included, since a restart is also how
  // a thumbnail folder appears and disappears.
  asked = {};
  thumbAsked = {};
  view.changedAt = now();
  view.pausedUntil = 0;
  // The wait belongs to the order that just ended; whatever is asked
  // for next starts its own clock.
  waitingSince = 0;
  // A travel in flight would land on a photo the new order does not put
  // there, so the glass settles where it is instead.
  dropGestures();
  requestPaint();
  prefetch();
}

// A photo left the library. The place it held is gone and every place after
// it has shifted — which is exactly the bookkeeping the id exists to avoid:
// the announcement names the photo, this side finds it in its own list, and
// every other bitmap held stays valid because its number never moved.
function onRemoved(id) {
  var was = current();
  // Out of the listing first: `applySort` rebuilds `order` and `place` from
  // it, so this is the one moment the two are allowed to disagree.
  for (var i = 0; i < listing.length; i++) {
    if (listing[i].i === id) {
      listing.splice(i, 1);
      break;
    }
  }
  applySort(was);
  // The photo on the glass is followed to wherever the new order put it,
  // which is a lookup rather than the arithmetic this used to do — `if the
  // gap was behind me, step back one` — and that was only ever right for a
  // display stuck in the server's order. If it was *this* photo that left,
  // `applySort` left the index where it was, and the photo behind it has
  // slid into that place.
  cache.delete(id);
  metas.delete(id);
  delete names[id];
  delete asked[id];
  // The glass was showing the photo that went: let `reveal` pick the next
  // one that is actually held rather than naming one that is not.
  if (shown === id) shown = -1;
  waitingSince = 0;
  // Same reason as on a welcome: the places have moved under the glass, so
  // nothing half-finished can be trusted to land right.
  dropGestures();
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
  else if (msg.type === 'removed') onRemoved(msg.id);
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
// Paging is the activity this frame exists for, so the gestures are not
// weighted equally. A drag locks to whichever axis leads first and the
// horizontal one pulls the photo with the finger, live, so the glass is
// already part-way through the move before the finger lifts. A vertical
// drag has to out-lead the horizontal by LEAD before it shows or hides the
// plate. Between the two bars a drag does nothing rather than guessing,
// which is the cheap way to be wrong about an ambiguous swipe.
//
// Two fingers are a different question, so they are never a page: a pinch
// opens the wall of six and a spread closes it. One finger on a wall that
// is already open taps, and taps nothing else — the wall has no paging to
// do, since everything on it is already on the glass.
// ---------------------------------------------------------------

function onTouchStart(event) {
  var n = event.touches.length;
  if (n === 2) {
    // Two fingers down means the hand has stopped paging and started
    // looking. Anything being pulled goes back where it came from rather
    // than being left half off the glass under the wall, the plate goes
    // away, and the wall is baked here — the glass is still at rest at
    // this instant, which is the only moment worth paying six blits in.
    dropPull();
    setInfo(false);
    // A finger that had landed first and was waiting to be a choice is not
    // one: two fingers are a pinch, and the coordinates it is holding are
    // now a different touch.
    tap = null;
    startPinch(event);
    return;
  }
  if (n !== 1) {
    // Three or more: nobody knows what that means. A pinch that had
    // started still goes wherever it had got to rather than freezing half
    // out, and nothing else is read.
    if (pinch) endPinch();
    // The same courtesy two fingers get: a photo half pulled goes back
    // rather than being left there with no hand on it.
    dropPull();
    tap = null;
    return;
  }
  if (browsing()) {
    // On the wall a finger waits to find out whether it is a choice. It is
    // deliberately not a `drag`: a drag is a page, and paging is what the
    // slideshow does, not this.
    drag = null;
    tap = {
      x: event.touches[0].clientX,
      y: event.touches[0].clientY,
      at: now(),
    };
    touchedAt = now();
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

// A pull let go of without being finished: back where it came from, or
// simply nowhere if it had not started moving.
function dropPull() {
  var dx = drag ? drag.dx : 0;
  drag = null;
  slide = null;
  if (dx !== 0) travel(0, dx, 0);
}

// `touch-action: none` is iOS 13 and later, so on the iPad 2 Safari still
// owns the gesture: a drag that it reads as a pan ends the touch with
// touchcancel instead of touchend, and the swipe never arrives. Claiming
// touchmove here is what makes the drag ours on iOS 9 — and it is also
// where the photo follows the finger, since a drag that is only read at
// the end cannot pull anything.
function onTouchMove(event) {
  event.preventDefault();
  if (pinch) {
    // Two fingers still down: the wall follows them. One down: whatever
    // the pinch had reached is what it reached, and it is committed or
    // springing back from here.
    if (event.touches.length === 2) movePinch(event);
    else endPinch();
    return;
  }
  if (tap) {
    touchedAt = now();
    var p = event.touches[0];
    if (p && (Math.abs(p.clientX - tap.x) > TAP ||
              Math.abs(p.clientY - tap.y) > TAP)) {
      // A finger that travels over the wall is not choosing — and it is
      // not a page either, because everything the wall shows is already on
      // the glass and there is nowhere further to pull to.
      tap = null;
    }
    return;
  }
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
  if (pinch) {
    endPinch();
    return;
  }
  if (tap) {
    var chose = tap;
    tap = null;
    // Only a wall at rest takes a choice. A wall still opening or closing
    // is a wall nobody has finished with, and a tap during it means
    // nothing yet.
    if (atWall() && now() - chose.at <= TAP_MS) chooseAt(chose.x, chose.y);
    return;
  }
  if (!drag) return;
  var dx = drag.dx;
  var dy = drag.dy;
  var vx = drag.vx;
  var axis = drag.axis;
  var liftedAt = drag.at;
  drag = null;
  // Horizontal leads: a page, whatever else the finger did vertically.
  if (axis === 'x') {
    // A finger held still before it lifted has no speed to carry, however
    // fast it was moving a moment ago.
    if (now() - liftedAt > STILL) vx = 0;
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
  // half off the glass, and a wall half open is settled the same way:
  // committed wherever it had got to, never left hanging between the two.
  if (pinch) endPinch();
  tap = null;
  if (!drag || drag.axis !== 'x') {
    drag = null;
    return;
  }
  var dx = drag.dx;
  var vx = drag.vx;
  drag = null;
  travel(0, dx, vx);
}

// The pinch itself. Two fingers, and the one number they drive.
//
// Nothing here needs the deprecated gesture events: iOS 9 hands over both
// touches, and the distance between them is the whole gesture. `zoom` is
// the fingers' own while they are down, which is what makes the wall feel
// like it is behind the photo rather than swapped in for it.

function spreadOf(a, b) {
  var dx = a.clientX - b.clientX;
  var dy = a.clientY - b.clientY;
  return Math.sqrt(dx * dx + dy * dy);
}

function startPinch(event) {
  var d = spreadOf(event.touches[0], event.touches[1]);
  if (d < MIN_TOUCH || count() === 0) {
    // Two fingers on top of each other is a smudge, and a smudge with an
    // opinion about ratios is how a wiped screen starts opening walls. And
    // an empty library has no wall to open: the word that says so belongs
    // on the photo view, not on a wall of nothing.
    pinch = null;
    return;
  }
  // Fingers landing mid-travel take the wall out of the glass's hands, the
  // same way they take a photo out of them: they pick up where it actually
  // is, not where it was heading.
  pinch = { d0: d, from: zoomNow(), zoom: zoomNow() };
  zooming = null;
  touchedAt = now();
  if (sheetDirty) bake();
  requestPaint();
}

function movePinch(event) {
  var d = spreadOf(event.touches[0], event.touches[1]);
  touchedAt = now();
  if (d < MIN_TOUCH) return;
  // Fingers coming together (a ratio under one) opens the wall; going
  // apart closes it. Half the distance they started at covers the whole
  // way, whichever way they were going.
  pinch.zoom = clamp(
    pinch.from + (1 - d / pinch.d0) / SPREAD,
    0,
    1
  );
  requestPaint();
}

function endPinch() {
  if (!pinch) return;
  var z = pinch.zoom;
  var was = pinch.from;
  pinch = null;
  // Past halfway the glass commits to wherever it was heading; short of it
  // the pinch was a wobble and springs back — the same forgiveness a short
  // pull across the glass has, for the same reason: a wrong guess about an
  // ambiguous gesture should be one nobody notices being wrong.
  var to = z >= ZOOM_COMMIT ? 1 : 0;
  // Coming back to one photo off the wall is the same courtesy as closing
  // it deliberately: the photo on the glass gets its time. A pinch that
  // never left the photo — a wobble, a sleeve across the glass — has not
  // earned two minutes of the slideshow standing still.
  if (to === 0 && was > 0) hold();
  zoomTo(to, z);
}

function clamp(v, lo, hi) {
  return v < lo ? lo : v > hi ? hi : v;
}

function onKeyDown(event) {
  if (event.key === 'Escape') {
    // The keyboard half of the pinch. Two fingers are the natural way in
    // and there is no keyboard equivalent of a second finger, and `Esc` is
    // the key that means "back" to anybody holding a keyboard — so it goes
    // to whichever of the two views is not on the glass. From a photo that
    // reads as "get me out of this full-bleed thing", which is the same
    // instinct as zooming out of it, and from the wall it reads exactly as
    // it looks.
    if (browsing()) closeWall();
    else openWall();
  } else if (event.key === 'Enter') {
    // The keyboard's tap on a cell: the outline the arrows have moved *is*
    // the choice, so this only has to stop being a wall.
    if (browsing()) closeWall();
  } else if (event.key === 'ArrowRight') page(1);
  else if (event.key === 'ArrowLeft') page(-1);
  else if (event.key === 'i' || event.key === 'I') {
    // The keyboard half of the info toggle; a touch display swipes up and
    // down instead (see onTouchEnd()). The plate names one photo, so it
    // stays down while a wall of six is up.
    if (!browsing()) toggleInfo();
  }
}

// A mouse reaching for a cell, on the same arithmetic a tap uses. iOS
// fires a click of its own a moment after a tap, and the touch path has
// already answered that one, so a device with a finger in it never comes
// through here.
function onClick(event) {
  // `ontouchstart` on its own is not enough: an iPad on iPadOS 13 and
  // later will happily tell you it is a Mac.
  if (window.ontouchstart !== undefined || navigator.maxTouchPoints > 0) {
    return;
  }
  if (!atWall()) return;
  chooseAt(event.clientX, event.clientY);
}

// ---------------------------------------------------------------
// Hiding
// ---------------------------------------------------------------

// Hiding changes the photo library itself, so it asks first: a stray tap
// on a wall display should never move a file. This display names the photo
// it is looking at, and every display is told which photo left.
//
// It also refuses while the glass is moving or the slideshow and the glass
// disagree. `shown` can lag the current photo after a reconnect or a photo
// that has not arrived, and a pull in flight has not decided which photo it
// is about; in either case the photo you can see is not the one being asked
// about, so there is no honest answer to "hide this one". Both sides of that
// comparison are ids, which is what makes the question well-posed at all.
function settled() {
  return (
    !browsing() &&
    !drag &&
    !slide &&
    shown === current() &&
    cache.has(shown)
  );
}

function onHideClick() {
  if (!settled()) return;
  var id = current();
  if (!window.confirm('Hide ' + (names[id] || 'this photo') + '?')) {
    return;
  }
  send({ type: 'hide', id: id });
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
// The wall's way in without a second finger. See `onClick`.
canvas.addEventListener('click', onClick, false);

resize();
connect();
// The slideshow lives here now: this is the only timer, and it is what
// moves the photo, trims the cache, expires the plate and notices a
// server that has stopped answering. It asks for a frame rather than
// drawing one, like everything else here. A photo travelling keeps
// asking for frames of its own and stops the moment it lands.
setInterval(tick, TICK);