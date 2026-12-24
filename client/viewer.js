'use strict';

// Browser-side slideshow and wall state. See docs/client.md.
// ES5 is required for the iPad 2 running iOS 9.3.

var canvas = document.querySelector('#photo');
var g = canvas.getContext('2d', { alpha: false });
var DPR = window.devicePixelRatio || 1;

var KEEP = 3;
var AHEAD = 3;
var BEHIND = 2;

var LOCK = 8;
var COMMIT = 1 / 3;
var FLICK = 0.5;
var STILL = 80;
var GAP = 0.02;
var SWIPE_V = 60;
var LEAD = 1.5;
var INFO_FOR = 60 * 1000;

// Wall and gesture constants.

var SCROLL_SOFT = 0.35;
var SCROLL_MOMENTUM = 650;
var SCROLL_NUDGE = 200;
var SAMPLE = 8;
var SPREAD = 0.5;
var ZOOM_COMMIT = 0.5;
var MIN_TOUCH = 24;
var ZOOM_MS = 260;
var SHEET_IN = 0.55;
var TAP = 12;
var TAP_MS = 400;

var BROWSE_MIN = 30 * 1000;
var TICK = 500;
var STALL = 30 * 1000;
var HEADER = 6;

function now() {
  return window.performance && window.performance.now
    ? window.performance.now()
    : Date.now();
}

function requestFrame(fn) {
  if (window.requestAnimationFrame) window.requestAnimationFrame(fn);
  else if (window.webkitRequestAnimationFrame) {
    window.webkitRequestAnimationFrame(fn);
  } else setTimeout(fn, 16);
}

var view = {
  seed: 0,
  interval_ms: 0,
  pause_ms: 0,
  thumbs: false,
  index: 0,
  changedAt: 0,
  pausedUntil: 0,
};
var loaded = false;
var hasWelcome = false;
var infoUntil = 0;
var editUntil = 0;
var infoBox = document.querySelector('#info');
var searchBox = document.querySelector('#search');
var sortBox = document.querySelector('#sort-select');
var occasionOption = document.querySelector('#occasion-sort');
var wallControls = document.querySelector('#wall-controls');
var query = '';
var searchMatches = null;
var searchTimer = null;
var searchPending = false;
var searchPendingAt = 0;
var searchGeneration = 0;
var searchSent = 0;
var SEARCH_DELAY = 250;
var SEARCH_TIMEOUT = STALL;
var listing = [];
var order = [];
var place = {};
var sort = 0;
var occasionMeta = null;
var occasionLayout = null;
var yearCache = null;
var cache = new Map();
var refreshOrientation = {};
var revisions = {};
var epoch = 0;

function revisionOf(id) {
  return epoch + '/' + (revisions[id] || 0);
}
var thumbs = new Map();
var thumbArrivals = [];
var thumbRequests = [];
var thumbQueued = {};
var thumbAsked = {};
var names = {};
var metas = new Map();
var asked = {};
var waitingSince = 0;
var waitingId = -1;
var retryAt = 0;
var shown = -1;
var drag = null;
var slide = null;
var zoom = 0;
var pinch = null;
var zooming = null;
var pendingOpen = null;
var sheet = null;
var sheetDirty = true;
var sheetCells = [];
var wallScroll = 0;
var wheelDelta = 0;
var wallGlide = null;
var tap = null;
var touchedAt = 0;
var mouse = null;
var socket = null;
var hideButton = document.querySelector('#hide');
var rotateButton = document.querySelector('#rotate');

// Library ordering and search.
var SORTS = ['shuffle', 'oldest', 'newest', 'occasions'];

function occasionMode() {
  return sort === 3 && occasionMeta !== null;
}

var OCCASION_MONTH_DAYS = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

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

function occasionGroup(id) {
  var meta = occasionMeta && occasionMeta[id];
  return meta && meta.taken && meta.occasion && meta.label ? meta : null;
}

// Group named occasions while preserving capture order within blocks.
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

