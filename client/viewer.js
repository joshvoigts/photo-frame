'use strict';

// ---------------------------------------------------------------
// Photo frame client.
//
// The server is a catalog and owns persistent EXIF edits: it hands over an
// orientation-neutral copy of whichever photo a display asks for, with the
// real orientation in the frame header, answers tile-view searches, and sends
// occasion metadata. This page keeps its own clock, its own place in the
// library, its own order for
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
// The wall
//
// Pinching two fingers together pulls the glass out to a wall of the whole
// library; spreading them puts a photo back. The wall is the order laid out
// in a grid and scrolled through with a finger, the way the Photos app does
// it, so it is a picture of the library rather than a picture of the handful
// of photos this display happens to be holding. See `zoom`.
// ---------------------------------------------------------------

// How hard it is to pull the wall past either end of the library. It moves,
// because a wall that stops dead under a finger that has somewhere to go
// feels broken, but it moves at a fraction of the finger so the end reads as
// solid — and then it springs back.
var SCROLL_SOFT = 0.35;

// How long the wall coasts after a finger lets go, in milliseconds. The wall
// is a long thing and a flick is meant to cover ground. The distance is
// derived from this rather than the other way round: `easeOut` leaves its
// first frame at three times its average speed, so throwing the wall
// `speed * ms / 3` is what makes it leave the finger at exactly the speed the
// finger was moving instead of lurching ahead of it.
var SCROLL_MOMENTUM = 650;

// How long a scroll nudged by a key or a wheel takes to land. Nothing left
// it with a speed, so it eases rather than cutting.
var SCROLL_NUDGE = 200;

// How long a touch sample has to be separated from the last one to count as a
// speed at all. Two events a few milliseconds apart say nothing about how fast
// a hand was moving — the distance between them divided by a rounding error is
// a huge number — and a scroll throws the wall a multiple of whatever speed it
// is given, so one absurd sample is a wall thrown to the end of the library.
// Sixty-hertz events clear this bar; a burst from the browser does not.
var SAMPLE = 8;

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
// server is up and not answering. The same interval bounds a silent-want
// retry and an unanswered search.
var STALL = 30 * 1000;

// Frame header: the photo's id, little endian.
// id (u32), EXIF orientation (u16), then the orientation-neutral file bytes.
var HEADER = 6;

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
var loaded = false; // true while this socket has delivered its welcome
var hasWelcome = false; // true after the first welcome, including reconnects
var infoUntil = 0; // when the plate takes itself down, 0 while it is off
// The editing controls have their own temporary overlay. Keeping this separate
// from the info plate means a tap reveals just two small buttons, not a wall of
// EXIF text. Like the plate, it expires rather than leaving chrome on the wall.
var editUntil = 0;
var infoBox = document.querySelector('#info');
var searchBox = document.querySelector('#search');
var sortBox = document.querySelector('#sort-select');
var occasionOption = document.querySelector('#occasion-sort');
var wallControls = document.querySelector('#wall-controls');
// The tile view can filter the sorted library without changing the order used
// by the slideshow. `null` means that no search response has arrived yet; an
// empty object is a completed search with no matches.
var query = '';
var searchMatches = null;
var searchTimer = null;
var searchPending = false;
var searchPendingAt = 0; // when the current pending state started
var searchGeneration = 0; // next request id
var searchSent = 0; // request id awaiting an answer, 0 for none
var SEARCH_DELAY = 250;
var SEARCH_TIMEOUT = STALL;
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
// id -> {taken, occasion, label} from the server's read-only occasion
// snapshot. `null` means unavailable or not yet received. A non-null map is
// kept only while at least one photo has a usable capture date. Keeping one
// map avoids separate date and label trackers.
var occasionMeta = null;
// Derived wall and year layouts are cached only against the state that
// produced them. Scrolling does not invalidate either cache.
var occasionLayout = null;
var yearCache = null;
// id -> bitmap scaled for this glass. Keyed by id and not by position, so a
// sort, a hide, or a display next door choosing a different order cannot
// make a held bitmap name the wrong picture.
var cache = new Map();
// A rotation announcement invalidates older frames and decoded images. The
// orientation is checked as well as the revision so a late old frame cannot
// overwrite the photo the server just published.
var refreshOrientation = {};
var revisions = {};
var epoch = 0;

function revisionOf(id) {
  return epoch + '/' + (revisions[id] || 0);
}
// id -> a small copy, loaded over HTTP, for the wall and nothing else. The
// wall is the one place this frame wants six pictures at once rather than
// one, and a thumbnail is a kilobyte where a keeper is a megabyte — so a
// tile can be filled without waiting on the prefetch window at all. The
// glass never draws from here: a photo you are looking at is the file.
var thumbs = new Map();
// Loaded images waiting for their first draw. A burst of image onload events
// must not turn into one paint that draws a whole row of new bitmaps.
var thumbArrivals = [];
// Requests waiting to create an Image, and the queue entries keyed by id.
// Keeping these separate from thumbAsked lets a server announcement cancel
// an unsent request without confusing it with one already in flight.
var thumbRequests = [];
var thumbQueued = {};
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
// id -> true while a want is in flight, 'decoding' while its bytes are being
// decoded, or 'failed' after an unreadable decode. Automatic prefetch leaves
// failed ids alone; an explicit tile open can retry them. Successful decoding
// drops the entry, so this stays small.
var asked = {};
// When the photo on screen went missing, 0 while it is there. `waitingId`
// keeps the stall clock attached to one photo, and `retryAt` bounds automatic
// retries of a want that has produced no frame.
var waitingSince = 0;
var waitingId = -1;
var retryAt = 0;
var shown = -1; // id of the last full-size photo painted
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
// A tile choice whose full-size bitmap has not arrived yet. The wall stays
// settled while this is non-null; the arrival closes over the full image.
var pendingOpen = null;
// The optional cached wall, used for pinch and zoom transitions, and whether
// that cached copy is still current. A dirty or moving settled wall draws
// directly to the visible canvas; `sheetDirty` stays set until a transition
// needs a fresh cached copy. See `bake` and `useDirectWall`.
var sheet = null;
var sheetDirty = true;
// The cells most recently laid out for the cached sheet or the visible wall,
// kept so a tap can be answered with the same arithmetic that drew them, and
// so `drawZoom` can find the cell a photo is riding into.
var sheetCells = [];
// How far up the wall has been scrolled, in CSS pixels, and how far it is
// allowed to go. Zero is the first row. Like `zoom`, this is only ever one
// number, and everything drawn off it — the sheet, the taps, the tiles
// worth fetching — is derived.
var wallScroll = 0;
// Wheel pixels waiting for the next animation frame. Keeping these separate
// from wallScroll means a burst is applied once, rather than changing the
// visible position on every input event.
var wheelDelta = 0;
// The wall coasting to a stop with no finger on it.
var wallGlide = null;
// A finger resting on the glass in the wall. It starts as a choice waiting to
// happen and becomes a scroll the moment it travels far enough, which is why
// the two share one object rather than handing the finger between them.
var tap = null;
// When a hand last touched the wall, 0 while it is not on screen. The
// idle hold counts from here.
var touchedAt = 0;
// The last mouse position is enough to derive both the pointer cursor and
// the year-rail hover effect. Null means the pointer is not over the glass.
var mouse = null;
var socket = null;
var hideButton = document.querySelector('#hide');
var rotateButton = document.querySelector('#rotate');

// ---------------------------------------------------------------
// The library, and the order this display puts it in
//
// The server hands over one order — the hashed shuffle — and every name.
// Sorting is therefore whatever the reading side wants, which is what keeps a
// wall private: the server answers for ids, and a phone rearranging its own
// list cannot move the photo hanging in the hallway.
// ---------------------------------------------------------------

// The orders the wall offers. `shuffle` is the order the server sent.
// `oldest` and `newest` sort by name, which is a capture timestamp for a
// `photo-collect` library — its `final/` is named for when the photo was
// taken, and the stem sorts chronologically by design — and plain alphabetical
// for any other tree. `occasions` instead uses the read-only photo-collect
// snapshot for real capture dates and named groups; without that snapshot it
// is unavailable rather than guessing from filenames.
var SORTS = ['shuffle', 'oldest', 'newest', 'occasions'];

function occasionMode() {
  return sort === 3 && occasionMeta !== null;
}

var OCCASION_MONTH_DAYS = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

// photo-collect's normalized taken_at spelling is YYYYMMDD-HHMMSS. Keep the
// validation here as well as on the server: a snapshot is untrusted input to
// this page, and an invalid date must not become a sort key or a year label.
function usableOccasionDate(value) {
  if (typeof value !== 'string') return false;
  var match = /^(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})(\d{2})$/.exec(value);
  if (!match) return false;
  var year = Number(match[1]);
  var month = Number(match[2]);
  var day = Number(match[3]);
  var hour = Number(match[4]);
  var minute = Number(match[5]);
  var second = Number(match[6]);
  if (year < 1970 || year > 2200 || month < 1 || month > 12 ||
      day < 1 || hour > 23 || minute > 59 || second > 60) return false;
  var maxDay = OCCASION_MONTH_DAYS[month - 1];
  if (month === 2 && year % 4 === 0 &&
      (year % 100 !== 0 || year % 400 === 0)) maxDay = 29;
  return day <= maxDay;
}

// This is checked when metadata changes, not on every paint. A non-null
// occasionMeta is kept only while at least one photo has a usable date.
function hasUsableOccasionDate(meta) {
  if (!meta) return false;
  for (var id in meta) {
    if (Object.prototype.hasOwnProperty.call(meta, id) && meta[id] &&
        usableOccasionDate(meta[id].taken)) return true;
  }
  return false;
}

function occasionDate(id) {
  var meta = occasionMeta && occasionMeta[id];
  return meta && meta.taken ? meta.taken : null;
}

// Only a named, identified group with a usable capture date gets a section.
// In particular, an occasion_id without a label is deliberately
// indistinguishable from no occasion in the wall layout.
function occasionGroup(id) {
  var meta = occasionMeta && occasionMeta[id];
  return meta && meta.taken && meta.occasion && meta.label ? meta : null;
}

// The input is in capture order. Create a block at each named occasion's
// first photo, and one block for each run of ungrouped photos. Flattening
// those blocks keeps every named occasion together while preserving capture
// order within each block and the capture order of ungrouped photos and block
// anchors.
function occasionBlockOrder(chronological) {
  var blocks = [];
  var named = {};
  var lastBlock = null;
  var lastWasUngrouped = false;
  for (var i = 0; i < chronological.length; i++) {
    var id = chronological[i];
    var group = occasionGroup(id);
    var block;
    if (group) {
      // The prefix keeps even an unusual database id away from
      // Object.prototype's keys.
      var key = '$' + group.occasion;
      block = named[key];
      if (!block) {
        block = [];
        named[key] = block;
        blocks.push(block);
      }
      lastWasUngrouped = false;
    } else if (lastWasUngrouped) {
      block = lastBlock;
    } else {
      block = [];
      blocks.push(block);
      lastWasUngrouped = true;
    }
    lastBlock = block;
    block.push(id);
  }
  var out = [];
  for (var b = 0; b < blocks.length; b++) {
    for (var j = 0; j < blocks[b].length; j++) {
      out.push(blocks[b][j]);
    }
  }
  return out;
}

// The words in a query, with whitespace runs collapsed just as
// `photo-collect grep` does after the shell has parsed them. An empty query
// means the whole library.
function queryTerms(text) {
  // Shell-like quotes keep a phrase together, and backslash escapes a space or
  // quote. This is the browser equivalent of the arguments photo-collect grep
  // receives after the shell has parsed them.
  var input = String(text || '');
  var out = [];
  var word = '';
  var quote = '';
  var escaped = false;
  var started = false;
  function finish() {
    if (started && word) {
      var normalized = word.replace(/\s+/g, ' ')
        .replace(/^\s+|\s+$/g, '');
      if (normalized) out.push(normalized.toLowerCase());
    }
    word = '';
    started = false;
  }
  for (var i = 0; i < input.length; i++) {
    var c = input.charAt(i);
    if (escaped) {
      word += c;
      started = true;
      escaped = false;
    } else if (c === '\\') {
      escaped = true;
      started = true;
    } else if (quote) {
      if (c === quote) quote = '';
      else word += c;
      started = true;
    } else if (c === '"' || (c === "'" && !started)) {
      quote = c;
      started = true;
    } else if (/\s/.test(c)) {
      finish();
    } else {
      word += c;
      started = true;
    }
  }
  if (escaped) word += '\\';
  finish();
  return out;
}

// Local matches are filenames only. The server adds database captions to its
// complete answer when PHOTO_COLLECT_DB is configured; EXIF metadata belongs
// to the info plate, not to this preview.
function matchesQuery(id, terms) {
  var text = (names[id] || '').toLowerCase();
  for (var i = 0; i < terms.length; i++) {
    if (text.indexOf(terms[i]) < 0) return false;
  }
  return true;
}

