// A headless run of the test pages in `client/`, for `pnpm test`.
//
// There is no build step here and nothing to add. The pages *are* the tests,
// served to the display exactly as they sit in the repo, so this file only
// gives a page what a browser gives it — a document, a canvas that accepts
// drawing and declines to draw, a monotonic clock, and no network — runs its
// scripts in order, then reads the report back off the page and turns failures
// into an exit status.
//
// The pages stay pages because of where they have to run: the browser that
// matters is an iPad 2 on iOS 9.3, with no module loader and no test runner,
// and a syntax error it cannot parse looks exactly like a server that never
// answered. Node proves the arithmetic on every commit; only the display
// proves the parsing. Open `selftest.html` and `walltest.html` there too
// after touching what they cover.
'use strict';

const fs = require('fs');
const path = require('path');
const vm = require('vm');

const CLIENT = path.join(__dirname, '..', 'client');
const PAGES = ['selftest.html', 'walltest.html'];

const noop = () => {};

// A canvas that takes the drawing and keeps nothing. Nothing here asserts on
// pixels — that is the display's job — so the whole 2D context can be a set of
// functions that do nothing, plus the one call that has to answer something:
// `scaleFor` reads a pixel back to force a scale to happen now rather than at
// the first draw, and a missing answer would throw in the middle of it.
function context2d() {
  return {
    setTransform: noop,
    save: noop,
    restore: noop,
    translate: noop,
    rotate: noop,
    fillRect: noop,
    clearRect: noop,
    drawImage: noop,
    strokeRect: noop,
    fillText: noop,
    getImageData: () => ({ data: [0, 0, 0, 0] }),
    measureText: () => ({ width: 0 }),
  };
}

function element(tag) {
  const ctx = context2d();
  return {
    tagName: tag,
    width: 0,
    height: 0,
    hidden: false,
    value: '',
    textContent: '',
    className: '',
    innerHTML: '',
    style: {},
    listeners: {},
    getContext: () => ctx,
    addEventListener(type, listener) {
      (this.listeners[type] || (this.listeners[type] = [])).push(listener);
    },
    dispatchEvent(event) {
      const listeners = this.listeners[event.type] || [];
      for (const listener of listeners) listener.call(this, event);
    },
  };
}

function documentStub() {
  const byTag = {};
  const byId = {};
  const doc = {
    visibilityState: 'visible',
    title: '',
    createElement: (tag) => element(tag),
    createEvent: () => ({
      initEvent(type) { this.type = type; },
    }),
    addEventListener: noop,
    getElementById: (id) => byId[id] || (byId[id] = element('div')),
    querySelector: (selector) => {
      const id = selector.replace(/^#/, '');
      const tag = selector.toLowerCase();
      if (byId[id]) return byId[id];
      if (byTag[tag]) return byTag[tag];
      return null;
    },
  };
  // The elements `viewer.js` reaches for by name at load, and the two every
  // page writes its report into. Same objects under a name and under a
  // selector, so a page that asks for `#photo` gets the canvas rather than a
  // div created by an earlier `getElementById`.
  const seed = {
    photo: element('canvas'),
    info: element('div'),
    hide: element('button'),
    rotate: element('button'),
    search: element('input'),
    'sort-select': element('select'),
    'occasion-sort': element('option'),
    'wall-controls': element('div'),
    summary: element('p'),
    log: element('pre'),
  };
  Object.assign(byTag, seed);
  Object.assign(byId, seed);
  byId['wall-controls'].hidden = true;
  return doc;
}

// One page's worth of world. A fresh context per page, so a global one page
// leaves behind cannot settle a question the next one is asking.
function world() {
  const started = Number(process.hrtime.bigint()) / 1e6;
  const sandbox = {
    console,
    document: documentStub(),
    navigator: { maxTouchPoints: 0 },
    location: { protocol: 'http:', host: 'localhost:8124' },
    innerWidth: 1024,
    innerHeight: 768,
    addEventListener: noop,
    requestAnimationFrame: noop,
    webkitRequestAnimationFrame: noop,
    setInterval: () => 0,
    setTimeout: () => 0,
    clearTimeout: () => {},
    performance: {
      now: () => Number(process.hrtime.bigint()) / 1e6 - started,
    },
    // A photo's bytes arrive over a socket nothing here opens, and a small
    // copy over an `Image` nobody fetches. Both are inert: a `send` that
    // answers false is what keeps `prefetch` from marking a want as in flight.
    WebSocket: function Socket() {
      this.readyState = 0;
    },
    Image: function Image() {},
    Blob: function Blob() {},
    URL: { createObjectURL: () => 'blob:', revokeObjectURL: noop },
  };
  sandbox.WebSocket.OPEN = 1;
  sandbox.window = sandbox;
  return sandbox;
}

// Every `<script>` in the page, in the order the browser would take them: a
// `src` read off disk, an inline block used as written. No parsing beyond
// that, which is the whole trick — the page runs the same bytes it serves.
function scripts(html) {
  const out = [];
  const tag = /<script\b([^>]*)>([\s\S]*?)<\/script>/gi;
  let found;
  while ((found = tag.exec(html)) !== null) {
    const src = /\bsrc\s*=\s*["']([^"']+)["']/i.exec(found[1]);
    if (src) {
      const file = path.join(CLIENT, src[1].replace(/^\/+/, ''));
      out.push({ name: src[1], code: fs.readFileSync(file, 'utf8') });
    } else if (found[2].trim()) {
      out.push({ name: 'inline', code: found[2] });
    }
  }
  return out;
}

function run(page) {
  const sandbox = world();
  const context = vm.createContext(sandbox);
  const file = path.join(CLIENT, page);
  let threw = null;
  for (const script of scripts(fs.readFileSync(file, 'utf8'))) {
    try {
      vm.runInContext(script.code, context, { filename: script.name });
    } catch (err) {
      threw = err;
      break;
    }
  }
  const log = sandbox.document.getElementById('log');
  const summary = sandbox.document.getElementById('summary');
  return {
    page,
    threw,
    lines: (log && log.innerHTML ? log.innerHTML : '').replace(/<[^>]*>/g, ''),
    said: summary && summary.textContent ? summary.textContent : '',
    verdict: summary ? summary.className : '',
  };
}

let failed = 0;
for (const page of PAGES) {
  const result = run(page);
  const lines = result.lines.split('\n').filter((line) => line.length);
  const failures = lines.filter((line) => line.indexOf('FAIL') === 0);
  const ok = !result.threw && result.verdict === 'pass' && failures.length === 0;
  console.log(`\n${page}`);
  console.log(lines.join('\n'));
  if (result.threw) {
    console.log(`  threw: ${result.threw.message}`);
  }
  console.log(`  ${ok ? 'PASS' : 'FAIL'} ${result.said}`);
  if (!ok) failed += 1;
}

if (failed) {
  console.log(`\n${failed} page(s) failed`);
  process.exitCode = 1;
}