function queryTerms(text) {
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

function count() {
  return order.length;
}

function at(position) {
  return order[position];
}

function current() {
  var id = order[view.index];
  return id === undefined ? -1 : id;
}

// Rebuild the display's order and keep the current photo selected.
function applySort(stayOn) {
  order = listing.map(function (entry) {
    return entry.i;
  });
  if (sort === 3 && occasionMeta !== null) {
    order.sort(function (a, b) {
      var x = occasionDate(a);
      var y = occasionDate(b);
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
  trim();
}

function setSort(next) {
  if (next < 0 || next >= SORTS.length) return;
  if (next === 3 && occasionMeta === null) {
    if (sortBox) sortBox.value = SORTS[sort];
    return;
  }
  var was = current();
  touchedAt = now();
  catchScroll();
  sort = next;
  if (sortBox) sortBox.value = SORTS[sort];
  applySort(was);
  wallScroll = wallClamp(wallScroll);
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
  if (next === sort) {
    sortBox.value = SORTS[sort];
    return;
  }
  setSort(next);
}

function setSearchPending(pending) {
  if (searchPending === pending) {
    searchPendingAt = pending ? now() : 0;
    return;
  }
  searchPending = pending;
  searchPendingAt = pending ? now() : 0;
  invalidateSheet();
  requestPaint();
}

function searchChanged() {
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
  if (searchBox.value === query) return;
  catchScroll();
  query = searchBox.value;
  touchedAt = now();
  searchChanged();
}

function onSearchChange() {
  if (!searchBox) return;
  var changed = searchBox.value !== query;
  onSearchInput();
  if (changed || searchTimer !== null) requestSearch();
}

function onSearchKeyDown(event) {
  if (!searchBox || event.key !== 'Enter') return;
  if (event.preventDefault) event.preventDefault();
  if (searchBox.value !== query) onSearchInput();
  requestSearch();
}

// Drawing.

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
  g.setTransform(DPR, 0, 0, DPR, 0, 0);
  wallScroll = wallClamp(wallScroll);
  invalidateSheet();
  requestPaint();
}

function paint() {
  reveal();
  g.fillStyle = '#000000';
  g.fillRect(0, 0, W, H);
  var z = zoomNow();
  if (z === 0) {
    drawPhoto();
  } else {
    var direct = useDirectWall(z);
    var rebake = !direct && !pinch && !zooming &&
      (sheetDirty || scrolling());
    if (rebake) {
      bake();
      trim(sheetCells);
    }
    drawWall(z, direct);
  }
  drawOverlays();
  renderChrome();
  renderInfo();
}

function stalled() {
  return waitingSince !== 0 && now() - waitingSince >= STALL;
}

function reveal() {
  var id = current();
  if (cache.has(id)) shown = id;
}

function drawPhoto() {
  var off = offset();
  if (off === 0) {
    if (!cache.has(shown)) {
      if (!loaded) hint('Connecting\u2026');
      else if (count() === 0) hint('No photos');
      else if (stalled()) hint('No answer\u2026');
      else if (waitingSince !== 0) hint('Loading\u2026');
      return;
    }
    drawSlide(shown, 0);
    return;
  }
  var dir = off < 0 ? 1 : -1;
  drawSlide(current(), off);
  drawSlide(at(neighbour(view.index, dir)), off + dir * pitch());
}

function scaleFor(photo, orientation) {
  var nw = photo.naturalWidth || photo.width;
  var nh = photo.naturalHeight || photo.height;
  if (orientation < 1 || orientation > 8) orientation = 1;
  var swap = orientation >= 5 && orientation <= 8;
  var ow = swap ? nh : nw;
  var oh = swap ? nw : nh;
  var scale = Math.min(W / ow, H / oh);
  var w = Math.max(1, Math.round(ow * scale * DPR));
  var h = Math.max(1, Math.round(oh * scale * DPR));
  var out = document.createElement('canvas');
  out.width = w;
  out.height = h;
  var og = out.getContext('2d');
  if (orientation !== 1) {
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
  try {
    og.getImageData(0, 0, 1, 1);
  } catch (e) {}
  if (photo.close) photo.close();
  return out;
}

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

function drawSlide(id, dx) {
  var frame = cache.get(id);
  if (!frame) return;
  var r = fitRect(frame, 0, 0, W, H);
  r.x = snap(r.x + dx);
  r.y = snap(r.y);
  g.drawImage(frame, r.x, r.y, r.w, r.h);
}

function fitRect(frame, x, y, w, h) {
  var scale = Math.min(w / frame.width, h / frame.height);
  var dw = frame.width * scale;
  var dh = frame.height * scale;
  return { x: x + (w - dw) / 2, y: y + (h - dh) / 2, w: dw, h: dh };
}

function snap(v) {
  return Math.round(v * DPR) / DPR;
}

function easeOut(t) {
  var k = 1 - t;
  return 1 - k * k * k;
}

function drawOverlays() {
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
  if (wall && sortBox && sortBox.value !== SORTS[sort]) {
    sortBox.value = SORTS[sort];
  }
}

function renderInfo() {
  var hidden = infoUntil === 0;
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
    lines.push('');
    for (var i = 0; i < meta.length; i++) {
      lines.push(padTo(meta[i].label) + meta[i].value);
    }
  }
  var text = lines.join('\n');
  if (infoBox.textContent !== text) infoBox.textContent = text;
}

function padTo(label) {
  var text = label + ':';
  while (text.length < 15) text += ' ';
  return text;
}

function setInfo(on) {
  infoUntil = on ? now() + INFO_FOR : 0;
  renderInfo();
}

function toggleInfo() {
  setInfo(infoUntil === 0);
}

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
  if (on) hold();
}

function hint(text) {
  g.fillStyle = '#555555';
  g.font = Math.round(H / 26) + 'px system-ui, sans-serif';
  g.textAlign = 'center';
  g.textBaseline = 'middle';
  g.fillText(text, W / 2, H / 2);
}

// Clock.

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
    searchSent = 0;
    setSearchPending(false);
  }
  if (atWall() && !searchPending && touchedAt !== 0 &&
      t - touchedAt >= Math.max(view.pause_ms, BROWSE_MIN)) {
    closeWall();
  }
  if (view.pausedUntil !== 0 && t >= view.pausedUntil) {
    view.pausedUntil = 0;
    view.changedAt = t;
  }
  var held = view.pausedUntil !== 0;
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

// Paging.

function neighbour(from, delta) {
  var n = Math.max(1, count());
  return ((from + delta) % n + n) % n;
}

function pitch() {
  return W + Math.max(8, Math.round(W * GAP));
}

function offset() {
  if (drag) return drag.axis === 'x' ? drag.dx : 0;
  if (!slide) return 0;
  var t = (now() - slide.at) / slide.ms;
  if (t >= 1) return slide.to;
  return slide.from + (slide.to - slide.from) * easeOut(t);
}

function pulling() {
  if (drag && drag.axis === 'x' && drag.dx !== 0) return drag.dx < 0 ? 1 : -1;
  return slide ? slide.dir : 0;
}

function travel(dir, from, v) {
  var to = -dir * pitch();
  if (dir === 0 && from === 0) return;
  var span = Math.abs(to - from);
  slide = {
    dir: dir,
    from: from,
    to: to,
    at: now(),
    ms: Math.max(150, Math.min(300, (3 * span) / Math.max(0.6, Math.abs(v)))),
  };
  requestPaint();
}

function land() {
  var dir = slide.dir;
  slide = null;
  if (dir === 0) return;
  pendingOpen = null;
  setEditing(false);
  view.index = neighbour(view.index, dir);
  view.changedAt = now();
  prefetch();
}

var queued = false;

function requestPaint() {
  if (queued) return;
  queued = true;
  requestFrame(step);
}

function finishWallClose() {
  touchedAt = 0;
  prefetch();
}

function step() {
  queued = false;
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
  releaseThumbs();
  paint();
  if (slide || zooming || wallGlide) requestPaint();
}

function advance(delta) {
  pendingOpen = null;
  if (delta !== 0) setEditing(false);
  view.index = neighbour(view.index, delta);
  prefetch();
}

function page(delta) {
  if (count() === 0 || drag || slide) return;
  advance(delta);
  hold();
  prefetch();
  requestPaint();
}

function hold() {
  view.pausedUntil = now() + view.pause_ms;
}

function release(dx, vx) {
  var dir = dx < 0 ? 1 : -1;
  if (Math.abs(dx) < 1) dir = vx < 0 ? 1 : -1;
  var over = Math.abs(dx) >= pitch() * COMMIT || Math.abs(vx) >= FLICK;
  travel(over ? dir : 0, dx, vx);
  if (over) hold();
}

// Wall and pinch.

function browsing() {
  return zoom !== 0 || pinch !== null || zooming !== null;
}

function atWall() {
  return zoom === 1 && !pinch && !zooming && !scrolling();
}

function scrolling() {
  return (tap !== null && tap.drag) || wallGlide !== null;
}

function zoomNow() {
  if (pinch) return pinch.zoom;
  if (!zooming) return zoom;
  var t = (now() - zooming.at) / zooming.ms;
  if (t >= 1) return zooming.to;
  return zooming.from + (zooming.to - zooming.from) * easeOut(t);
}

function zoomTo(to, from) {
  if (from === undefined) from = zoomNow();
  zoom = from;
  if (from === to) {
    if (to === 0 && !browsing()) {
      finishWallClose();
      renderChrome();
      requestPaint();
    }
    return;
  }
  zooming = { from: from, to: to, at: now(), ms: ZOOM_MS };
  renderChrome();
  requestPaint();
}

function openWall() {
  if (count() === 0) return;
  pendingOpen = null;
  setInfo(false);
  setEditing(false);
  showCurrent();
  if (sheetDirty || !sheet) bake();
  touchedAt = now();
  zoomTo(1);
}

function closeWall() {
  hold();
  catchScroll();
  if (sheetDirty || !sheet) bake(current());
  zoomTo(0);
}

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

// Wall geometry.

function stripH() {
  return Math.max(34, Math.round(H * 0.07));
}

var WALL_ROWS = 2.25;
var WALL_SLACK_ROWS = 2;

function wallBox() {
  return Math.max(1, H - stripH());
}

function wallMinCols() {
  return W >= H ? 3 : 2;
}

function wallPad() {
  return Math.max(4, Math.round(Math.min(W, H) * 0.012));
}

function wallTile() {
  var pad = wallPad();
  return Math.max(1, Math.min(
    (W - pad * (wallMinCols() + 1)) / wallMinCols(),
    (wallBox() - pad * (WALL_ROWS + 1)) / WALL_ROWS
  ));
}

function wallCols() {
  var pad = wallPad();
  return Math.max(
    wallMinCols(),
    Math.floor((W + pad) / (wallTile() + pad))
  );
}

function wallGap() {
  return (W - wallCols() * wallTile()) / (wallCols() + 1);
}

function wallStep() {
  return wallTile() + wallPad();
}

function wallStepX() {
  return wallTile() + wallGap();
}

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

function wallHeight() {
  if (occasionMode()) return occasionLayoutForWall().height;
  var rows = Math.ceil(wallCount() / wallCols());
  return wallPad() + rows * wallStep();
}

function wallMax() {
  return Math.max(0, wallHeight() - wallBox());
}

function wallClamp(y) {
  return clamp(y, 0, wallMax());
}

function scrollNow() {
  if (tap && tap.drag) return tap.scroll;
  if (!wallGlide) return wallScroll;
  var t = (now() - wallGlide.at) / wallGlide.ms;
  if (t >= 1) return wallGlide.to;
  return wallGlide.from + (wallGlide.to - wallGlide.from) * easeOut(t);
}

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

function catchScroll(flushWheel) {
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
  if (flushWheel !== false) applyWheelDelta();
  wallScroll = wallClamp(wallScroll);
  if (wasScrolling || wallScroll !== oldScroll) invalidateSheet();
}

function scrollWall(from, to, ms) {
  wallScroll = from;
  if (from === to) return;
  wallGlide = { from: from, to: to, at: now(), ms: ms };
  invalidateSheet();
  requestPaint();
}

// Year navigation.

function filenameYear(name) {
  var base = String(name || '');
  var slash = base.lastIndexOf('/');
  if (slash >= 0) base = base.slice(slash + 1);
  var match = /^(\d{4})\d{2}\d{2}-/.exec(base);
  return match ? match[1] : null;
}

var UNDATED = 'Undated';

function yearOf(id) {
  if (occasionMode()) {
    var date = occasionDate(id);
    return date && date.length >= 4 ? date.slice(0, 4) : UNDATED;
  }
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
  var list = yearCache && wallStateMatches(yearCache) && yearCache.list
    ? yearCache.list : wallOrder();
  if (!list.length) return null;
  var cols = wallCols();
  var rows = Math.ceil(list.length / cols);
  row = Math.floor((probe - wallPad()) / wallStep());
  row = clamp(row, 0, rows - 1);
  return yearOf(list[row * cols]);
}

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

function showCurrent() {
  var list = wallOrder();
  if (!list.length) {
    wallScroll = 0;
    invalidateSheet();
    return;
  }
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
  y = top - (wallBox() - wallTile()) / 2;
  wallScroll = wallClamp(y);
  invalidateSheet();
}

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
  if (arrival.revision !== revisionOf(arrival.id)) return;
  thumbs.set(arrival.id, arrival.photo);
  invalidateSheet();
}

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
    if (revision !== revisionOf(id)) return;
    thumbArrivals.push({ id: id, photo: photo, revision: revision });
    requestPaint();
  };
  photo.src = thumbUrl(name);
}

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