function localMatches(text) {
  var terms = queryTerms(text);
  var found = {};
  for (var i = 0; i < order.length; i++) {
    var id = order[i];
    if (matchesQuery(id, terms)) found[id] = true;
  }
  return found;
}

// The order used only by the wall. `order` remains the complete, sorted
// slideshow order, so clearing a search or closing the wall never loses the
// photo the slideshow was on.
function wallOrder() {
  var terms = queryTerms(query);
  if (!terms.length) return order;
  if (!searchMatches) return [];
  var out = [];
  for (var i = 0; i < order.length; i++) {
    var id = order[i];
    if (searchMatches[id]) out.push(id);
  }
  return out;
}

function wallCount() {
  return wallOrder().length;
}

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
  if (sort === 3 && occasionMeta !== null) {
    order.sort(function (a, b) {
      var x = occasionDate(a);
      var y = occasionDate(b);
      // Normalized photo-collect timestamps sort lexicographically. Photos
      // without a usable timestamp go last rather than being assigned a
      // made-up date; the id keeps ties stable.
      if (x !== y) {
        if (!x) return 1;
        if (!y) return -1;
        return x < y ? -1 : 1;
      }
      if (a === b) return 0;
      return a < b ? -1 : 1;
    });
    // Group the capture-sorted ids into named occasion blocks.
    order = occasionBlockOrder(order);
  } else if (sort === 1 || sort === 2) {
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
  occasionLayout = null;
  yearCache = null;
  place = {};
  for (var i = 0; i < order.length; i++) place[order[i]] = i;
  if (place[stayOn] !== undefined) view.index = place[stayOn];
  if (view.index >= order.length) view.index = 0;
  // With the index back in the new order the distance rule has a new answer,
  // so this is the moment to apply it: the photos the old order put in the
  // window are elsewhere now, and the ones the new order puts there have never
  // been asked for. Trimming before the index is settled would throw away the
  // photos about to be wanted, which is the opposite of the point.
  trim();
}

// The wall's sort control: change the order under the same photo. Staying put
// is the whole reason the wire speaks ids — under positions this would have
// been a different picture, and the glass would blink for no reason.
function setSort(next) {
  if (next < 0 || next >= SORTS.length) return;
  if (next === 3 && occasionMeta === null) {
    if (sortBox) sortBox.value = SORTS[sort];
    return;
  }
  var was = current();
  // Rearranging the wall is somebody still looking at it, and a mouse gets
  // here without a touch ever setting `touchedAt`.
  touchedAt = now();
  // Stop a coast or drag against the old ordering before replacing it.
  catchScroll();
  sort = next;
  if (sortBox) sortBox.value = SORTS[sort];
  applySort(was);
  wallScroll = wallClamp(wallScroll);
  // The photo stayed selected, but its row may have moved a long way under
  // the old scroll offset. Bring that same photo back into the visible rows.
  showCurrent();
  invalidateSheet();
  prefetch();
  requestPaint();
}

function onSortChange() {
  if (!sortBox) return;
  var next = SORTS.indexOf(sortBox.value);
  if (next < 0) {
    sortBox.value = SORTS[sort];
    return;
  }
  // Some browsers emit both `input` and `change` for one selection. Do not
  // tear down a new tile gesture for the second, redundant notification.
  if (next === sort) {
    sortBox.value = SORTS[sort];
    return;
  }
  setSort(next);
}

// Search is a wall-only view over the same sorted ids. Keep the local name
// matches while the server produces its complete answer, then replace them
// with that answer when it arrives.
function setSearchPending(pending) {
  if (searchPending === pending) {
    // A new edit or request restarts the wait even if the boolean is already
    // true; a completed or cancelled search always clears the timestamp.
    searchPendingAt = pending ? now() : 0;
    return;
  }
  searchPending = pending;
  searchPendingAt = pending ? now() : 0;
  // The empty-wall message is drawn into the wall, so a pending-state change
  // must invalidate the cached sheet even when no photo or query changed.
  invalidateSheet();
  requestPaint();
}

function searchChanged() {
  // An edit invalidates the old answer even before the debounced request goes
  // out. The generation check in onMessage handles answers already in flight.
  searchSent = 0;
  searchMatches = localMatches(query);
  wallScroll = wallClamp(wallScroll);
  invalidateSheet();
  requestPaint();
  if (searchTimer !== null) clearTimeout(searchTimer);
  searchTimer = null;
  if (!queryTerms(query).length) {
    setSearchPending(false);
    return;
  }
  setSearchPending(true);
  // Filename matches are immediate. Wait briefly before asking the server for
  // its complete answer, so a typing burst produces one request rather than
  // one request per keystroke.
  searchTimer = setTimeout(function () {
    searchTimer = null;
    if (!queryTerms(query).length) {
      setSearchPending(false);
      return;
    }
    sendSearch();
  }, SEARCH_DELAY);
}

function sendSearch() {
  var generation = ++searchGeneration;
  searchSent = generation;
  var sent = send({
    type: 'search',
    q: query,
    generation: generation
  });
  if (!sent) searchSent = 0;
  setSearchPending(sent);
}

function requestSearch() {
  if (searchTimer !== null) clearTimeout(searchTimer);
  searchTimer = null;
  searchSent = 0;
  if (!queryTerms(query).length) {
    setSearchPending(false);
    return;
  }
  sendSearch();
}

function onSearchInput() {
  if (!searchBox) return;
  // Some browsers emit a redundant input/search notification. It must not
  // invalidate the wall or start another request when the value is unchanged.
  if (searchBox.value === query) return;
  // The query has not changed yet, so this clamps against the old wall order.
  catchScroll();
  query = searchBox.value;
  touchedAt = now();
  searchChanged();
}

function onSearchChange() {
  if (!searchBox) return;
  var changed = searchBox.value !== query;
  onSearchInput();
  // A native change event can also be the blur after an unchanged search.
  // Only a real edit, or a debounce still waiting to fire, should submit.
  // In particular, do not resend an already completed query on every blur.
  if (changed || searchTimer !== null) requestSearch();
}

