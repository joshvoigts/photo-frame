'use strict';

// ---------------------------------------------------------------
// EXIF, read off the bytes a photo arrived as.
//
// The slideshow path sends an orientation-neutral copy of the file and puts
// the real orientation in the frame header. The remaining EXIF block is read
// here, out of the same bytes handed to the decoder — no pixel is touched. The
// header value is used for rendering and to keep the info plate's Orientation
// line truthful. The separate tile-search path reads bounded headers for
// captions; it never needs to send those bytes through the slideshow.
//
// Two jobs live in that block. The camera tags are most of the plate, and
// `UserComment` carries a photo-collect packet: `key=value` lines with the
// caption, the model's probabilities, the source's format and pixels, and the
// path it came from. The plate shows the caption, what the photo was called
// and where it came from; the packet section below says what is left unread,
// and why.
//
// ES5 like the rest of the page, and defensive throughout. EXIF is a
// format written by hundreds of firmware versions, every offset in it is
// read straight off the file, and a malformed block has to cost the info
// plate its extra lines rather than the photo on the glass. Every read
// is bounds-checked, the IFD walk is bounded three ways, and the one
// exported function cannot throw.
//
// The whole file is an IIFE: viewer.js is a plain script sharing this
// global scope, and a name like `trim` or `lines` colliding with it
// would be a very confusing way to break the slideshow.
// ---------------------------------------------------------------