function flushSheet(context) {
  try {
    context.getImageData(0, 0, 1, 1);
  } catch (e) {}
}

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
    var frame = (cell.id === fullId ? cache.get(cell.id) : null) ||
      thumbs.get(cell.id) || cache.get(cell.id);
    if (!frame) {
      askThumb(cell.id, visible);
      continue;
    }
    if (!visible) continue;
    context.fillStyle = '#000000';
    context.fillRect(cell.x, cell.y, cell.w, cell.h);
    var r = fitRect(frame, cell.x, cell.y, cell.w, cell.h);
    context.drawImage(frame, snap(r.x), snap(r.y), r.w, r.h);
  }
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

function bake(fullId) {
  var atScroll = scrollNow();
  sheetCells = cells(atScroll);
  if (!sheet) sheet = document.createElement('canvas');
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

function useDirectWall(z) {
  return z === 1 && !pinch && !zooming && (sheetDirty || scrolling());
}

function drawWall(z, direct) {
  if (direct === undefined) direct = useDirectWall(z);
  if (direct) {
    if (scrolling()) invalidateSheet();
    var atScroll = scrollNow();
    sheetCells = cells(atScroll);
    trim(sheetCells);
    g.globalAlpha = 1;
    drawSheet(g, undefined, atScroll);
  } else {
    if (!sheet) bake();
    if (sheet) {
      g.globalAlpha = z < SHEET_IN ? z / SHEET_IN : 1;
      g.drawImage(sheet, 0, 0, W, H);
      g.globalAlpha = 1;
    }
  }
  drawZoom(shown, z);
}

function drawZoom(id, z) {
  var frame = cache.get(id);
  if (!frame) return;
  var cell = cellOf(id);
  var to = cell
    ? fitRect(frame, cell.x, cell.y, cell.w, cell.h)
    : fitRect(frame, W / 2, H / 2, 0, 0);
  var big = fitRect(frame, 0, 0, W, H);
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

function invalidateSheet() {
  sheetDirty = true;
}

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
  pendingOpen = id;
  askFor(id, true);
  if (cache.has(id)) {
    closeOverCell();
    return;
  }
  touchedAt = now();
  hold();
  if (waitingSince === 0) waitingSince = now();
  requestPaint();
}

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

function photoAt(x, y) {
  if (y >= wallBox()) return -1;
  if (yearAt(x, y) !== null) return -1;
  var i = placeAt(x, y);
  if (i < 0) return -1;
  var list = wallOrder();
  return i < list.length ? list[i] : -1;
}

function chooseAt(x, y) {
  wheelDelta = 0;
  var year = yearAt(x, y);
  if (year !== null) {
    jumpToYear(year);
    return;
  }
  var id = photoAt(x, y);
  if (id !== -1) openCell(id);
}

function prefetchMouseDown(event) {
  if (event.button !== 0 || !atWall()) return;
  var id = photoAt(event.clientX, event.clientY);
  if (id !== -1) askFor(id);
}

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

function onMouseDown(event) {
  if (window.ontouchstart !== undefined || navigator.maxTouchPoints > 0) return;
  prefetchMouseDown(event);
}

// Wall scrolling.

function startScroll(event) {
  var p = event.touches[0];
  catchScroll();
  if (!p) return;
  tap = {
    x: p.clientX,
    y0: p.clientY,
    y: p.clientY,
    at: now(),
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
    if (Math.abs(dy) <= TAP && Math.abs(p.clientX - tap.x) <= TAP) return;
    if (Math.abs(p.clientX - tap.x) > Math.abs(dy)) {
      tap = null;
      return;
    }
    tap.drag = true;
    tap.y = tap.y0 + (dy < 0 ? -TAP : TAP);
    dy = p.clientY - tap.y;
  }
  var max = wallMax();
  var want = tap.from - dy;
  tap.scroll = want < 0
    ? want * SCROLL_SOFT
    : want > max ? max + (want - max) * SCROLL_SOFT : want;
  var t = now();
  if (t - tap.at >= SAMPLE) {
    tap.v = tap.v * 0.6 + ((p.clientY - tap.lastY) / (t - tap.at)) * 0.4;
    tap.lastY = p.clientY;
    tap.at = t;
  }
  invalidateSheet();
  requestPaint();
}

function endScroll() {
  var chose = tap;
  var y = chose.drag ? chose.scroll : wallScroll;
  tap = null;
  wallScroll = y;
  if (!chose.drag) {
    if (atWall() && now() - chose.at <= TAP_MS) {
      chooseAt(chose.x, chose.y);
    }
    return;
  }
  var v = now() - chose.at > STILL ? 0 : chose.v;
  var ms = Math.max(
    SCROLL_NUDGE,
    Math.min(SCROLL_MOMENTUM, Math.abs(v) * 300)
  );
  var to = wallClamp(y - (v * ms) / 3);
  if (to === y) {
    scrollWall(y, wallClamp(y), SCROLL_NUDGE);
    return;
  }
  scrollWall(y, to, ms);
}

function nudgeWall(dy) {
  catchScroll();
  touchedAt = now();
  scrollWall(wallScroll, wallClamp(wallScroll + dy), SCROLL_NUDGE);
}

// Photos.

// Keep the current photo and its neighbours ready.
function prefetch() {
  if (count() === 0 || browsing()) return;
  askFor(at(view.index));
  for (var d = -BEHIND; d <= AHEAD; d++) askFor(at(neighbour(view.index, d)));
}

// Request a photo unless it is held or already pending.
function askFor(id, retry) {
  if (id === undefined || cache.has(id)) return;
  if (asked[id] === 'failed') {
    if (!retry) return;
  } else if (asked[id]) return;
  if (send({ type: 'want', id: id })) asked[id] = true;
}

function readMeta(id, bytes, orientation) {
  if (typeof readExif !== 'function') return;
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
  if (asked[id] === 'failed' || asked[id] === 'decoding') return;
  if (!asked[id]) {
    delete asked[id];
    return;
  }
  var expected = refreshOrientation[id];
  if (expected !== undefined && expected !== orientation) return;
  var revision = revisionOf(id);
  var bytes = new Uint8Array(buffer.slice(HEADER));
  asked[id] = 'decoding';
  decodePhoto(bytes, mime(bytes), function (photo) {
    if (!photo) {
      if (revision !== revisionOf(id)) return;
      asked[id] = 'failed';
      if (pendingOpen === id) closeWall();
      return;
    }
    if (revision !== revisionOf(id)) {
      if (photo.close) photo.close();
      return;
    }
    delete asked[id];
    readMeta(id, bytes, orientation);
    cache.set(id, scaleFor(photo, orientation));
    trim();
    finishPendingOpen(id);
    invalidateSheet();
    if (id === at(neighbour(view.index, pulling())) || browsing()) {
      invalidateSheet();
      requestPaint();
    }
  });
}

function distance(a, b) {
  var n = Math.max(1, count());
  var d = Math.abs(a - b) % n;
  return Math.min(d, n - d);
}

// Keep only the current neighborhood and visible wall cells.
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
    metas.delete(doomed[i]);
    thumbs.delete(doomed[i]);
    cancelThumbRequest(doomed[i], true);
    delete thumbAsked[doomed[i]];
  }
  return doomed.length > 0;
}