function onSearchKeyDown(event) {
  if (!searchBox || event.key !== 'Enter') return;
  if (event.preventDefault) event.preventDefault();
  if (searchBox.value !== query) onSearchInput();
  // Enter is an explicit submit, even when the query has not changed.
  requestSearch();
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
  // A shorter glass, or one with fewer rows now it is portrait, means the
  // wall cannot be as far down the library as it was. Pull it back inside
  // before anything reads `wallScroll` as a place that exists.
  wallScroll = wallClamp(wallScroll);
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
    // A settled, dirty or moving wall is drawn straight to the visible canvas.
    // That keeps WebKit from queuing an offscreen sheet and then making us read
    // it back on every scroll frame. A clean settled wall can still use its
    // cached sheet; pinch and zoom transitions always use that sheet instead.
    var direct = useDirectWall(z);
    var rebake = !direct && !pinch && !zooming &&
      (sheetDirty || scrolling());
    if (rebake) {
      bake();
      // Trim against the cells just baked. The wall holds the slideshow, so
      // its cells are also the rule for which copies to keep.
      trim(sheetCells);
    }
    drawWall(z, direct);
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
      // Asked for and not there yet, with nothing else left to show. A tile
      // tapped on the wall of a library this display has never looked at gets
      // here on a cold start; normally the photograph that was up before the
      // tap is still held, and stays up until the new one lands.
      else if (waitingSince !== 0) hint('Loading\u2026');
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
function scaleFor(photo, orientation) {
  var nw = photo.naturalWidth || photo.width;
  var nh = photo.naturalHeight || photo.height;
  if (orientation < 1 || orientation > 8) orientation = 1;
  // The wire copy is orientation-neutral, so this is always the raw stored
  // bitmap and our transform is the only one applied.
  var swap = orientation >= 5 && orientation <= 8;
  var ow = swap ? nh : nw;
  var oh = swap ? nw : nh;
  var scale = Math.min(W / ow, H / oh);
  // Device pixels rather than CSS pixels, so the blit during a swipe
  // lands one to one and the browser resamples nothing at all.
  var w = Math.max(1, Math.round(ow * scale * DPR));
  var h = Math.max(1, Math.round(oh * scale * DPR));
  var out = document.createElement('canvas');
  out.width = w;
  out.height = h;
  var og = out.getContext('2d');
  if (orientation !== 1) {
    // Map the raw source rectangle directly into the oriented output
    // rectangle. The matrix includes mirroring as well as the four turns;
    // this is one resample, not a rotate-after-scale pass.
    var m = orientationMatrix(orientation);
    var sx = w / ow;
    var sy = h / oh;
    og.setTransform(
      sx * m[0],
      sy * m[2],
      sx * m[1],
      sy * m[3],
      w / 2 - sx * (m[0] * nw / 2 + m[1] * nh / 2),
      h / 2 - sy * (m[2] * nw / 2 + m[3] * nh / 2)
    );
    og.drawImage(photo, 0, 0);
  } else {
    og.drawImage(photo, 0, 0, w, h);
  }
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
  if (photo.close) photo.close();
  return out;
}

// Row-major transform from stored pixels to their EXIF-displayed shape.
function orientationMatrix(orientation) {
  switch (orientation) {
    case 2: return [-1, 0, 0, 1];
    case 3: return [-1, 0, 0, -1];
    case 4: return [1, 0, 0, -1];
    case 5: return [0, 1, 1, 0];
    case 6: return [0, -1, 1, 0];
    case 7: return [0, -1, -1, 0];
    case 8: return [0, 1, -1, 0];
    default: return [1, 0, 0, 1];
  }
}

// The server sends orientation-neutral bytes and puts the real orientation
// in the frame header. Every browser therefore takes the same raw Image path;
// only our renderer applies the EXIF transform.
function decodePhoto(bytes, type, callback) {
  var blob = new Blob([bytes], { type: type });
  loadPhoto(blob, callback);
}

function loadPhoto(blob, callback) {
  var url = URL.createObjectURL(blob);
  var photo = new Image();
  photo.onload = function () {
    URL.revokeObjectURL(url);
    callback(photo);
  };
  photo.onerror = function () {
    URL.revokeObjectURL(url);
    callback(null);
  };
  photo.src = url;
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
function drawOverlays() {
  // The year rail is visible-canvas chrome, not part of the cached wall. It
  // stays put through finger scrolling and programmatic scrolls such as a
  // year jump, but not through a pinch/zoom transition.
  var items = yearNavVisible() ? yearNavItems() : [];
  var hovered = yearHover(items);
  setYearCursor(hovered);
  if (!items.length) return;
  var first = items[0];
  var last = items[items.length - 1];
  g.fillStyle = 'rgba(0, 0, 0, 0.62)';
  g.fillRect(
    first.x - 4,
    first.y - 4,
    first.w + 8,
    last.y + last.h - first.y + 8
  );
  g.font = '12px system-ui, sans-serif';
  g.textAlign = 'center';
  g.textBaseline = 'middle';
  for (var i = 0; i < items.length; i++) {
    var item = items[i];
    var hot = item.year === hovered;
    if (hot || item.current) {
      g.fillStyle = hot ? '#444444' : '#333333';
      g.fillRect(item.x, item.y, item.w, item.h);
    }
    g.fillStyle = hot ? '#ffffff' : item.current ? '#eeeeee' : '#888888';
    g.fillText(item.year, item.x + item.w / 2, item.y + item.h / 2);
  }
}

// The editing buttons belong to one photo and only exist while the temporary
// editing overlay is up. Over a wall there is no single photo to rotate or
// hide, so both go away with the glass rather than sitting there asking a
// question nothing can answer. Written only when they change, like the plate.
function renderChrome() {
  var wall = browsing();
  var closing = zooming !== null && zooming.to === 0;
  var showWallControls = wall && !closing;
  var editing = editingVisible() && !wall;
  if (hideButton && hideButton.hidden !== !editing) {
    hideButton.hidden = !editing;
  }
  if (rotateButton && rotateButton.hidden !== !editing) {
    rotateButton.hidden = !editing;
  }
  if (wallControls) {
    if (wallControls.hidden !== !showWallControls) {
      wallControls.hidden = !showWallControls;
    }
    var height = stripH() + 'px';
    if (wallControls.style.height !== height) wallControls.style.height = height;
  }
  // The select is the one place the active order is shown. The canvas no
  // longer paints a sort word along the bottom of the wall.
  if (wall && sortBox && sortBox.value !== SORTS[sort]) {
    sortBox.value = SORTS[sort];
  }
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
    (view.index + 1) + ' of ' + count() +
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

// A tap opens a small editing overlay, independently of the info plate. The
// timestamp is the whole mode: there is no second boolean to get out of sync,
// and the clock can take the controls away without a separate hide animation.
function editingVisible() {
  return editUntil !== 0 && now() < editUntil;
}

function setEditing(on) {
  editUntil = on ? now() + INFO_FOR : 0;
  renderChrome();
}

function toggleEditing() {
  var on = !editingVisible();
  setEditing(on);
  // Giving somebody four taps to get a photo straight is more important than
  // letting the slideshow move underneath them. Use the same hold as a swipe.
  if (on) hold();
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
  if (editUntil !== 0 && t >= editUntil) {
    editUntil = 0;
    renderChrome();
  }
  if (searchPending && searchPendingAt === 0) {
    searchPendingAt = t;
  } else if (searchPending && t - searchPendingAt >= SEARCH_TIMEOUT) {
    // A late answer is ignored because searchSent no longer names it. Keep
    // the local filename matches and let the wall's idle rule run again.
    searchSent = 0;
    setSearchPending(false);
  }
  // The wall is a detour, not a destination. Like the plate it takes
  // itself away once whoever opened it has stopped, and the frame goes
  // back to being a frame — travelling rather than cutting, so a wall left
  // alone closes exactly the way a spread would have closed it. Checked
  // only when the wall is settled: a wall still moving is a wall somebody
  // has only just let go of, and it should finish wherever it was going.
  if (atWall() && !searchPending && touchedAt !== 0 &&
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
  var id = current();
  var missing = !cache.has(id);
  if (!missing) {
    waitingSince = 0;
    waitingId = -1;
    retryAt = 0;
  } else {
    if (waitingSince === 0 || waitingId !== id) {
      waitingSince = t;
      waitingId = id;
      retryAt = 0;
    }
    // A silent want is not the same as a failed decode. Retry only the true
    // latch, at most once per stall interval, and keep the original timestamp
    // so the "No answer" hint remains truthful while the retry is in flight.
    if (loaded && !browsing() && asked[id] === true &&
        (retryAt === 0 || t >= retryAt) &&
        t - waitingSince >= STALL) {
      delete asked[id];
      retryAt = t + STALL;
    }
  }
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
  pendingOpen = null;
  // Touch paging lands here rather than going through advance(). Do not leave
  // the old photo's editing buttons sitting over the new one.
  setEditing(false);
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

function finishWallClose() {
  // The idle hold counts from the last finger on the wall, and a closed
  // wall has no hold left to count.
  touchedAt = 0;
  // The wall held the slideshow's prefetch window while it was open.
  // Restore that window now that the photo is back on the glass.
  prefetch();
}

function step() {
  queued = false;
  // Wheel input is applied here, once per painted frame, rather than on every
  // event. Other gestures flush it through catchScroll() before they begin.
  applyWheelDelta();
  if (slide && now() - slide.at >= slide.ms) land();
  if (zooming && now() - zooming.at >= zooming.ms) {
    zoom = zooming.to;
    zooming = null;
    if (zoom === 0) finishWallClose();
  }
  if (wallGlide && now() - wallGlide.at >= wallGlide.ms) {
    wallScroll = wallGlide.to;
    wallGlide = null;
    invalidateSheet();
  }
  // Release work only after the frame's transitions have settled. Otherwise
  // the last close or glide frame can start a request for the old wall.
  releaseThumbs();
  paint();
  // A photo still travelling asks for the next frame itself. A finger on
  // the glass does not: it is repainted by the touchmove that moved it,
  // and a drag held still costs nothing. A wall in flight — closing on a
  // spread or coasting up the library — is the same story as a photo in
  // flight, and stops asking the moment it lands.
  if (slide || zooming || wallGlide) requestPaint();
}

// Moves the slideshow on by `delta` photos, with nothing moving: the
// index changes and the glass swaps as soon as the photo is there to be
// drawn. A display that slept through its own intervals lands the same
// way as one that watched the clock, and an hour of slides is never
// animated.
function advance(delta) {
  pendingOpen = null;
  if (delta !== 0) setEditing(false);
  view.index = neighbour(view.index, delta);
  prefetch();
}

// Paging by key. It moves this display only: whatever other glass is on
// the wall keeps its own place.
function page(delta) {
  if (count() === 0 || drag || slide) return;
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
// The wall, and the pinch that opens it
//
// One number, exactly like the pull: `zoom` is 0 on a single photo and 1 on
// the wall, and everything else is derived from it. Pinching the fingers
// together raises it, spreading them lowers it, and a release past halfway
// hands it the rest of the way on an ease.
//
// During a pinch the wall is cached in one canvas, and the photo the pinch
// started from rides on top of it between its own cell and the full glass. A
// dirty settled wall is drawn directly instead. So the two ends of the pinch
// animation are the two stills the viewer already knows — a photo, and a wall
// it is sitting in — and everything in between is one unscaled blit plus one
// photo moving.
// ---------------------------------------------------------------

// Any part of the pinch, at rest or in flight. Paging and the wall are
// never both possible, and this is the single test that keeps them apart.
function browsing() {
  return zoom !== 0 || pinch !== null || zooming !== null;
}

// The wall, settled, with no finger on it and nothing it is still coasting
// towards: the only moment a tap on a cell means anything. A wall sliding up
// the library under a flick is the same wall, but the cell under a finger one
// frame is not the cell under it the next.
function atWall() {
  return zoom === 1 && !pinch && !zooming && !scrolling();
}

// Whether anything is moving the wall: a finger on it, or a coast it is on
// after the finger has gone. The wall is the whole library, so it can be
// moving with `zoom` settled at 1 and no pinch anywhere near it.
function scrolling() {
  return (tap !== null && tap.drag) || wallGlide !== null;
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
  if (from === to) {
    // A pinch can close all the way to the photo without an animation.
    // Finish that close now instead of waiting for the next clock tick.
    if (to === 0 && !browsing()) {
      finishWallClose();
      renderChrome();
      requestPaint();
    }
    return;
  }
  zooming = { from: from, to: to, at: now(), ms: ZOOM_MS };
  // Update the HTML controls with the transition, not only on the next paint.
  // In particular, a close must take the wall strip away before the photo
  // starts growing underneath it.
  renderChrome();
  requestPaint();
}

// The wall without a pinch, for a device with no second finger: a keyboard
// opening it and a mouse choosing from it. Same wall, same bake at rest, same
// ease in — the gesture is only one of the drivers of `zoom`.
function openWall() {
  if (count() === 0) return;
  pendingOpen = null;
  setInfo(false);
  setEditing(false);
  // The wall opens on the photo the glass was showing, wherever in the
  // library that leaves it: a wall that always came back to the first row
  // would strand the photograph somebody had just been looking at, and leave
  // `drawZoom` with no cell to fly it into.
  showCurrent();
  if (sheetDirty || !sheet) bake();
  touchedAt = now();
  zoomTo(1);
}

// Back to being a frame. The photo the glass comes back to gets its time
// the way it does after a swipe — which is what both paths want: a spread
// closes on the photo somebody was just looking at, an idle close on the
// one that was up when the wall opened, and a tap on the cell it chose.
function closeWall() {
  hold();
  // A direct-drawn scroll leaves the cached sheet stale. Catch the scroll
  // first; catchScroll() only invalidates when catching it can change the
  // wall, so a clean sheet can still be reused by a tile handoff.
  // A wall closing on a spread stops scrolling where it is: the next time it
  // opens it opens on the same part of the library, and a coast that outlived
  // the wall would be moving a sheet nobody can see.
  catchScroll();
  if (sheetDirty || !sheet) bake(current());
  zoomTo(0);
}

// Drop every hand off the glass: a pull, a travel, a pinch, a wall.
// Anything in flight belongs to a library that has just changed under it, and
// a wall baked from photos whose positions have moved is a wall of wrong
// photos — including where it was scrolled to, which the new order has no
// reason to want.
function dropGestures() {
  editUntil = 0;
  pendingOpen = null;
  drag = null;
  slide = null;
  pinch = null;
  tap = null;
  zooming = null;
  zoom = 0;
  wallGlide = null;
  wallScroll = 0;
  wheelDelta = 0;
  touchedAt = 0;
  invalidateSheet();
}

// ---------------------------------------------------------------
// The wall's geometry, and the one number it scrolls by
//
// The wall is the whole order laid out in rows and scrolled through, so
// almost nothing about it is stored. `wallScroll` is the only new number, and
// the tiles, their cells, the taps and the copies worth fetching all fall out
// of it. Which is what a wall over forty thousand photographs needs to cost:
// the rows on screen, and nothing else.
// ---------------------------------------------------------------

// How much of the bottom of the wall belongs to the HTML controls. The
// canvas reserves the strip so tiles never scroll underneath the search and
// sort widgets; the controls themselves are not baked into the sheet.
function stripH() {
  return Math.max(34, Math.round(H * 0.07));
}

// How much wall the glass has to show: two whole rows, and a quarter of the
// row after them. The quarter is not decoration. A wall whose last visible
// row ends exactly at the controls strip looks like a wall that stops there,
// and the half tile is the thing that tells a person to drag.
var WALL_ROWS = 2.25;
// Extra rows fetched but not drawn. Two rows of lead time let a fast scroll
// reach photographs whose copies are already arriving, without fetching the
// whole library.
var WALL_SLACK_ROWS = 2;

// Everything the wall is laid out inside: the glass, above the strip.
function wallBox() {
  return Math.max(1, H - stripH());
}

// At least this many across, which is what keeps a phone portrait from
// showing one enormous tile. A wider glass earns more columns from
// `wallCols`, not a bigger tile.
function wallMinCols() {
  return W >= H ? 3 : 2;
}

function wallPad() {
  return Math.max(4, Math.round(Math.min(W, H) * 0.012));
}

// A tile is square, and small enough that two rows and a hint of a third
// stand on the glass. Sizing by the columns alone — the first scrolling
// wall's mistake — leaves a 1920x1080 display with tiles 623px tall, so one
// row and a half is all the wall it ever shows: the height has to be a
// partner in the arithmetic, not left over from it.
function wallTile() {
  var pad = wallPad();
  return Math.max(1, Math.min(
    (W - pad * (wallMinCols() + 1)) / wallMinCols(),
    (wallBox() - pad * (WALL_ROWS + 1)) / WALL_ROWS
  ));
}

// As many of those tiles as the glass will take, and never fewer than
// `wallMinCols`. A wide monitor is two rows of five across rather than two
// rows of three with a gutter down one side.
function wallCols() {
  var pad = wallPad();
  return Math.max(
    wallMinCols(),
    Math.floor((W + pad) / (wallTile() + pad))
  );
}

// The gap at the edges and between the columns: the pad, widened to spend
// whatever width the height rule left over rather than parking it on the
// right. Where the columns decide the tile this is `wallPad()` to the pixel,
// so a glass that is narrow for its height is laid out exactly as before.
function wallGap() {
  return (W - wallCols() * wallTile()) / (wallCols() + 1);
}

// The distance from one row's top to the next, and one column's left to the
// next. Equal only on a glass that is narrow for its height.
function wallStep() {
  return wallTile() + wallPad();
}

function wallStepX() {
  return wallTile() + wallGap();
}

// A derived layout is valid only while the inputs that produced it are the
// same objects and dimensions. In particular, scrolling changes none of
// these, so a coast does not rebuild the section index.
function wallStateMatches(cache) {
  return cache &&
    cache.order === order &&
    cache.query === query &&
    cache.matches === searchMatches &&
    cache.sort === sort &&
    cache.w === W &&
    cache.h === H &&
    cache.meta === occasionMeta;
}

function occasionHeaderHeight() {
  return Math.max(22, Math.round(wallTile() * 0.26));
}

// Build only section descriptors, not a cell for every photo. Each block is
// either one named occasion or one run of ungrouped photos. A block's `top`
// includes its optional header; `photoTop` is where its first tile row starts.
// The blocks are contiguous, which lets hit testing and visible-row lookup use
// a binary search instead of walking a large library on every paint.
function occasionLayoutForWall() {
  var cols = wallCols();
  if (occasionLayout && wallStateMatches(occasionLayout) &&
      occasionLayout.cols === cols) {
    return occasionLayout;
  }
  var list = wallOrder();
  var pad = wallPad();
  var step = wallStep();
  var header = occasionHeaderHeight();
  var blocks = [];
  var y = pad;
  var start = 0;
  while (start < list.length) {
    var group = occasionGroup(list[start]);
    var end = start + 1;
    if (group) {
      while (end < list.length) {
        var next = occasionGroup(list[end]);
        if (!next || next.occasion !== group.occasion) break;
        end += 1;
      }
    } else {
      while (end < list.length && !occasionGroup(list[end])) end += 1;
    }
    var count = end - start;
    var rows = Math.ceil(count / cols);
    var photoTop = y + (group ? header + pad : 0);
    var nextY = photoTop + rows * step;
    blocks.push({
      start: start,
      count: count,
      rows: rows,
      group: group,
      top: y,
      photoTop: photoTop,
      bottom: nextY,
      header: header,
    });
    y = nextY;
    start = end;
  }
  occasionLayout = {
    order: order,
    query: query,
    matches: searchMatches,
    sort: sort,
    w: W,
    h: H,
    meta: occasionMeta,
    cols: cols,
    list: list,
    blocks: blocks,
    height: y,
    pad: pad,
    step: step,
    header: header,
  };
  return occasionLayout;
}

// First block whose bottom is beyond `contentY`. Blocks are ordered and
// contiguous, so this is also the block containing a point in their padding.
function occasionBlockIndex(layout, contentY) {
  var lo = 0;
  var hi = layout.blocks.length;
  while (lo < hi) {
    var mid = (lo + hi) >> 1;
    if (layout.blocks[mid].bottom <= contentY) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function occasionBlockForPosition(layout, position) {
  var lo = 0;
  var hi = layout.blocks.length;
  while (lo < hi) {
    var mid = (lo + hi) >> 1;
    if (layout.blocks[mid].start <= position) lo = mid + 1;
    else hi = mid;
  }
  if (lo === 0) return null;
  var block = layout.blocks[lo - 1];
  return position >= block.start && position < block.start + block.count
    ? block
    : null;
}

function occasionCells(atScroll) {
  var out = [];
  var layout = occasionLayoutForWall();
  var list = layout.list;
  if (!list.length) return out;
  var y = atScroll === undefined ? scrollNow() : atScroll;
  var box = wallBox();
  var step = layout.step;
  var tile = wallTile();
  var gap = wallGap();
  var stepX = wallStepX();
  var cols = layout.cols;
  var firstY = y - (WALL_SLACK_ROWS + 1) * step;
  var lastY = y + box + WALL_SLACK_ROWS * step;
  var first = occasionBlockIndex(layout, firstY);
  for (var b = first; b < layout.blocks.length; b++) {
    var block = layout.blocks[b];
    if (block.top > lastY) break;
    if (block.bottom < firstY) continue;
    var localFirst = clamp(
      Math.floor((firstY - block.photoTop) / step), 0, block.rows - 1
    );
    var localLast = clamp(
      Math.floor((lastY - block.photoTop) / step), 0, block.rows - 1
    );
    for (var r = localFirst; r <= localLast; r++) {
      var top = block.photoTop + r * step - y;
      for (var c = 0; c < cols; c++) {
        var local = r * cols + c;
        if (local >= block.count) break;
        var i = block.start + local;
        out.push({
          id: list[i],
          i: i,
          x: gap + c * stepX,
          y: top,
          w: tile,
          h: tile,
        });
      }
    }
  }
  return out;
}

// Header descriptors are separate from photo cells: cells remain the input to
// thumbnail trimming and tile handoff, while headers are just visible text.
function occasionHeaders(atScroll) {
  var out = [];
  var layout = occasionLayoutForWall();
  var y = atScroll === undefined ? scrollNow() : atScroll;
  var box = wallBox();
  var firstY = y - layout.step;
  var lastY = y + box + layout.step;
  var first = occasionBlockIndex(layout, firstY);
  for (var b = first; b < layout.blocks.length; b++) {
    var block = layout.blocks[b];
    if (block.top > lastY) break;
    if (!block.group || block.bottom < firstY) continue;
    var top = block.top - y;
    if (top + block.header < 0 || top > box) continue;
    out.push({
      label: block.group.label,
      x: wallGap(),
      y: top,
      w: W - wallGap() * 2,
      h: block.header,
    });
  }
  return out;
}

function occasionPlaceAt(x, y) {
  var layout = occasionLayoutForWall();
  var contentY = y + scrollNow();
  if (contentY < layout.pad) return -1;
  var index = occasionBlockIndex(layout, contentY);
  if (index >= layout.blocks.length) return -1;
  var block = layout.blocks[index];
  if (contentY < block.top || contentY >= block.bottom) return -1;
  // A header and the gutter beneath it are not photo choices.
  if (block.group && contentY < block.photoTop) return -1;
  var localY = contentY - block.photoTop;
  if (localY < 0) return -1;
  var row = Math.floor(localY / layout.step);
  if (row >= block.rows) return -1;
  if (localY - row * layout.step > wallTile()) return -1;
  var dx = x - wallGap();
  if (dx < 0) return -1;
  var col = Math.floor(dx / wallStepX());
  if (col >= layout.cols || dx - col * wallStepX() > wallTile()) return -1;
  var local = row * layout.cols + col;
  if (local >= block.count) return -1;
  return block.start + local;
}

// How far down the wall goes: every row the order needs, with a pad above the
// first and below the last.
function wallHeight() {
  if (occasionMode()) return occasionLayoutForWall().height;
  var rows = Math.ceil(wallCount() / wallCols());
  return wallPad() + rows * wallStep();
}

// The far end of `wallScroll`. Zero once the wall fits, which is what turns a
// short library back into a wall with nothing to scroll rather than one that
// stretches under a finger for no reason.
function wallMax() {
  return Math.max(0, wallHeight() - wallBox());
}

// A scroll pulled back inside the wall.
function wallClamp(y) {
  return clamp(y, 0, wallMax());
}

// Where the wall is right now: the finger's own while it is dragging, the
// coast's while it runs, and the settled number otherwise. One reading, like
// `zoomNow`, so the sheet, the taps and the tiles worth asking for cannot
// disagree about where the wall is.
function scrollNow() {
  if (tap && tap.drag) return tap.scroll;
  if (!wallGlide) return wallScroll;
  var t = (now() - wallGlide.at) / wallGlide.ms;
  if (t >= 1) return wallGlide.to;
  return wallGlide.from + (wallGlide.to - wallGlide.from) * easeOut(t);
}

// Apply wheel input at the animation-frame boundary. The caller already has
// a paint scheduled from onWheel, so this only changes state and invalidates
// the cached sheet when the clamped position actually moves.
function applyWheelDelta() {
  if (!wheelDelta) {
    wheelDelta = 0;
    return;
  }
  var delta = wheelDelta;
  wheelDelta = 0;
  var before = wallScroll;
  wallScroll = wallClamp(wallScroll + delta);
  if (wallScroll !== before) invalidateSheet();
}

// Lets go of whatever the wall was doing: a coast, or a drag that a second
// finger has just interrupted. The wall stops where it actually is and is
// pulled back inside the library, because a wall left hanging past an end has
// no honest position for a bake to be made from — and because a drag nobody is
// holding any more would otherwise go on being the wall's position. The same
// courtesy a finger landing mid-travel pays a photo: pick it up where it is,
// not where it was heading.
function catchScroll(flushWheel) {
  // Scrolling, sorting, searching, or closing the wall cancels a deferred
  // tile opening. A later full-image arrival must not close the wall under
  // the person's new gesture.
  var wasScrolling = !!((tap && tap.drag) || wallGlide !== null);
  var oldScroll = wallScroll;
  pendingOpen = null;
  if (tap) {
    if (tap.drag) wallScroll = tap.scroll;
    tap = null;
  }
  if (wallGlide) {
    wallScroll = scrollNow();
    wallGlide = null;
  }
  // A wheel handler passes false so consecutive wheel events can accumulate.
  // Other gestures flush the pending delta against the position they caught.
  if (flushWheel !== false) applyWheelDelta();
  wallScroll = wallClamp(wallScroll);
  // A stationary tap or a cancelled pending choice does not change the
  // wall's pixels. A moving gesture can have been drawn directly without
  // updating the cached sheet, so it always invalidates that sheet.
  if (wasScrolling || wallScroll !== oldScroll) invalidateSheet();
}

// Sends the wall to `to`, starting from `from`. `ms` is how long it takes:
// nothing left a key with a speed, so it takes the flat nudge and only a
// released finger computes its own. As with `zoomTo`, the starting
// point is the wall's own position rather than the settled number, so
// something grabbing a coast mid-flight takes it where it actually is.
function scrollWall(from, to, ms) {
  wallScroll = from;
  if (from === to) return;
  wallGlide = { from: from, to: to, at: now(), ms: ms };
  invalidateSheet();
  requestPaint();
}

// ---------------------------------------------------------------
// Year navigation
//
// Year stops are content coordinates, just like tile rows. They come from
// the active layout, including occasion headers, so jumping to a year lands
// on the same place that drawing and hit testing use.
// ---------------------------------------------------------------

function filenameYear(name) {
  var base = String(name || '');
  var slash = base.lastIndexOf('/');
  if (slash >= 0) base = base.slice(slash + 1);
  // photo-collect output stems start with YYYYMMDD-HHMMSS.
  var match = /^(\d{4})\d{2}\d{2}-/.exec(base);
  return match ? match[1] : null;
}

// Occasions have a real "no capture date" state. Filename sorts leave
// unrecognized names out of the rail instead of calling them undated.
var UNDATED = 'Undated';

function yearOf(id) {
  if (occasionMode()) {
    var date = occasionDate(id);
    return date && date.length >= 4 ? date.slice(0, 4) : UNDATED;
  }
  // The existing oldest/newest orders are filename orders. Their year rail
  // follows that same ordering; it does not silently re-sort by EXIF.
  return filenameYear(names[id]);
}

function dateSortMode() {
  return sort === 1 || sort === 2 || occasionMode();
}

function yearStops() {
  if (!dateSortMode()) return [];
  if (yearCache && wallStateMatches(yearCache)) return yearCache.stops;
  var stops = [];
  var seen = {};
  var cacheList;
  if (occasionMode()) {
    var layout = occasionLayoutForWall();
    var list = layout.list;
    cacheList = list;
    for (var b = 0; b < layout.blocks.length; b++) {
      var block = layout.blocks[b];
      for (var local = 0; local < block.count; local++) {
        var i = block.start + local;
        var year = yearOf(list[i]);
        if (!year || seen[year]) continue;
        var row = Math.floor(local / layout.cols);
        var top = block.photoTop + row * layout.step;
        // If this year starts at a headed block, include its header in the
        // jump target rather than landing below the occasion's name.
        if (local === 0 && block.group) top = block.top;
        seen[year] = true;
        stops.push({ year: year, y: top });
      }
    }
  } else {
    var ordered = wallOrder();
    cacheList = ordered;
    var cols = wallCols();
    for (var i = 0; i < ordered.length; i++) {
      var year = yearOf(ordered[i]);
      if (!year || seen[year]) continue;
      seen[year] = true;
      stops.push({
        year: year,
        y: wallPad() + Math.floor(i / cols) * wallStep(),
      });
    }
  }
  yearCache = {
    order: order,
    query: query,
    matches: searchMatches,
    sort: sort,
    w: W,
    h: H,
    meta: occasionMeta,
    list: cacheList,
    stops: stops,
  };
  return stops;
}

// Stops are jump targets: the first row for each year, plus Undated in
// occasion mode. The highlight is answered from the photo in the row at the
// scroll position. This matters when a name-sorted tree repeats a year.
function yearAtScroll() {
  var probe = scrollNow() + wallTile() * 0.5;
  var row;
  if (occasionMode()) {
    var layout = occasionLayoutForWall();
    if (!layout.list.length) return null;
    var blockIndex = occasionBlockIndex(layout, probe);
    if (blockIndex >= layout.blocks.length) return null;
    var block = layout.blocks[blockIndex];
    row = probe < block.photoTop ? 0 :
      Math.floor((probe - block.photoTop) / layout.step);
    row = clamp(row, 0, block.rows - 1);
    var local = row * layout.cols;
    if (local >= block.count) return null;
    return yearOf(layout.list[block.start + local]);
  }
  // yearNavItems() builds yearStops() first. Reuse its filtered list rather
  // than filtering the whole library again on every paint.
  var list = yearCache && wallStateMatches(yearCache) && yearCache.list
    ? yearCache.list : wallOrder();
  if (!list.length) return null;
  var cols = wallCols();
  var rows = Math.ceil(list.length / cols);
  row = Math.floor((probe - wallPad()) / wallStep());
  row = clamp(row, 0, rows - 1);
  return yearOf(list[row * cols]);
}

// Used only to keep a long rail's window near the current position when the
// row itself has no recognizable year. It is not used as the highlight.
function nearestYearIndex(stops) {
  var current = 0;
  var y = scrollNow() + wallTile() * 0.5;
  for (var i = 0; i < stops.length; i++) {
    if (stops[i].y <= y) current = i;
    else break;
  }
  return current;
}

function currentYearIndex(stops) {
  var year = yearAtScroll();
  if (year === null) return -1;
  for (var i = 0; i < stops.length; i++) {
    if (stops[i].year === year) return i;
  }
  return -1;
}

var YEAR_NAV_WIDTH = 54;
var YEAR_NAV_ROW = 22;

// Keep the rail to the available height. For an unusually long year list it
// follows the current year in a small window rather than covering the wall.
function yearNavItems() {
  var stops = yearStops();
  if (!stops.length) return [];
  var max = Math.max(1, Math.floor(
    (wallBox() - wallPad() * 2 - 8) / YEAR_NAV_ROW
  ));
  var current = currentYearIndex(stops);
  var anchor = current < 0 ? nearestYearIndex(stops) : current;
  var start = 0;
  if (stops.length > max) {
    start = clamp(anchor - Math.floor(max / 2), 0, stops.length - max);
  }
  var items = [];
  var x = W - wallPad() - YEAR_NAV_WIDTH;
  var y = wallPad() + 4;
  var end = Math.min(stops.length, start + max);
  for (var i = start; i < end; i++) {
    items.push({
      year: stops[i].year,
      index: i,
      x: x,
      y: y + (i - start) * YEAR_NAV_ROW,
      w: YEAR_NAV_WIDTH,
      h: YEAR_NAV_ROW,
      current: i === current,
    });
  }
  return items;
}

// Keep the rail up through every wall scroll, including a finger drag and
// the coast after a flick, so it does not disappear while the wall moves.
// Pinches and zoom transitions still take the chrome away.
function yearNavVisible() {
  return zoom === 1 && !pinch && !zooming;
}

function yearAtItems(items, x, y) {
  for (var i = 0; i < items.length; i++) {
    var item = items[i];
    if (x >= item.x && x <= item.x + item.w &&
        y >= item.y && y <= item.y + item.h) {
      return item.year;
    }
  }
  return null;
}

function yearAt(x, y) {
  if (!yearNavVisible()) return null;
  return yearAtItems(yearNavItems(), x, y);
}

function yearHover(items) {
  return mouse ? yearAtItems(items, mouse.x, mouse.y) : null;
}

function setYearCursor(year) {
  var cursor = year === null ? '' : 'pointer';
  if (canvas.style.cursor !== cursor) canvas.style.cursor = cursor;
}

function jumpToYear(year) {
  var stops = yearStops();
  for (var i = 0; i < stops.length; i++) {
    if (stops[i].year !== year) continue;
    catchScroll();
    touchedAt = now();
    var target = wallClamp(stops[i].y - wallPad());
    scrollWall(wallScroll, target, SCROLL_NUDGE);
    return;
  }
}

// Brings the photo on the glass into the wall, and only if it is not already
// there. A wall opened after somebody scrolled it away would otherwise show a
// grid with nothing in it that they were just looking at, and `drawZoom` would
// have no cell to fly the photo into — which is the difference between the wall
// opening onto the photograph and opening onto a grid that has moved on without
// it. But a wall that recentres every time it opens is a wall nobody can leave
// scrolled, so a photo already on the glass leaves the wall exactly where it
// was.
function showCurrent() {
  var list = wallOrder();
  if (!list.length) {
    wallScroll = 0;
    invalidateSheet();
    return;
  }
  // A filtered wall has its own positions. If the slideshow's photo is not
  // one of the matches, start at the first result rather than pointing at a
  // cell that does not exist.
  var position = -1;
  for (var i = 0; i < list.length; i++) {
    if (list[i] === current()) {
      position = i;
      break;
    }
  }
  if (position < 0) position = 0;
  var top;
  if (occasionMode()) {
    var layout = occasionLayoutForWall();
    var block = occasionBlockForPosition(layout, position);
    if (block) {
      var local = position - block.start;
      var row = Math.floor(local / layout.cols);
      top = block.photoTop + row * layout.step;
    } else {
      top = wallPad();
    }
  } else {
    var rows = Math.ceil(list.length / wallCols());
    var row = Math.min(Math.floor(position / wallCols()), rows - 1);
    top = wallPad() + row * wallStep();
  }
  var bottom = top + wallTile();
  var y = wallScroll;
  if (bottom - y <= wallBox() && top - y >= 0) return;
  // Centred where there is room to centre it, and otherwise no further than
  // the ends of the library allow.
  y = top - (wallBox() - wallTile()) / 2;
  wallScroll = wallClamp(y);
  invalidateSheet();
}

// The tiles on the wall right now: the rows `scrollNow` has on the glass,
// plus `WALL_SLACK_ROWS` above and below. That band is the whole of the wall's
// ambition — a row outside it is not drawn, not tapped and not fetched, which
// is what a wall over forty thousand photographs costs a few kilobytes instead
// of forty thousand. The slack rows are fetched, though not drawn, so a wall
// mid-flick scrolls into copies already on hand rather than black tiles that
// have only just been asked for.
//
// Screen coordinates, including the scroll: a cell's `y` is where it is on
// the glass this instant, which is the same arithmetic a tap is answered with.
function cells(atScroll) {
  var out = [];
  if (occasionMode()) return occasionCells(atScroll);
  var list = wallOrder();
  var cols = wallCols();
  if (!list.length) return out;
  var pad = wallPad();
  var gap = wallGap();
  var tile = wallTile();
  var step = wallStep();
  var stepX = wallStepX();
  var box = wallBox();
  var y = atScroll === undefined ? scrollNow() : atScroll;
  var rows = Math.ceil(list.length / cols);
  var slack = WALL_SLACK_ROWS - 1;
  var first = clamp(Math.floor((y - pad - tile) / step) - slack, 0, rows - 1);
  var last = clamp(Math.ceil((y + box - pad) / step) + slack, 0, rows - 1);
  for (var r = first; r <= last; r++) {
    var top = pad + r * step - y;
    for (var c = 0; c < cols; c++) {
      var i = r * cols + c;
      if (i >= list.length) break;
      out.push({
        id: list[i],
        i: i,
        x: gap + c * stepX,
        y: top,
        w: tile,
        h: tile,
      });
    }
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

function cancelThumbRequest(id, dropArrivals) {
  for (var i = thumbRequests.length - 1; i >= 0; i--) {
    if (thumbRequests[i].id === id) thumbRequests.splice(i, 1);
  }
  if (dropArrivals) {
    for (var j = thumbArrivals.length - 1; j >= 0; j--) {
      if (thumbArrivals[j].id === id) thumbArrivals.splice(j, 1);
    }
  }
  delete thumbQueued[id];
}

function releaseThumbArrival() {
  if (!thumbArrivals.length) return;
  var arrival = thumbArrivals.shift();
  // A rotation, removal, or restart may have invalidated this request.
  if (arrival.revision !== revisionOf(arrival.id)) return;
  thumbs.set(arrival.id, arrival.photo);
  invalidateSheet();
}

// Start at most one queued Image request when no arrivals are waiting.
// Visible tiles go first; requests within either group stay FIFO.
function releaseThumbRequest() {
  if (!thumbRequests.length) return;
  var index = 0;
  for (var i = 0; i < thumbRequests.length; i++) {
    if (thumbRequests[i].visible) {
      index = i;
      break;
    }
  }
  var request = thumbRequests.splice(index, 1)[0];
  if (thumbQueued[request.id] !== request) return;
  delete thumbQueued[request.id];
  if (request.revision !== revisionOf(request.id) || !view.thumbs) {
    delete thumbAsked[request.id];
    return;
  }
  var id = request.id;
  var revision = request.revision;
  var name = names[id];
  if (!name) {
    delete thumbAsked[id];
    return;
  }
  thumbAsked[id] = true;
  var photo = new Image();
  photo.onload = function () {
    // A rotation or removal may have invalidated this request while the
    // image was in flight. Do not resurrect its old tile afterwards.
    if (revision !== revisionOf(id)) return;
    thumbArrivals.push({ id: id, photo: photo, revision: revision });
    requestPaint();
  };
  photo.src = thumbUrl(name);
}

// Keep queued and loaded-but-not-drawn work attached to the wall's current
// band. A request that has already started cannot be unsent, but its arrival
// can still be discarded here if the wall has moved on.
function pruneThumbRequests() {
  if (!thumbRequests.length && !thumbArrivals.length) return;
  var wanted = {};
  var onGlass = {};
  var list = cells();
  for (var i = 0; i < list.length; i++) {
    var cell = list[i];
    wanted[cell.id] = true;
    if (cell.y < wallBox() && cell.y + cell.h > 0) onGlass[cell.id] = true;
  }
  var stale = {};
  for (var j = thumbRequests.length - 1; j >= 0; j--) {
    var request = thumbRequests[j];
    if (!wanted[request.id]) {
      stale[request.id] = request.id;
    } else if (thumbQueued[request.id] === request) {
      request.visible = !!onGlass[request.id];
    }
  }
  for (var k = thumbArrivals.length - 1; k >= 0; k--) {
    var arrival = thumbArrivals[k];
    if (!wanted[arrival.id]) stale[arrival.id] = arrival.id;
  }
  var changed = false;
  for (var id in stale) {
    cancelThumbRequest(stale[id], true);
    delete thumbAsked[stale[id]];
    changed = true;
  }
  if (changed) invalidateSheet();
}

// Pace both sides of thumbnail loading. Creating several Image objects in
// one paint can cost more than drawing them, so start one request per frame
// when there are no arrivals. Release one arrival per frame while the wall
// is up; outside it, drain and trim arrivals and cancel unsent requests
// without asking for more frames.
function releaseThumbs() {
  if (browsing()) pruneThumbRequests();
  if (!browsing()) {
    var hadArrivals = thumbArrivals.length > 0;
    var hadRequests = thumbRequests.length > 0;
    while (thumbArrivals.length) releaseThumbArrival();
    while (thumbRequests.length) {
      var request = thumbRequests.shift();
      if (thumbQueued[request.id] === request) {
        delete thumbQueued[request.id];
        delete thumbAsked[request.id];
      }
    }
    // A late arrival must not leave a wall-sized cache behind after the wall
    // has closed. trim() also covers copies committed before the close.
    var trimmed = trim();
    if (hadArrivals || hadRequests || trimmed) invalidateSheet();
  } else if (thumbArrivals.length) {
    releaseThumbArrival();
  } else if (thumbRequests.length) {
    releaseThumbRequest();
  }
  if (thumbArrivals.length || thumbRequests.length) requestPaint();
}

function askThumb(id, visible) {
  if (!view.thumbs) return;
  if (thumbQueued[id]) {
    if (visible !== undefined) thumbQueued[id].visible = visible;
    return;
  }
  if (thumbAsked[id]) return;
  var name = names[id];
  if (!name) return;
  var request = {
    id: id,
    revision: revisionOf(id),
    visible: visible !== false,
  };
  thumbQueued[id] = request;
  thumbAsked[id] = true;
  thumbRequests.push(request);
  requestPaint();
}

// The optional wall cached into one canvas the size of the glass. Baking is
// for pinch and zoom transitions: it spends the tile blits once, at rest, so
// the animation can use one unscaled blit instead of resampling a screenful of
// photographs on every frame. A dirty or moving settled wall draws directly
// instead, avoiding an offscreen readback on every scroll frame.
//
// Photograph names and the active sort are deliberately not in the sheet: the
// wall is photographs, and the HTML controls above the strip carry the widgets.
// A photo whose small copy has not arrived is black until the next paint.
//
// Drawing into a canvas that is not on screen can be queued by WebKit. When a
// cached sheet will be blitted, finish it first or the transition can present only
// the draws that happened to land and look like torn tiles. Reading one pixel
// is enough to flush; the read itself is not used.
function flushSheet(context) {
  try {
    context.getImageData(0, 0, 1, 1);
  } catch (e) {
    // An unreadable canvas is still drawable. Lose only the head start.
  }
}

// Draw the wall into either the cached sheet or the visible canvas. Keeping
// the drawing in one place means a direct scroll frame and a cached bake cannot
// disagree about tile geometry, thumbnail requests, or the controls strip.
function drawSheet(context, fullId, atScroll) {
  context.fillStyle = '#000000';
  context.fillRect(0, 0, W, H);
  var box = wallBox();
  if (occasionMode()) {
    var headers = occasionHeaders(atScroll);
    context.fillStyle = '#111111';
    context.font = Math.max(13, Math.round(wallTile() * 0.16)) +
      'px system-ui, sans-serif';
    context.textAlign = 'left';
    context.textBaseline = 'middle';
    for (var h = 0; h < headers.length; h++) {
      var header = headers[h];
      context.fillRect(header.x, header.y, header.w, header.h);
      context.fillStyle = '#dddddd';
      context.fillText(
        header.label,
        header.x + wallPad(),
        header.y + header.h / 2,
        header.w - wallPad() * 2
      );
      context.fillStyle = '#111111';
    }
  }
  for (var i = 0; i < sheetCells.length; i++) {
    var cell = sheetCells[i];
    var visible = cell.y < box && cell.y + cell.h > 0;
    // The small copy if there is one and the held photo otherwise. `fullId`
    // is the one tile allowed to prefer its full-size bitmap for a handoff.
    // Asking only when there is nothing to draw keeps the wire quiet: the
    // rows already in hand cost nothing extra, and a wall scrolled into the
    // part of the library nobody has looked at fetches the copies in the band.
    var frame = (cell.id === fullId ? cache.get(cell.id) : null) ||
      thumbs.get(cell.id) || cache.get(cell.id);
    if (!frame) {
      askThumb(cell.id, visible);
      continue;
    }
    // A slack row is wholly off the glass, so drawing it would only pay for
    // blits the canvas clips away. Its copy was asked for above if needed.
    if (!visible) continue;
    context.fillStyle = '#000000';
    context.fillRect(cell.x, cell.y, cell.w, cell.h);
    var r = fitRect(frame, cell.x, cell.y, cell.w, cell.h);
    context.drawImage(frame, snap(r.x), snap(r.y), r.w, r.h);
  }
  // The controls strip is opaque so a tile scrolling underneath it cannot
  // show through the HTML widgets. There is deliberately no canvas label:
  // the select shows the active order, and the search field shows the query.
  context.fillStyle = '#000000';
  context.fillRect(0, wallBox(), W, stripH());
  if (queryTerms(query).length && wallCount() === 0) {
    context.fillStyle = '#6a6a6a';
    context.font = Math.max(12, Math.round(Math.min(W, H) / 42)) +
      'px system-ui, sans-serif';
    context.textAlign = 'center';
    context.textBaseline = 'middle';
    context.fillText(
      searchPending ? 'Searching…' : 'No matching photos',
      W / 2,
      wallBox() / 2
    );
  }
}

// Bake only when a cached representation is needed, such as a pinch or a tile
// handoff. The settled wall uses drawSheet directly instead; see drawWall.
function bake(fullId) {
  var atScroll = scrollNow();
  sheetCells = cells(atScroll);
  if (!sheet) sheet = document.createElement('canvas');
  // Only resized when it has actually changed. Setting a canvas's size
  // throws its backing store away and allocates another.
  var backingWidth = Math.max(1, Math.round(W * DPR));
  var backingHeight = Math.max(1, Math.round(H * DPR));
  if (sheet.width !== backingWidth || sheet.height !== backingHeight) {
    sheet.width = backingWidth;
    sheet.height = backingHeight;
  }
  var sg = sheet.getContext('2d');
  sg.setTransform(DPR, 0, 0, DPR, 0, 0);
  drawSheet(sg, fullId, atScroll);
  flushSheet(sg);
  sheetDirty = false;
}

// A clean, settled wall can be blitted from its cached sheet. Once it is dirty
// or moving, draw directly instead: this is the path that must not pay for an
// offscreen readback on every wheel or touch frame.
function useDirectWall(z) {
  return z === 1 && !pinch && !zooming && (sheetDirty || scrolling());
}

// The wall, and the one photo still travelling across it.
function drawWall(z, direct) {
  if (direct === undefined) direct = useDirectWall(z);
  if (direct) {
    // The visible canvas is already being painted in requestAnimationFrame,
    // so no flush is needed here. Invalidate the cached representation too:
    // the next pinch or handoff must not reuse a sheet from an older scroll.
    if (scrolling()) invalidateSheet();
    var atScroll = scrollNow();
    sheetCells = cells(atScroll);
    // Use this exact layout for trimming and drawing, even if a coast crosses
    // a row boundary while the frame is being prepared.
    trim(sheetCells);
    g.globalAlpha = 1;
    drawSheet(g, undefined, atScroll);
  } else {
    if (!sheet) bake();
    if (sheet) {
      g.globalAlpha = z < SHEET_IN ? z / SHEET_IN : 1;
      // Drawn at the size it was baked at, which is the glass: a copy, not
      // a resample.
      g.drawImage(sheet, 0, 0, W, H);
      g.globalAlpha = 1;
    }
  }
  drawZoom(shown, z);
}

// The photo riding between its cell and the whole glass. It uses the same
// fit maths as `drawSlide` and as the tile in the sheet, so at `zoom === 1`
// it lands exactly over the cell the sheet drew for it and the handover
// between the two is invisible. Tile openings wait for the full-size bitmap;
// thumbnails never ride over the glass.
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
// glass resizing. Rather than track which, every one of them marks the cached
// sheet stale. A settled wall can draw directly; a later transition that needs
// the cached representation will bake it.
function invalidateSheet() {
  sheetDirty = true;
}

// A tap chose a cell. A cached full-size photo closes immediately. Otherwise
// pendingOpen holds the choice while the wall remains settled; the arrival
// path calls finishPendingOpen and only then starts the full-size animation.
// The wall is still the library while it waits, so a slow photo does not turn
// a tile into a black placeholder or animate a thumbnail.
//
// When a cached sheet is available, replacing the whole sheet just to put one
// full-size photo under the animation is a screenful of extra blits on the main
// thread, which is especially costly on an old iPad. Update only that cell when
// the existing sheet is still valid; a genuinely dirty or resized wall still
// takes the normal bake path.
function handoffCell(id) {
  var frame = cache.get(id);
  if (!frame) return;
  var backingWidth = Math.max(1, Math.round(W * DPR));
  var backingHeight = Math.max(1, Math.round(H * DPR));
  if (!sheet || sheet.width !== backingWidth ||
      sheet.height !== backingHeight || sheetDirty) {
    bake(id);
    return;
  }
  var cell = cellOf(id);
  if (!cell) {
    bake(id);
    return;
  }
  var sg = sheet.getContext('2d');
  sg.setTransform(DPR, 0, 0, DPR, 0, 0);
  sg.fillStyle = '#000000';
  sg.fillRect(cell.x, cell.y, cell.w, cell.h);
  var r = fitRect(frame, cell.x, cell.y, cell.w, cell.h);
  sg.drawImage(frame, snap(r.x), snap(r.y), r.w, r.h);
  // A cell can extend into the reserved strip; bake() covers it afterwards.
  sg.fillStyle = '#000000';
  sg.fillRect(0, wallBox(), W, stripH());
  flushSheet(sg);
}

function closeOverCell() {
  handoffCell(current());
  pendingOpen = null;
  closeWall();
}

function finishPendingOpen(id) {
  if (pendingOpen !== id || current() !== id || !cache.has(id)) return;
  closeOverCell();
}

function openCell(id) {
  var to = place[id];
  if (to === undefined) return;
  if (to !== view.index) view.index = to;
  // Ask the chosen photo now, including an explicit retry after a failed
  // decode. Do not fetch the rest of the slideshow neighbourhood here:
  // prefetch() is held while the wall is open, and those large decodes would
  // compete with the expansion on an old iPad.
  pendingOpen = id;
  askFor(id, true);
  if (cache.has(id)) {
    closeOverCell();
    return;
  }
  // Keep the wall alive while the request is in flight. Any subsequent scroll,
  // sort, page, pinch, or close cancels this pending choice in catchScroll().
  touchedAt = now();
  hold();
  if (waitingSince === 0) waitingSince = now();
  requestPaint();
}

// Where a point on the glass lands in the order, or -1 for the gutters
// between the tiles. The same arithmetic `cells()` lays the wall out with,
// run backwards, so a tap answers for the photo it is pointing at however far
// the wall has been scrolled.
function placeAt(x, y) {
  if (x < 0 || y < 0) return -1;
  if (occasionMode()) return occasionPlaceAt(x, y);
  var cols = wallCols();
  var tile = wallTile();
  var dx = x - wallGap();
  var dy = y + scrollNow() - wallPad();
  if (dx < 0 || dy < 0) return -1;
  var col = Math.floor(dx / wallStepX());
  if (col >= cols || dx - col * wallStepX() > tile) return -1;
  var row = Math.floor(dy / wallStep());
  if (dy - row * wallStep() > tile) return -1;
  var i = row * cols + col;
  return i < wallCount() ? i : -1;
}

// The photo under a point, or -1 for a gutter, the controls strip, or the
// end of the wall. Taps and mouse prefetch use the same hit test.
function photoAt(x, y) {
  if (y >= wallBox()) return -1;
  if (yearAt(x, y) !== null) return -1;
  var i = placeAt(x, y);
  if (i < 0) return -1;
  var list = wallOrder();
  return i < list.length ? list[i] : -1;
}

// What a tap landed on. The bottom strip belongs to the HTML controls, not
// to the canvas; a tap there is deliberately not a sort gesture.
function chooseAt(x, y) {
  // A choice supersedes wheel input that has not been painted yet. The hit
  // test must use the position the person actually saw, not a pending delta.
  wheelDelta = 0;
  var year = yearAt(x, y);
  if (year !== null) {
    jumpToYear(year);
    return;
  }
  var id = photoAt(x, y);
  if (id !== -1) openCell(id);
}

// A primary mouse press is explicit intent to open a tile. Warm that tile,
// but leave the actual choice to `click`, so pressing does not itself select
// a photo.
function prefetchMouseDown(event) {
  if (event.button !== 0 || !atWall()) return;
  var id = photoAt(event.clientX, event.clientY);
  if (id !== -1) askFor(id);
}

// The rail is canvas-drawn, so its hover state lives beside the other mouse
// input. Repaint only when the year under the pointer changes, not for every
// pixel of mouse movement over a tile.
function onMouseMove(event) {
  if (window.ontouchstart !== undefined || navigator.maxTouchPoints > 0) return;
  var before = mouse ? yearAt(mouse.x, mouse.y) : null;
  mouse = { x: event.clientX, y: event.clientY };
  var after = yearAt(mouse.x, mouse.y);
  setYearCursor(after);
  if (before !== after) requestPaint();
}

function onMouseLeave() {
  var before = mouse ? yearAt(mouse.x, mouse.y) : null;
  mouse = null;
  setYearCursor(null);
  if (before !== null) requestPaint();
}

// Touch devices never take this path.
function onMouseDown(event) {
  if (window.ontouchstart !== undefined || navigator.maxTouchPoints > 0) return;
  prefetchMouseDown(event);
}

// ---------------------------------------------------------------
// Scrolling the wall
//
// A finger on the wall goes up and down the library. It is the same finger a
// choice is made with, so whether this was a scroll or a decision is not know-
// able until the finger lifts — which is why they share one object rather than
// handing the touch between two.
// ---------------------------------------------------------------

// A finger landing on the wall. It is not a `drag`: a drag is a page, and the
// wall does not page.
function startScroll(event) {
  var p = event.touches[0];
  catchScroll();
  if (!p) return;
  tap = {
    x: p.clientX,
    // Where the finger landed, and the origin a scroll is measured from. They
    // start the same and part company the moment one begins: a scroll starts
    // at the edge of the distance a choice is allowed, so the wall neither
    // jumps by the play it had already been given nor loses the move that made
    // it a scroll.
    y0: p.clientY,
    y: p.clientY,
    at: now(),
    // Where the wall was when the finger landed, and where a drag has taken
    // it since. `scrollNow` reads `scroll` while this hand is down, so the
    // wall follows the finger rather than waiting for it to leave.
    from: wallScroll,
    scroll: wallScroll,
    v: 0,
    lastY: p.clientY,
    drag: false,
  };
  touchedAt = now();
}

function moveScroll(event) {
  var p = event.touches[0];
  if (!p) return;
  touchedAt = now();
  var dy = p.clientY - tap.y;
  if (!tap.drag) {
    // Still inside the distance a choice is allowed to travel: nothing moves
    // yet, because a finger that is only on its way to choosing a photo should
    // not drag the library along with it. A horizontal drag is not vertical
    // intent either; starting one here would manufacture a vertical offset
    // when the origin is adjusted below.
    if (Math.abs(dy) <= TAP && Math.abs(p.clientX - tap.x) <= TAP) return;
    if (Math.abs(p.clientX - tap.x) > Math.abs(dy)) {
      // This was a horizontal drag, not a choice or a vertical scroll.
      // Cancel the tap so its release cannot open the original tile.
      tap = null;
      return;
    }
    tap.drag = true;
    tap.y = tap.y0 + (dy < 0 ? -TAP : TAP);
    dy = p.clientY - tap.y;
  }
  var max = wallMax();
  var want = tap.from - dy;
  // Past either end of the library the wall still moves, but only so hard.
  // The glass has to say "there is nothing there" without stopping dead under
  // a hand that is still going.
  tap.scroll = want < 0
    ? want * SCROLL_SOFT
    : want > max ? max + (want - max) * SCROLL_SOFT : want;
  var t = now();
  if (t - tap.at >= SAMPLE) {
    // Smoothed, so one jittery sample does not decide a flick — and only
    // taken from samples far enough apart to mean something. A scroll throws
    // the wall a multiple of its speed, so a speed read off two events in the
    // same millisecond is a wall thrown to the end of the library.
    tap.v = tap.v * 0.6 + ((p.clientY - tap.lastY) / (t - tap.at)) * 0.4;
    tap.lastY = p.clientY;
    tap.at = t;
  }
  invalidateSheet();
  requestPaint();
}

// The finger has left the wall. Nothing it was choosing, it was scrolling:
// the wall keeps its speed, loses it up the library or down it, and lands.
function endScroll() {
  var chose = tap;
  var y = chose.drag ? chose.scroll : wallScroll;
  tap = null;
  wallScroll = y;
  if (!chose.drag) {
    // A finger that travelled less than this, and left within the time, chose
    // something rather than swiping at the wall — and only from a wall that
    // has stopped opening or closing, which is the only wall whose cells mean
    // what they look like.
    if (atWall() && now() - chose.at <= TAP_MS) {
      chooseAt(chose.x, chose.y);
    }
    return;
  }
  // A finger held still before it lifted has no speed to carry, however fast
  // it was moving a moment ago.
  var v = now() - chose.at > STILL ? 0 : chose.v;
  // A hard flick coasts longer than a gentle one, up to the limit, and the
  // distance follows from the time so that the wall leaves the finger at the
  // finger's own speed rather than lurching ahead of it.
  var ms = Math.max(
    SCROLL_NUDGE,
    Math.min(SCROLL_MOMENTUM, Math.abs(v) * 300)
  );
  var to = wallClamp(y - (v * ms) / 3);
  if (to === y) {
    // Nothing behind the flick, or a wall pulled past an end: it goes back
    // where it belongs rather than staying parked in the black.
    scrollWall(y, wallClamp(y), SCROLL_NUDGE);
    return;
  }
  scrollWall(y, to, ms);
}

// Turns the wall with a wheel or an arrow key. Nothing here left it with a
// speed, so it takes the flat nudge rather than a flick's computed one.
function nudgeWall(dy) {
  catchScroll();
  touchedAt = now();
  scrollWall(wallScroll, wallClamp(wallScroll + dy), SCROLL_NUDGE);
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
//
// The wall holds the slideshow, so browsing must not keep decoding a whole
// neighbourhood in the background. A tile choice asks for its own photo
// explicitly; the window is restored when the wall closes.
function prefetch() {
  if (count() === 0 || browsing()) return;
  askFor(at(view.index));
  for (var d = -BEHIND; d <= AHEAD; d++) askFor(at(neighbour(view.index, d)));
}

// One photo onto the wire, unless it is already held or already asked
// for. Asking twice for the same id is free, which is why `prefetch` can
// name the photo on the glass and then walk the whole window over it.
// `retry` is for an explicit tile open: automatic prefetch leaves a failed
// decode alone, while a person asking again gets a fresh want.
function askFor(id, retry) {
  if (id === undefined || cache.has(id)) return;
  if (asked[id] === 'failed') {
    if (!retry) return;
  } else if (asked[id]) return;
  // Only marked once it is actually on the wire: a want that never
  // left would otherwise sit in `asked` until the socket came back.
  if (send({ type: 'want', id: id })) asked[id] = true;
}

// What the file says about itself, read out of the bytes that just
// arrived. The server neutralizes only the orientation tag for the wire;
// the remaining EXIF block is preserved and read here, out of the same
// Uint8Array the decoder is handed. The frame header supplies the real
// orientation for rendering and for the plate's Orientation line.
// `readExif` cannot throw — a photo with no EXIF, or one whose block is
// malformed, simply contributes no lines — because an exception here would
// reach the page's error handler and paint red over a photo that arrived fine.
function readMeta(id, bytes, orientation) {
  if (typeof readExif !== 'function') return;
  // Replace even an empty result: a refreshed file may have lost or gained
  // metadata, and an old plate must not survive underneath it.
  var lines = readExif(bytes);
  if (orientation !== undefined && typeof orientationName === 'function') {
    for (var i = 0; i < lines.length; i++) {
      if (lines[i].label === 'Orientation') {
        lines[i].value = orientationName(orientation);
      }
    }
  }
  metas.set(id, lines);
  if (id === current()) renderInfo();
}

// The type of the bytes a photo arrived as. Metadata normalization does not
// change the format, so this is whichever of the three the library holds, and
// naming it is worth the few lines: a blob that claims to be a JPEG and is
// not may be refused rather than sniffed.
function mime(b) {
  if (b[0] === 0xff && b[1] === 0xd8) return 'image/jpeg';
  if (b[0] === 0x89 && b[1] === 0x50) return 'image/png';
  if (b[0] === 0x47 && b[1] === 0x49) return 'image/gif';
  return 'application/octet-stream';
}

function onFrame(buffer) {
  if (buffer.byteLength <= HEADER) return;
  var head = new DataView(buffer);
  var id = head.getUint32(0, true);
  var orientation = head.getUint16(4, true);
  // A hide may have landed while this was being read, so the id can name a
  // photo that is no longer there. Anything not asked for is not ours to
  // keep — and unlike a position, an id cannot have quietly moved onto a
  // different photo in the meantime, which is the whole reason the frame can
  // afford to keep what it holds.
  // A failed decode stays latched until an explicit retry sends a new want.
  // A second frame cannot start a competing decode while one is in flight.
  if (asked[id] === 'failed' || asked[id] === 'decoding') return;
  if (!asked[id]) {
    delete asked[id];
    return;
  }
  // A rotation announcement expects this orientation. Ignore an older frame
  // without spending the newer want; the replacement is already on the wire.
  var expected = refreshOrientation[id];
  if (expected !== undefined && expected !== orientation) return;
  var revision = revisionOf(id);
  var bytes = new Uint8Array(buffer.slice(HEADER));
  // The want has produced bytes. Keep the id latched, but distinguish decoding
  // from a silent want so the stall retry cannot duplicate this request.
  asked[id] = 'decoding';
  decodePhoto(bytes, mime(bytes), function (photo) {
    if (!photo) {
      // A stale failure belongs to an older revision and must not cancel its
      // replacement request. Otherwise latch the failure so automatic
      // prefetch does not read a broken file again on every tick; an explicit
      // tile open can retry it.
      if (revision !== revisionOf(id)) return;
      asked[id] = 'failed';
      if (pendingOpen === id) closeWall();
      return;
    }
    if (revision !== revisionOf(id)) {
      if (photo.close) photo.close();
      return;
    }
    // Keep the expected orientation as a tombstone. A delayed frame from
    // before this rotation must not pass merely because a newer want is in
    // flight; the next rotation announcement replaces it.
    // Only now is the want spent. Until the bitmap exists the id is still
    // marked, so a slow decode is not requested again on every tick.
    delete asked[id];
    readMeta(id, bytes, orientation);
    cache.set(id, scaleFor(photo, orientation));
    trim();
    finishPendingOpen(id);
    // A full-size arrival can fill a tile in a clean cached sheet even when
    // this photo is outside the slideshow's paint window. Dirty the sheet
    // after the handoff, which can update one cell without a full bake; the
    // paint request below is still limited to visible work.
    invalidateSheet();
    // Paint when the photo that just landed is the one on the glass, or
    // the one coming into the gap — which is the same test, since the
    // gap only exists in the direction the glass is being pulled — or
    // when the wall is on screen, where every tile wants filling. A cached
    // sheet waits for the fingers to come off; a settled wall can draw directly.
    if (id === at(neighbour(view.index, pulling())) || browsing()) {
      invalidateSheet();
      requestPaint();
    }
  });
}

// How far apart two places are, around the loop: paging forward from the
// last photo lands on the first, so the far end of the library is one page
// away rather than the whole of it.
function distance(a, b) {
  var n = Math.max(1, count());
  var d = Math.abs(a - b) % n;
  return Math.min(d, n - d);
}

// Drops photos far from the current one, in both of the shapes they are held
// in: the bitmap on the glass and the small copy the wall drew. The one on the
// glass and the one the glass is still showing always stay.
//
// It runs where the answer changed, which is twice: when a photo lands, and
// when the wall repaints. The second is not a courtesy — while the wall is up
// the slideshow is held, its window does not move, and nothing lands, so a
// trim called only on arrivals is a trim never called during a browse at all.
//
// The cache is keyed by id and `place` says where each id sits in this
// display's order, so a photo that has left the library has no place at all
// and falls out here without anything having to be told. That is what lets a
// hide cost one dropped entry rather than the whole cache, which is what it
// used to cost — and which is why hiding a photo on one display stopped
// blanking the others for a moment.
//
// The two shapes are kept for different reasons, so they are dropped by
// different rules. A full-size bitmap is wanted for the few slides either
// side of the one on the glass and nothing else. A small copy is wanted for
// whatever the wall has on screen — and a wall over the whole library has on
// screen exactly the photos the slideshow's window has no reason to be near.
// The slack rows either end of `cells()` are what stop a scroll dropping a
// copy on the frame after the one that asked for it. Once the wall is closed
// neither shape is wanted beyond the window, and the copies along with the
// bitmaps: which is what keeps both of them the size of a wall rather than the
// size of the library over a week of slideshow.
function trim(wallCells) {
  var nowId = current();
  var onWall = {};
  if (browsing()) {
    var list = wallCells || cells();
    for (var w = 0; w < list.length; w++) onWall[list[w].id] = true;
  }
  var doomed = [];
  var far = function (id) {
    return place[id] === undefined || distance(place[id], view.index) > KEEP;
  };
  var dropPhoto = function (frame, id) {
    if (id === nowId || id === shown || onWall[id]) return;
    if (far(id)) doomed.push(id);
  };
  var dropCopy = function (photo, id) {
    if (onWall[id]) return;
    if (far(id)) doomed.push(id);
  };
  cache.forEach(dropPhoto);
  thumbs.forEach(dropCopy);
  for (var i = 0; i < doomed.length; i++) {
    cache.delete(doomed[i]);
    // Its EXIF came in with its bytes, so it goes out with them too.
    metas.delete(doomed[i]);
    thumbs.delete(doomed[i]);
    cancelThumbRequest(doomed[i], true);
    delete thumbAsked[doomed[i]];
  }
  // The closed-wall path uses this to invalidate a cached sheet if needed.
  return doomed.length > 0;
}

// ---------------------------------------------------------------
// Server messages
// ---------------------------------------------------------------

// True when a fresh listing puts different names on numbers this side has
// already seen. The seed alone does not answer that: ids are handed out in
// display order, so adding or removing a photo renumbers the photos after it
// even when the seed is pinned. A listing whose overlaps all agree — usually
// because a photo left while this display was off the wire — leaves the
// numbers it did not touch alone, so the current id can stay on reconnect.
function wasRenumbered(photos) {
  for (var i = 0; i < photos.length; i++) {
    var known = names[photos[i].i];
    if (known !== undefined && known !== photos[i].n) return true;
  }
  return false;
}

function onWelcome(msg) {
  var was = current();
  // A new socket gets a new occasion snapshot. Until it arrives, do not let
  // an old database's groups or an unavailable sort survive the welcome.
  occasionMeta = null;
  occasionLayout = null;
  yearCache = null;
  if (occasionOption) occasionOption.disabled = true;
  if (sort === 3) sort = 0;
  // A new run usually numbers its photos afresh, so an id from an old run
  // belongs to some other file. The seed catches a new run, but not a run
  // started on a changed tree under a pinned `PHOTO_SEED`, so the names are
  // checked too: an id this side already knows must still mean the same file.
  // A same-library reconnect keeps the current id where possible, but cached
  // bytes are reloaded: a rotation or hide may have happened while offline.
  var libraryChanged = !hasWelcome || msg.seed !== view.seed ||
    (msg.photos ? wasRenumbered(msg.photos) : true);
  var resetCache = !loaded || libraryChanged;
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
  if (resetCache) {
    // Old socket work and bytes cannot be trusted after a reconnect. Keep the
    // current id when the library identity is unchanged; only a new or
    // renumbered library starts at the front.
    cache.clear();
    metas.clear();
    thumbs.clear();
    thumbArrivals = [];
    thumbRequests = [];
    thumbQueued = {};
    epoch += 1;
    revisions = {};
    refreshOrientation = {};
    shown = -1;
    if (libraryChanged) view.index = 0;
  }
  hasWelcome = true;
  searchMatches = localMatches(query);
  // On a reconnect, wants in flight on the old socket will never answer, so
  // everything is askable again — small copies included, since a restart is
  // also how a thumbnail folder appears and disappears.
  asked = {};
  thumbAsked = {};
  view.changedAt = now();
  view.pausedUntil = 0;
  // The wait belongs to the order that just ended; whatever is asked
  // for next starts its own clock.
  waitingSince = 0;
  waitingId = -1;
  retryAt = 0;
  // A travel in flight would land on a photo the new order does not put
  // there, so the glass settles where it is instead.
  dropGestures();
  requestPaint();
  prefetch();
  // A reconnect keeps the field's query, but the old socket's search answer
  // belongs to the old listing. Ask the new one for a fresh complete answer.
  requestSearch();
}

// The server pushed a read-only capture/occasion snapshot after the welcome.
// Ignore ids that are not in this listing; a hide can land while SQLite is
// being read, and an old response must not resurrect one in the wall model.
function onOccasions(entries) {
  var meta = {};
  for (var i = 0; i < entries.length; i++) {
    var entry = entries[i];
    if (names[entry.i] === undefined) continue;
    var taken = usableOccasionDate(entry.t) ? entry.t : null;
    meta[entry.i] = {
      taken: taken,
      occasion: taken ? entry.o || null : null,
      label: taken ? entry.l || null : null,
    };
  }
  if (!hasUsableOccasionDate(meta)) {
    // A successful SQLite read with no capture dates still cannot provide a
    // chronological view. Fall back cleanly if a sort was already selected.
    occasionMeta = null;
    occasionLayout = null;
    yearCache = null;
    if (occasionOption) occasionOption.disabled = true;
    if (sort === 3) {
      sort = 0;
      applySort(current());
      wallScroll = wallClamp(wallScroll);
      showCurrent();
      invalidateSheet();
      requestPaint();
    }
    return;
  }
  occasionMeta = meta;
  occasionLayout = null;
  yearCache = null;
  if (occasionOption) occasionOption.disabled = false;
  if (sort === 3) {
    var was = current();
    applySort(was);
    wallScroll = wallClamp(wallScroll);
    showCurrent();
    invalidateSheet();
    requestPaint();
  }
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
  revisions[id] = (revisions[id] || 0) + 1;
  cancelThumbRequest(id);
  delete thumbAsked[id];
  delete refreshOrientation[id];
  delete names[id];
  if (occasionMeta) delete occasionMeta[id];
  var occasionsUsable = hasUsableOccasionDate(occasionMeta);
  if (occasionOption) occasionOption.disabled = !occasionsUsable;
  if (!occasionsUsable) {
    occasionMeta = null;
    if (sort === 3) {
      sort = 0;
      if (sortBox) sortBox.value = SORTS[0];
      applySort(current());
    }
  }
  occasionLayout = null;
  yearCache = null;
  delete asked[id];
  // The glass was showing the photo that went: let `reveal` pick the next
  // one that is actually held rather than naming one that is not.
  if (shown === id) shown = -1;
  waitingSince = 0;
  waitingId = -1;
  retryAt = 0;
  // Same reason as on a welcome: the places have moved under the glass, so
  // nothing half-finished can be trusted to land right.
  dropGestures();
  requestPaint();
  prefetch();
}

// The frame finished one photograph's small copy.
//
// Nothing is fetched here that the wall would not have asked for anyway: the
// latch that stops a tile from asking for the same missing file on every rebake
// is lifted, and the wall is redrawn, which is the moment it asks. Going
// straight for the `Image` would need a second copy of `askThumb` and buy
// nothing, because `bake` is already the thing that knows which tiles want one.
//
// This is the only way a wall learns. `askThumb` latches before it asks — a
// wall painting sixty times a second must not put sixty requests on the wire for
// one absent file — and without the latch being cleared the answer to a copy
// that did not exist yet is a tile that stays black until the page is reloaded,
// however many copies arrive after it.
function onThumb(id) {
  // The server broadcasts background thumbnail work to every display. Only
  // a tile this display actually asked for needs its retry latch cleared and
  // its sheet invalidated; repainting for the whole library makes a large
  // first pass compete with search responses.
  if (!thumbAsked[id]) return;
  // If the request is still queued, cancel it so the next paint can ask
  // again now that the server says the copy exists. An in-flight request
  // has no queue entry and is left alone.
  cancelThumbRequest(id);
  delete thumbAsked[id];
  // Clearing the latch can make a cached black tile stale even while the
  // wall is closed. Mark it dirty without painting the photograph view; the
  // next wall opening will bake again and ask for the copy.
  invalidateSheet();
  if (browsing()) requestPaint();
}

function onMessage(text) {
  var msg;
  try {
    msg = JSON.parse(text);
  } catch (err) {
    return;
  }
  if (msg.type === 'welcome') onWelcome(msg);
  else if (msg.type === 'occasions') onOccasions(msg.photos || []);
  else if (msg.type === 'removed') onRemoved(msg.id);
  else if (msg.type === 'thumb') onThumb(msg.id);
  else if (msg.type === 'rotated') onRotated(msg.id, msg.orientation);
  else if (msg.type === 'rotate_error') onRotateError(msg);
  else if (
    msg.type === 'search' && msg.q === query &&
    msg.generation === searchSent
  ) {
    searchSent = 0;
    // Stop any coast against the old result set before replacing it.
    catchScroll();
    setSearchPending(false);
    touchedAt = now();
    searchMatches = {};
    var ids = msg.ids || [];
    for (var i = 0; i < ids.length; i++) searchMatches[ids[i]] = true;
    wallScroll = wallClamp(wallScroll);
    invalidateSheet();
    requestPaint();
  }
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
    searchSent = 0;
    setSearchPending(false);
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
// opens the wall and a spread closes it. One finger on a wall that is already
// open is the wall's own gesture — it scrolls up and down the library, and if
// it turns out not to have travelled anywhere it chose a tile instead.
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
    setEditing(false);
    // A finger that had landed first, choosing or scrolling, is not one any
    // more: two fingers are a pinch, and the coordinates it is holding belong
    // to a different touch. Whatever the wall had reached is where it stops.
    catchScroll();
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
    catchScroll();
    return;
  }
  if (browsing()) {
    // On the wall a finger either scrolls the library or chooses a tile, and
    // the wall does not know which until the finger lifts. It is deliberately
    // not a `drag`: a drag is a page, and paging is what the slideshow does,
    // not this.
    drag = null;
    startScroll(event);
    return;
  }
  // A finger landing mid-travel takes the photo out of the glass's hands:
  // the travel is dropped rather than committed, so what the finger pulls
  // is the photo that is actually on the glass.
  slide = null;
  var first = event.touches[0];
  var startedAt = now();
  drag = {
    x0: first.clientX,
    y0: first.clientY,
    startedAt: startedAt,
    dx: 0,
    dy: 0,
    // Settled once and then held, so a drag that starts level and turns
    // does not change its mind halfway across the glass.
    axis: null,
    vx: 0,
    lastX: first.clientX,
    at: startedAt,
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
    moveScroll(event);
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
    endScroll();
    return;
  }
  if (!drag) return;
  var dx = drag.dx;
  var dy = drag.dy;
  var vx = drag.vx;
  var axis = drag.axis;
  var liftedAt = drag.at;
  var startedAt = drag.startedAt;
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
    setEditing(false);
    setInfo(dy < 0);
    return;
  }
  // A stationary tap is the editing overlay's gesture. It has to be a real
  // tap, not the end of a small drag: paging and the info swipe have already
  // claimed their axes above. `settled()` also prevents a tap from naming a
  // photo that is still arriving or halfway through a page.
  if (
    axis === null &&
    Math.abs(dx) < TAP &&
    Math.abs(dy) < TAP &&
    now() - startedAt <= TAP_MS &&
    settled()
  ) {
    toggleEditing();
  }
}

function onTouchCancel() {
  // The browser took the gesture, so there is no swipe to read. A photo
  // already pulled goes back where it came from rather than being left
  // half off the glass, and a wall half open is settled the same way:
  // committed wherever it had got to, never left hanging between the two.
  if (pinch) endPinch();
  catchScroll();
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
  // is, not where it was heading. The wall has to be stopped rather than
  // coasting, because a cached sheet is baked at one place in the library and
  // a scroll underneath it would leave it painting a different one.
  catchScroll();
  // A pinch out from a photo opens the wall on that photo, which means
  // bringing it into the window the wall is looking at: the pinch has to have
  // a cell to fly the photograph into, or the handover is a fade to black.
  if (zoomNow() === 0) showCurrent();
  pinch = { d0: d, from: zoomNow(), zoom: zoomNow() };
  zooming = null;
  touchedAt = now();
  if (sheetDirty || !sheet) bake();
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
  // Typing in the wall's controls is not a slideshow gesture. In particular,
  // Escape must clear the field rather than close the wall, and Return must
  // not page through the photos behind the keyboard.
  var target = event.target;
  var tag = target && target.tagName ? target.tagName.toUpperCase() : '';
  if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA' ||
      tag === 'OPTION') return;
  if (event.key === 'Escape') {
    // The keyboard half of the pinch. Two fingers are the natural way in
    // and there is no keyboard equivalent of a second finger, and `Esc` is
    // the key that means "back" to anybody holding a keyboard — so it goes
    // to whichever of the two views is not on the glass. From a photo that
    // reads as "get me out of this full-bleed thing", which is the same
    // instinct as zooming out of it, and from the wall it reads exactly as
    // it looks. Opening the wall also dismisses the editing overlay; it is
    // not a separate first step that eats the key press.
    if (browsing()) closeWall();
    else openWall();
  } else if (event.key === 'Enter') {
    // The wall is only for viewing, so there is nothing to confirm on it:
    // `Return` goes back to the photograph the glass came from. Choosing a
    // different one is a tap, and there is no mark on the wall to say which
    // photo a key would choose.
    if (browsing()) closeWall();
  } else if (event.key === 'ArrowUp') {
    // One row at a time is what an arrow key is for on a wall of rows.
    if (browsing()) nudgeWall(-wallStep());
  } else if (event.key === 'ArrowDown') {
    if (browsing()) nudgeWall(wallStep());
  } else if (event.key === ' ' || event.key === 'Spacebar' ||
      event.code === 'Space') {
    if (browsing()) {
      if (event.preventDefault) event.preventDefault();
      nudgeWall(event.shiftKey ? -wallBox() : wallBox());
    }
  } else if (event.key === 'ArrowRight') page(1);
  else if (event.key === 'ArrowLeft') page(-1);
  else if (event.key === 'r' || event.key === 'R') {
    if (!browsing()) onRotateClick();
  } else if (event.key === 'i' || event.key === 'I') {
    // The keyboard half of the info toggle; a touch display swipes up and
    // down instead (see onTouchEnd()). The plate names one photo, so it
    // stays down while the wall is up.
    if (!browsing()) toggleInfo();
  }
}

// A mouse gets the same choices as a tap: a cell on the wall, or the editing
// overlay on a photo. iOS fires a click of its own a moment after a tap, and
// the touch path has already answered that one, so a device with a finger in
// it never comes through here.
function onClick(event) {
  // `ontouchstart` on its own is not enough: an iPad on iPadOS 13 and
  // later will happily tell you it is a Mac.
  if (window.ontouchstart !== undefined || navigator.maxTouchPoints > 0) {
    return;
  }
  // A year jump keeps the rail visible while it glides. Let another year
  // be chosen during that glide, but do not open a tile against moving cells.
  if (atWall() || yearAt(event.clientX, event.clientY) !== null) {
    chooseAt(event.clientX, event.clientY);
    return;
  }
  // A mouse gets the same tap-to-edit gesture as a finger. Touch devices
  // return above so their synthetic click cannot toggle it a second time.
  if (!browsing() && settled()) toggleEditing();
}

// A mouse wheel over the wall, for the laptop the test pages get opened on
// and for a display with a trackpad attached. iOS never fires one, so this is
// not a second path through the touch code. Deltas are accumulated until
// `step()` applies them once per painted frame; there is no easing behind the
// input, so the wall does not lag behind a trackpad.
function onWheel(event) {
  if (!browsing()) {
    wheelDelta = 0;
    return;
  }
  if (event.preventDefault) event.preventDefault();
  // Stop a touch or coast without flushing wheel input that is already
  // waiting for the frame. Consecutive wheel events can then accumulate.
  catchScroll(false);
  touchedAt = now();
  var delta = event.deltaY;
  // WheelEvent deltaMode is pixels on some browsers and lines or pages on
  // others. Normalize before accumulating so Firefox does not crawl.
  if (event.deltaMode === 1) delta *= 16;
  else if (event.deltaMode === 2) delta *= wallBox();
  wheelDelta += delta;
  requestPaint();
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

function onRotated(id, orientation) {
  // Invalidate both asynchronous decode generations and the expected wire
  // orientation. Keep the old full-size bitmap visible until its replacement
  // arrives, but force a want even though that bitmap is still cached.
  revisions[id] = (revisions[id] || 0) + 1;
  cancelThumbRequest(id);
  refreshOrientation[id] = orientation;
  thumbs.delete(id);
  delete thumbAsked[id];
  metas.delete(id);
  invalidateSheet();
  delete asked[id];
  if (send({ type: 'want', id: id })) asked[id] = true;
  if (id === current()) renderInfo();
  requestPaint();
}

function onRotateError(msg) {
  // A failed persistent edit needs to be visible; a canvas hint would be
  // erased by the next slideshow paint.
  if (window.alert) {
    window.alert('Could not rotate photo: ' + (msg.message || 'server refused'));
  }
}

function onRotateClick() {
  if (!settled()) return;
  var id = current();
  if (!send({ type: 'rotate', id: id })) return;
  // Keep the controls up for another minute after each adjustment, and hold
  // the slideshow so a photo cannot change beneath the next tap.
  setEditing(true);
  hold();
  requestPaint();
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
if (rotateButton) {
  rotateButton.addEventListener('click', onRotateClick, false);
}
if (searchBox) {
  searchBox.addEventListener('input', onSearchInput, false);
  searchBox.addEventListener('change', onSearchChange, false);
  searchBox.addEventListener('search', onSearchInput, false);
  searchBox.addEventListener('keydown', onSearchKeyDown, false);
}
// Touch browsers can emit `input` for a select before its `change` event.
if (sortBox) {
  sortBox.addEventListener('input', onSortChange, false);
  sortBox.addEventListener('change', onSortChange, false);
}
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
// And the wall's way round without a second finger either.
canvas.addEventListener('wheel', onWheel, false);
// A primary mouse press can warm the tile that a release will open. Touch
// and scrolling never use this path; see onMouseDown.
canvas.addEventListener('mousedown', onMouseDown, false);
canvas.addEventListener('mousemove', onMouseMove, false);
canvas.addEventListener('mouseleave', onMouseLeave, false);

if (occasionOption) occasionOption.disabled = true;
resize();
connect();
// The slideshow lives here now: this is the only timer, and it is what
// moves the photo, trims the cache, expires the plate and notices a
// server that has stopped answering. It asks for a frame rather than
// drawing one, like everything else here. A photo travelling keeps
// asking for frames of its own and stops the moment it lands.
setInterval(tick, TICK);