(function (root) {
  // Bytes one value of each EXIF type takes, indexed by the type number.
  // Single and double (11 and 12) are sized but never read: nothing the
  // plate shows is stored as a float.
  var EXIF_SIZE = [0, 1, 1, 2, 4, 8, 1, 1, 2, 4, 8, 4, 8];

  // Ceiling on how many values one entry may claim.
  //
  // Sized for the longest thing a photo carries rather than the longest thing
  // a *camera* carries. A caption is a sentence, but the provenance packet in
  // `UserComment` is `key=value` lines and runs to tens of kilobytes once a
  // photo has absorbed a burst, and a cap sized for the first silently returns
  // `null` for the second — a photo then simply shows no packet, which looks
  // like a photo with no packet. The bounds check below is what actually
  // protects the read; this one is only against an absurd count.
  var MAX_COUNT = 65536;

  // -------------------------------------------------------------
  // Down to the EXIF block
  // -------------------------------------------------------------

  // Where the TIFF header starts, or -1 when the file carries no EXIF.
  //
  // A JPEG is markers and then compressed data. EXIF rides in an APP1
  // segment as `Exif\0\0` followed by a TIFF header; XMP also lives in
  // APP1, so that name is what tells the two apart.
  function exifAt(bytes) {
    if (bytes.length < 4 || bytes[0] !== 0xff || bytes[1] !== 0xd8) {
      return -1;
    }
    var p = 2;
    while (p + 3 < bytes.length) {
      if (bytes[p] !== 0xff) return -1; // the marker chain is lost
      var marker = bytes[p + 1];
      // Fill bytes between markers, and the markers that carry no length
      // field at all: RST0-RST7, SOI, EOI and TEM.
      if (marker === 0xff) {
        p += 1;
        continue;
      }
      if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd9)) {
        p += 2;
        continue;
      }
      // From the start of scan on, everything is compressed data.
      if (marker === 0xda) return -1;
      var size = (bytes[p + 2] << 8) | bytes[p + 3];
      if (size < 2 || p + 2 + size > bytes.length) return -1;
      if (
        marker === 0xe1 &&
        size >= 8 &&
        bytes[p + 4] === 0x45 &&
        bytes[p + 5] === 0x78 &&
        bytes[p + 6] === 0x69 &&
        bytes[p + 7] === 0x66 &&
        bytes[p + 8] === 0x00 &&
        bytes[p + 9] === 0x00
      ) {
        return p + 10;
      }
      p += 2 + size;
    }
    return -1;
  }

  // -------------------------------------------------------------
  // TIFF: the byte order, the IFDs, and the values inside them
  // -------------------------------------------------------------

  function Tiff(bytes, at) {
    this.b = bytes;
    this.at = at; // where the TIFF header starts
    this.n = bytes.length;
    this.seen = {}; // IFD offsets already walked, against loops
    this.found = {}; // tag id -> value
    var a = bytes[at];
    var b = bytes[at + 1];
    // "II" is little endian and "MM" is big; anything else is not a TIFF
    // and is treated as one that cannot be read.
    var little = a === 0x49 && b === 0x49;
    var big = a === 0x4d && b === 0x4d;
    this.le = little;
    this.ok = (little || big) && this.u16(at + 2) === 42;
  }

  Tiff.prototype.u16 = function (o) {
    if (o < 0 || o + 1 >= this.n) return 0;
    return this.le
      ? this.b[o] | (this.b[o + 1] << 8)
      : (this.b[o] << 8) | this.b[o + 1];
  };

  Tiff.prototype.u32 = function (o) {
    if (o < 0 || o + 3 >= this.n) return 0;
    var value = this.le
      ? this.u16(o) | (this.u16(o + 2) << 16)
      : (this.u16(o) << 16) | this.u16(o + 2);
    return value >>> 0;
  };

  // The signed reading of the same four bytes, which is what the
  // exposure compensation and the GPS altitude are stored as.
  Tiff.prototype.s32 = function (o) {
    return this.u32(o) | 0;
  };

  // One value out of one IFD entry, or null when it cannot be read.
  // Rationals come back as numbers: the plate wants "1/200 s" and "f/2.8"
  // rather than the fractions, and every rational in a photo is exact
  // enough that rounding the division loses nothing.
  Tiff.prototype.value = function (type, count, at) {
    var size = EXIF_SIZE[type];
    if (!size || type === 11 || type === 12) return null;
    if (count < 1 || count > MAX_COUNT) return null;
    if (at < 0 || at + size * count > this.n) return null;
    var i;
    if (type === 2) {
      // ASCII, NUL terminated, and the count includes the terminator.
      // Bytes above 127 are the writer's own charset rather than something to
      // pass through one at a time — see `decodeText`, which is what stops a
      // caption reading as `cafÃ©`. Control bytes are flattened first, which
      // is safe to do before decoding because no part of a multi-byte
      // sequence is ever below 0x80.
      var chars = [];
      for (i = 0; i < count; i++) {
        var c = this.b[at + i];
        if (c === 0) break;
        chars.push(c < 32 ? 32 : c);
      }
      return decodeText(chars);
    }
    var out = [];
    for (i = 0; i < count; i++) {
      if (type === 5 || type === 10) {
        var num = type === 5 ? this.u32(at + i * 8) : this.s32(at + i * 8);
        var den = type === 5 ? this.u32(at + i * 8 + 4) : this.s32(at + i * 8 + 4);
        out.push(den ? num / den : 0);
      } else if (type === 3 || type === 8) {
        out.push(this.u16(at + i * 2));
      } else if (type === 4 || type === 9) {
        out.push(type === 4 ? this.u32(at + i * 4) : this.s32(at + i * 4));
      } else {
        out.push(this.b[at + i]);
      }
    }
    return count === 1 ? out[0] : out;
  };

  // Walks one IFD and records every entry it can read. Offsets come off
  // the file, so the walk is bounded three ways: a depth cap, a set of
  // offsets already visited, and a bounds check before each entry.
  Tiff.prototype.walk = function (offset, depth) {
    if (depth > 2 || offset < 0) return;
    var start = this.at + offset;
    if (this.seen[start]) return;
    this.seen[start] = true;
    if (start + 2 > this.n) return;
    var count = this.u16(start);
    if (count < 1 || count > 512) return;
    if (start + 2 + count * 12 + 4 > this.n) return;
    for (var i = 0; i < count; i++) {
      var e = start + 2 + i * 12;
      var tag = this.u16(e);
      var type = this.u16(e + 2);
      var num = this.u32(e + 4);
      var size = EXIF_SIZE[type] * num;
      // A value of four bytes or fewer sits inside the entry itself;
      // anything longer is pointed at from it.
      var at = size <= 4 ? e + 8 : this.at + this.u32(e + 8);
      var value = this.value(type, num, at);
      if (value !== null) this.found[tag] = value;
    }
    // IFDs chain, though in practice there is only ever the one.
    this.walk(this.u32(start + 2 + count * 12), depth + 1);
  };

  // -------------------------------------------------------------
  // Text: two charsets and one informed guess
  // -------------------------------------------------------------

  // Strict UTF-8, or null for bytes a conforming encoder would not write.
  //
  // Strict rather than forgiving, because the only thing to do with the answer
  // is fall back to Latin-1 — and Latin-1 decodes *any* bytes. A lenient
  // reader that accepted an overlong form or a stray continuation byte would
  // hand back mojibake for a camera's Windows-1252 `Make` and leave nothing
  // further to try.
  function utf8(b) {
    var out = '';
    var i = 0;
    var n = b.length;
    var c, d, e, f, cp;
    while (i < n) {
      c = b[i];
      if (c < 0x80) {
        out += String.fromCharCode(c);
        i += 1;
        continue;
      }
      if (c >= 0xc2 && c <= 0xdf) {
        if (i + 1 >= n) return null;
        d = b[i + 1];
        if (d < 0x80 || d > 0xbf) return null;
        out += String.fromCharCode(((c & 0x1f) << 6) | (d & 0x3f));
        i += 2;
        continue;
      }
      if (c >= 0xe0 && c <= 0xef) {
        if (i + 2 >= n) return null;
        d = b[i + 1];
        e = b[i + 2];
        // 0xE0 cannot carry an overlong two-byte form, and 0xED cannot carry a
        // surrogate — the two ranges that a decoder has to refuse on its own.
        if (d < (c === 0xe0 ? 0xa0 : 0x80)) return null;
        if (d > (c === 0xed ? 0x9f : 0xbf)) return null;
        if (e < 0x80 || e > 0xbf) return null;
        out += String.fromCharCode(
          ((c & 0x0f) << 12) | ((d & 0x3f) << 6) | (e & 0x3f)
        );
        i += 3;
        continue;
      }
      if (c >= 0xf0 && c <= 0xf4) {
        if (i + 3 >= n) return null;
        d = b[i + 1];
        e = b[i + 2];
        f = b[i + 3];
        if (d < (c === 0xf0 ? 0x90 : 0x80)) return null;
        if (d > (c === 0xf4 ? 0x8f : 0xbf)) return null;
        if (e < 0x80 || e > 0xbf || f < 0x80 || f > 0xbf) return null;
        cp =
          ((c & 0x07) << 18) |
          ((d & 0x3f) << 12) |
          ((e & 0x3f) << 6) |
          (f & 0x3f);
        cp -= 0x10000;
        out += String.fromCharCode(
          0xd800 + (cp >> 10),
          0xdc00 + (cp & 0x3ff)
        );
        i += 4;
        continue;
      }
      return null; // 0x80-0xc1 and 0xf5-0xff are never valid
    }
    return out;
  }

  function latin1(b) {
    var out = '';
    for (var i = 0; i < b.length; i++) out += String.fromCharCode(b[i]);
    return out;
  }

  // UTF-16 little endian, which is what a `UNICODE\0` charset prefix promises
  // and what every other tool will assume of one.
  //
  // No surrogate pairing is needed: a JS string *is* a sequence of UTF-16 code
  // units, so appending them one at a time reassembles an astral character by
  // itself. A trailing odd byte is dropped, which is the right answer for a
  // viewer — photo-collect refuses such a packet rather than writing one.
  function utf16le(b) {
    var out = '';
    for (var i = 0; i + 1 < b.length; i += 2) {
      out += String.fromCharCode(b[i] | (b[i + 1] << 8));
    }
    return out;
  }

  // Decoding the bytes of a text tag.
  //
  // EXIF calls the type ASCII and means nothing of the kind: a caption written
  // by photo-collect is UTF-8 and a `Make` from a 2004 firmware is Latin-1, and
  // nothing in the file tells them apart. Trying UTF-8 first is the only order
  // that works, because a Latin-1 string whose high bytes happen to form valid
  // sequences is rare and an accented caption failing to decode is not.
  function decodeText(bytes) {
    var text = utf8(bytes);
    return text === null ? latin1(bytes) : text;
  }

  // -------------------------------------------------------------
  // photo-collect's provenance packet
  // -------------------------------------------------------------
  //
  // `UserComment` (0x9286) is where photo-collect writes what it knows about
  // the file it stamped: an eight-byte Exif charset prefix and then
  // `key=value` lines — `pc=1`, the source's format, bytes and mtime, its
  // pixels before any resize, its sha256 and perceptual hash, the path it came
  // from, the model's sixteen probabilities as JSON, the caption, and one line
  // per source dedup folded into this photo.
  //
  // Most of it stays unread, and that is a decision rather than an omission. A
  // sha256 and a nanosecond mtime exist so `rebuild` can re-create a database
  // and so an ingest can key its cache — jobs a display has no part in — and a
  // plate of hex is not information a wall can use. What the glass is good for
  // is the caption, what the photo was called, and where it came from, so those
  // are the lines this turns into. The rest is still in the tag map for anyone
  // who adds a line to `lines()` below.

  // The one payload shape this file reads. A `pc=` from a later build is
  // refused rather than parsed over: keys may have been renamed or dropped, and
  // guessing is how a viewer ends up printing somebody's perceptual hash under
  // the label "Caption".
  var PC_VERSION = 1;

  // The charset prefixes Exif puts in front of a `UserComment`, as bytes.
  var PC_ASCII = [
    0x41, 0x53, 0x43, 0x49, 0x49, 0x00, 0x00, 0x00, // "ASCII\0\0\0"
  ];
  var PC_UNICODE = [
    0x55, 0x4e, 0x49, 0x43, 0x4f, 0x44, 0x45, 0x00, // "UNICODE\0"
  ];

  // Question ids that are not categories.
  //
  // Inverted from photo-collect's list on purpose. The categories grow as a
  // library is calibrated, so a viewer that listed the ones it knew would go
  // stale quietly — a new question would simply never show up, which is a
  // missing line nobody would think to look for. Conditions are the closed end
  // of the set, and both of these say why a photo is weak rather than what it
  // is of, so hiding those is the half that can afford to fall behind: the cost
  // of forgetting one is a word on a plate.
  var NOT_A_CATEGORY = { blur: true, sensitive: true };

  // The probability at which an answer counts as a category.
  //
  // photo-collect reads its own from `[model] category_min`, and a viewer that
  // never sees the config cannot. 0.5 is that project's shipped default, so the
  // two agree unless an operator has moved it — in which case this plate is a
  // little more or a little less generous than `photo-collect stats`.
  var CATEGORY_MIN = 0.5;

  // The raw bytes one entry holds, as a plain array — a `UserComment` comes out
  // of the walk that way, and a typed array from anywhere else is normalised to
  // the same shape so the helpers below can index it.
  //
  // Only byte-ish values count. A `UserComment` written as type 2 text is
  // somebody's note in some other tool's spelling, and the NULs of a charset
  // prefix would already be gone by the time it reached here, so treating it as
  // a comment is both the safe and the correct answer.
  function bytesOf(value) {
    if (typeof value === 'number') return [value];
    // A `UserComment` that arrived as text is not a packet, whatever it says.
    if (typeof value === 'string') return null;
    if (!value || typeof value.length !== 'number') return null;
    var out = [];
    for (var i = 0; i < value.length; i++) out.push(value[i] & 0xff);
    return out;
  }

  function sameBytes(a, b) {
    if (!a || a.length < b.length) return false;
    for (var i = 0; i < b.length; i++) {
      if (a[i] !== b[i]) return false;
    }
    return true;
  }

  // The packet's `key=value` lines, or null when these bytes hold nothing this
  // file may read as one: no `UserComment`, a charset it does not speak, a
  // comment that is not ours at all, or a payload version from a build that has
  // not been written yet.
  function packet(found) {
    var raw = bytesOf(found[0x9286]);
    if (!raw || raw.length <= PC_ASCII.length) return null;
    var head = raw.slice(0, 8);
    var rest = raw.slice(8);
    var text = null;
    if (sameBytes(head, PC_ASCII)) {
      text = utf8(rest);
      if (text === null) text = latin1(rest);
    } else if (sameBytes(head, PC_UNICODE)) {
      text = utf16le(rest);
    }
    if (text === null) return null;

    // One pair per line, the value being everything after the first `=`,
    // because a source path contains both spaces and `=`. Repeated keys — every
    // `dup` line — stay in order rather than collapsing into one.
    var pairs = [];
    var rows = text.split('\n');
    for (var i = 0; i < rows.length; i++) {
      var eq = rows[i].indexOf('=');
      if (eq > 0) pairs.push([rows[i].slice(0, eq), rows[i].slice(eq + 1)]);
    }
    var version = parseInt(pick(pairs, 'pc'), 10);
    if (version !== PC_VERSION) return null;
    return pairs;
  }

  // The first value a key carried, or ''.
  function pick(pairs, key) {
    for (var i = 0; i < pairs.length; i++) {
      if (pairs[i][0] === key) return pairs[i][1];
    }
    return '';
  }

  // What the photo was called, out of the model's probabilities: every
  // question's id at or above the floor, strongest first and then
  // alphabetically — photo-collect's own reading of the same numbers.
  //
  // The JSON is keyed by question id and the question set changes between
  // releases, so nothing here is looked up in a table of names: an id from a
  // retired question shows as itself and a new one shows up without this file
  // changing. A `null` is a question the model failed to answer, which is not
  // an answer of zero and is not a category either.
  function categories(text) {
    if (!text) return '';
    var answers;
    try {
      answers = JSON.parse(text);
    } catch (err) {
      return '';
    }
    if (!answers || typeof answers !== 'object') return '';
    var hits = [];
    for (var id in answers) {
      if (!answers.hasOwnProperty(id)) continue;
      if (NOT_A_CATEGORY[id]) continue;
      var p = answers[id];
      if (typeof p !== 'number' || !isFinite(p) || p < CATEGORY_MIN) continue;
      hits.push([id, p]);
    }
    hits.sort(function (a, b) {
      if (b[1] !== a[1]) return b[1] - a[1];
      return a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0;
    });
    var names = [];
    for (var i = 0; i < hits.length; i++) names.push(hits[i][0]);
    return names.join(', ');
  }

  // -------------------------------------------------------------
  // What the tags mean
  // -------------------------------------------------------------

  var ORIENTATION = [
    '',
    'Normal',
    'Mirrored horizontally',
    'Rotated 180\u00b0',
    'Mirrored vertically',
    'Mirrored, rotated 90\u00b0 left',
    'Rotated 90\u00b0 right',
    'Mirrored, rotated 90\u00b0 right',
    'Rotated 90\u00b0 left',
  ];

  var PROGRAM = [
    '',
    'Manual',
    'Program',
    'Aperture priority',
    'Shutter priority',
    'Creative',
    'Action',
    'Portrait',
    'Landscape',
    'Bulb',
  ];

  var FLASH = {
    0: 'No flash',
    1: 'Fired',
    5: 'Fired, return not detected',
    7: 'Fired, return detected',
    9: 'Fired, compulsory',
    13: 'Fired, compulsory, return not detected',
    15: 'Fired, compulsory, return detected',
    16: 'Did not fire, suppressed',
    24: 'Auto, did not fire',
    25: 'Auto, fired',
    29: 'Auto, fired, return not detected',
    31: 'Auto, fired, return detected',
    32: 'No flash function',
    64: 'Modelling light',
    128: 'Red-eye reduction',
  };

  var METERING = {
    1: 'Average',
    2: 'Centre weighted',
    3: 'Spot',
    4: 'Multi-spot',
    5: 'Multi-segment',
    6: 'Partial',
    255: 'Other',
  };

  var LIGHT = {
    0: 'Unknown',
    1: 'Daylight',
    2: 'Fluorescent',
    3: 'Tungsten',
    4: 'Flash',
    9: 'Fine weather',
    10: 'Cloudy',
    11: 'Shade',
    12: 'Fluorescent H',
    13: 'Fluorescent W',
    14: 'White fluorescent',
    17: 'Standard light A',
    18: 'Standard light B',
    19: 'Standard light C',
    20: 'D55',
    21: 'D65',
    22: 'D75',
    23: 'D50',
    24: 'ISO studio tungsten',
    255: 'Other',
  };

  // Both of these start at zero, unlike the tables above: 0 is a real
  // value here, not "not defined".
  var EXPOSURE = ['Auto', 'Manual', 'Auto bracket'];
  var WHITE = ['Auto', 'Manual'];

  // -------------------------------------------------------------
  // Formatting
  // -------------------------------------------------------------

  // Rounded to `places` decimals with a trailing ".0" dropped, so 4 comes
  // out as "4" and 2.8 as "2.8".
  function round(value, places) {
    var p = Math.pow(10, places);
    return String(Math.round(value * p) / p);
  }

  // A description can be a paragraph, and a caption from a model that likes
  // full stops can outstay a plate. The plate scrolls, so this is a courtesy
  // rather than a guard.
  function clip(value) {
    return value.length > 200 ? value.slice(0, 199) + '\u2026' : value;
  }

  // "2019:07:14 09:31:22" reads better as "2019-07-14 09:31".
  function date(value) {
    if (value.length < 16) return value;
    return value.slice(0, 10).split(':').join('-') + value.slice(10, 16);
  }

  function shutter(value) {
    if (value <= 0) return '';
    return value >= 1
      ? round(value, 1) + ' s'
      : '1/' + Math.round(1 / value) + ' s';
  }

  function aperture(value) {
    return value > 0 ? 'f/' + round(value, 1) : '';
  }

  function focal(value) {
    return value > 0 ? round(value, 0) + ' mm' : '';
  }

  function compensation(value) {
    return (value > 0 ? '+' : '') + round(value, 1) + ' EV';
  }

  // Degrees, minutes and seconds as one rational each, into decimal
  // degrees. The reference is a letter, and south and west are negative.
  function degrees(dms, ref) {
    if (!dms || dms.length < 3) return 0;
    var value = dms[0] + dms[1] / 60 + dms[2] / 3600;
    return ref === 'S' || ref === 'W' ? -value : value;
  }

  // The plate's lines, in the order they are worth reading: what the photo is
  // and what was said about it, then what took it and when and where, then the
  // exposure, then everything else. Only tags the file actually carries are
  // emitted, so a phone photo shows a handful of lines and a DSLR original
  // shows most of them.
  function lines(found) {
    var out = [];
    var pc = packet(found);
    var described = typeof found[0x010e] === 'string' ? found[0x010e] : '';

    // Caption first: on a wall it is the one line that says what you are
    // looking at, where every line below it says only how. photo-collect
    // writes the sentence twice — into `ImageDescription`, which is the tag
    // every other tool reads, and into its packet — so the two get one line
    // here rather than two. When they are not the same sentence both are
    // shown, because a file whose tags disagree with its own packet is the
    // thing worth seeing.
    var caption = pc ? clip(pick(pc, 'alt')) : '';
    if (caption) {
      out.push({ label: 'Caption', value: caption });
    } else if (described) {
      out.push({ label: 'Description', value: clip(described) });
    }

    var called = pc ? categories(pick(pc, 'ans')) : '';
    if (called) out.push({ label: 'Categories', value: called });

    function text(id, label, format) {
      var value = found[id];
      if (typeof value !== 'string' || !value) return;
      if (format) value = format(value);
      if (!value) return;
      out.push({ label: label, value: clip(value) });
    }

    function number(id, label, format) {
      var value = found[id];
      if (typeof value !== 'number' || !isFinite(value)) return;
      var shown = format(value);
      if (shown) out.push({ label: label, value: shown });
    }

    function choice(id, label, table) {
      var value = found[id];
      if (typeof value !== 'number' || !table[value]) return;
      out.push({ label: label, value: table[value] });
    }

    text(0x010f, 'Make');
    text(0x0110, 'Model');
    text(0xa433, 'Lens make');
    text(0xa434, 'Lens model');
    text(0x9003, 'Taken', date);
    text(0x0132, 'Modified', date);
    choice(0x0112, 'Orientation', ORIENTATION);

    var width = found[0xa002];
    var height = found[0xa003];
    if (
      typeof width === 'number' &&
      typeof height === 'number' &&
      width > 0 &&
      height > 0
    ) {
      out.push({ label: 'Pixels', value: width + ' \u00d7 ' + height });
    }

    number(0x829a, 'Shutter', shutter);
    number(0x829d, 'Aperture', aperture);
    number(0x920a, 'Focal length', focal);
    number(0xa20e, '35 mm equiv', focal);

    // ISO is the one tag that is often an array rather than a number.
    var iso = found[0x8827];
    if (typeof iso === 'number' && iso > 0) {
      out.push({ label: 'ISO', value: 'ISO ' + iso });
    } else if (iso && iso.length) {
      out.push({ label: 'ISO', value: 'ISO ' + iso.join(', ') });
    }

    number(0x9204, 'Exposure comp', compensation);
    choice(0x8822, 'Program', PROGRAM);
    choice(0x9209, 'Flash', FLASH);
    choice(0x9207, 'Metering', METERING);
    choice(0x9208, 'Light source', LIGHT);
    choice(0xa402, 'Exposure mode', EXPOSURE);
    choice(0xa403, 'White balance', WHITE);

    // The lens a body reports about itself: two focal lengths and the
    // aperture at each end, either of which may be a single value.
    var spec = found[0xa432];
    if (spec && spec.length === 4 && spec[0] > 0) {
      var zoom =
        spec[0] === spec[1]
          ? round(spec[0], 0) + 'mm'
          : round(spec[0], 0) + '-' + round(spec[1], 0) + 'mm';
      var fast = aperture(spec[2]);
      var slow = aperture(spec[3]);
      var range =
        !fast || !slow
          ? ''
          : fast === slow
            ? fast
            : fast + '-' + slow.replace('f/', '');
      out.push({ label: 'Lens spec', value: zoom + (range ? ' ' + range : '') });
    }

    if (found[0x0002] && found[0x0004]) {
      var lat = degrees(found[0x0002], found[0x0001]);
      var lon = degrees(found[0x0004], found[0x0003]);
      out.push({
        label: 'Position',
        value:
          Math.abs(lat).toFixed(5) +
          '\u00b0 ' + (lat < 0 ? 'S' : 'N') +
          ', ' +
          Math.abs(lon).toFixed(5) +
          '\u00b0 ' + (lon < 0 ? 'W' : 'E'),
      });
      var altitude = found[0x0006];
      if (typeof altitude === 'number') {
        // A reference of 1 is below sea level.
        if (found[0x0005] === 1) altitude = -altitude;
        out.push({ label: 'Altitude', value: round(altitude, 0) + ' m' });
      }
    }

    text(0x0131, 'Software');
    text(0x013b, 'Artist');
    text(0x8298, 'Copyright');
    // The file's own description, in the one case the top of the plate did not
    // already speak for: the same photo described with different words in the
    // two places it can be described.
    if (caption && described && described !== caption) {
      text(0x010e, 'Description');
    }

    // Where the photo came from, and last, because a source path is the longest
    // thing that can land on a plate and the least likely to be wanted. Two
    // notes. photo-collect writes `src` only when `[output] identity` is
    // `plain`, so a library that was told not to carry paths shows nothing
    // here. And a path is deliberately not clipped: the plate scrolls, and a
    // truncated path is a name that leads nowhere.
    if (pc) {
      var source = pick(pc, 'fmt');
      var w = pick(pc, 'w');
      var h = pick(pc, 'h');
      // The source's own pixels, measured before any resize — which is why this
      // is not the same pair as the `Pixels` line above, and on a resized
      // keeper the two differ on purpose.
      if (w && h) source += (source ? ' ' : '') + w + ' \u00d7 ' + h;
      if (source) out.push({ label: 'Source', value: source });
      var src = pick(pc, 'src');
      if (src) out.push({ label: 'From', value: src });
    }

    return out;
  }

  // -------------------------------------------------------------
  // The one exported function
  // -------------------------------------------------------------

  // The wire copy has Orientation=1; the frame header carries the real value
  // so the info plate can still describe the keeper accurately.
  root.orientationName = function (value) {
    return ORIENTATION[value] || 'Unknown';
  };

  root.readExif = function (bytes) {
    try {
      var at = exifAt(bytes);
      if (at < 0) return [];
      var tiff = new Tiff(bytes, at);
      if (!tiff.ok) return [];
      tiff.walk(tiff.u32(tiff.at + 4), 0);
      // The two sub-IFDs are reached by pointer from IFD0: the camera's
      // own settings, and the GPS receiver's. Their tag numbers do not
      // overlap IFD0's, so one map holds all three.
      if (typeof tiff.found[0x8769] === 'number') {
        tiff.walk(tiff.found[0x8769], 1);
      }
      if (typeof tiff.found[0x8825] === 'number') {
        tiff.walk(tiff.found[0x8825], 1);
      }
      return lines(tiff.found);
    } catch (err) {
      // A photo with a broken EXIF block should cost the plate its extra
      // lines, not the photo on the glass.
      return [];
    }
  };
})(window);