// Server messages.

function wasRenumbered(photos) {
  for (var i = 0; i < photos.length; i++) {
    var known = names[photos[i].i];
    if (known !== undefined && known !== photos[i].n) return true;
  }
  return false;
}

function onWelcome(msg) {
  var was = current();
  occasionMeta = null;
  occasionLayout = null;
  yearCache = null;
  if (occasionOption) occasionOption.disabled = true;
  if (sort === 3) sort = 0;
  var libraryChanged = !hasWelcome || msg.seed !== view.seed ||
    (msg.photos ? wasRenumbered(msg.photos) : true);
  var resetCache = !loaded || libraryChanged;
  view.seed = msg.seed;
  view.interval_ms = msg.interval_ms;
  view.pause_ms = msg.pause_ms;
  view.thumbs = msg.thumbs === true;
  loaded = true;
  listing = msg.photos || [];
  names = {};
  for (var i = 0; i < listing.length; i++) {
    names[listing[i].i] = listing[i].n;
  }
  applySort(was);
  if (resetCache) {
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
  asked = {};
  thumbAsked = {};
  view.changedAt = now();
  view.pausedUntil = 0;
  waitingSince = 0;
  waitingId = -1;
  retryAt = 0;
  dropGestures();
  requestPaint();
  prefetch();
  requestSearch();
}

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

function onRemoved(id) {
  var was = current();
  for (var i = 0; i < listing.length; i++) {
    if (listing[i].i === id) {
      listing.splice(i, 1);
      break;
    }
  }
  applySort(was);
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
  if (shown === id) shown = -1;
  waitingSince = 0;
  waitingId = -1;
  retryAt = 0;
  dropGestures();
  requestPaint();
  prefetch();
}

function onThumb(id) {
  if (!thumbAsked[id]) return;
  cancelThumbRequest(id);
  delete thumbAsked[id];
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

// Connection.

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
    loaded = false;
    searchSent = 0;
    setSearchPending(false);
    requestPaint();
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

// Gestures.

function onTouchStart(event) {
  var n = event.touches.length;
  if (n === 2) {
    dropPull();
    setInfo(false);
    setEditing(false);
    catchScroll();
    startPinch(event);
    return;
  }
  if (n !== 1) {
    if (pinch) endPinch();
    dropPull();
    catchScroll();
    return;
  }
  if (browsing()) {
    drag = null;
    startScroll(event);
    return;
  }
  slide = null;
  var first = event.touches[0];
  var startedAt = now();
  drag = {
    x0: first.clientX,
    y0: first.clientY,
    startedAt: startedAt,
    dx: 0,
    dy: 0,
    axis: null,
    vx: 0,
    lastX: first.clientX,
    at: startedAt,
  };
  requestPaint();
}

function dropPull() {
  var dx = drag ? drag.dx : 0;
  drag = null;
  slide = null;
  if (dx !== 0) travel(0, dx, 0);
}

function onTouchMove(event) {
  event.preventDefault();
  if (pinch) {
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
    drag.vx = drag.vx * 0.6 + ((x - drag.lastX) / (t - drag.at)) * 0.4;
  }
  drag.lastX = x;
  drag.at = t;
  drag.dx = x - drag.x0;
  drag.dy = y - drag.y0;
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
  if (axis === 'x') {
    if (now() - liftedAt > STILL) vx = 0;
    release(dx, vx);
    return;
  }
  if (Math.abs(dy) >= SWIPE_V && Math.abs(dy) >= Math.abs(dx) * LEAD) {
    setEditing(false);
    setInfo(dy < 0);
    return;
  }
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

function spreadOf(a, b) {
  var dx = a.clientX - b.clientX;
  var dy = a.clientY - b.clientY;
  return Math.sqrt(dx * dx + dy * dy);
}

function startPinch(event) {
  var d = spreadOf(event.touches[0], event.touches[1]);
  if (d < MIN_TOUCH || count() === 0) {
    pinch = null;
    return;
  }
  catchScroll();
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
  var to = z >= ZOOM_COMMIT ? 1 : 0;
  if (to === 0 && was > 0) hold();
  zoomTo(to, z);
}

function clamp(v, lo, hi) {
  return v < lo ? lo : v > hi ? hi : v;
}

function onKeyDown(event) {
  var target = event.target;
  var tag = target && target.tagName ? target.tagName.toUpperCase() : '';
  if (tag === 'INPUT' || tag === 'SELECT' || tag === 'TEXTAREA' ||
      tag === 'OPTION') return;
  if (event.key === 'Escape') {
    if (browsing()) closeWall();
    else openWall();
  } else if (event.key === 'Enter') {
    if (browsing()) closeWall();
  } else if (event.key === 'ArrowUp') {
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
    if (!browsing()) toggleInfo();
  }
}

function onClick(event) {
  if (window.ontouchstart !== undefined || navigator.maxTouchPoints > 0) {
    return;
  }
  if (atWall() || yearAt(event.clientX, event.clientY) !== null) {
    chooseAt(event.clientX, event.clientY);
    return;
  }
  if (!browsing() && settled()) toggleEditing();
}

function onWheel(event) {
  if (!browsing()) {
    wheelDelta = 0;
    return;
  }
  if (event.preventDefault) event.preventDefault();
  catchScroll(false);
  touchedAt = now();
  var delta = event.deltaY;
  if (event.deltaMode === 1) delta *= 16;
  else if (event.deltaMode === 2) delta *= wallBox();
  wheelDelta += delta;
  requestPaint();
}

// Hiding and rotation.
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
  if (window.alert) {
    window.alert('Could not rotate photo: ' + (msg.message || 'server refused'));
  }
}

function onRotateClick() {
  if (!settled()) return;
  var id = current();
  if (!send({ type: 'rotate', id: id })) return;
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

// Wiring.

window.addEventListener('resize', resize);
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
if (sortBox) {
  sortBox.addEventListener('input', onSortChange, false);
  sortBox.addEventListener('change', onSortChange, false);
}
document.addEventListener('visibilitychange', function () {
  if (document.visibilityState === 'visible') resize();
});
canvas.addEventListener('touchstart', onTouchStart, false);
canvas.addEventListener('touchmove', onTouchMove, false);
canvas.addEventListener('touchend', onTouchEnd, false);
canvas.addEventListener('touchcancel', onTouchCancel, false);
canvas.addEventListener('click', onClick, false);
canvas.addEventListener('wheel', onWheel, false);
canvas.addEventListener('mousedown', onMouseDown, false);
canvas.addEventListener('mousemove', onMouseMove, false);
canvas.addEventListener('mouseleave', onMouseLeave, false);

if (occasionOption) occasionOption.disabled = true;
resize();
connect();
setInterval(tick, TICK);