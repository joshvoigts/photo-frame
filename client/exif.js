'use strict';

// Defensive EXIF metadata reader for the info plate. See docs/client.md.

(function (root) {
  var EXIF_SIZE = [0, 1, 1, 2, 4, 8, 1, 1, 2, 4, 8, 4, 8];
  var MAX_COUNT = 65536;

  function exifAt(bytes) {
    if (bytes.length < 4 || bytes[0] !== 0xff || bytes[1] !== 0xd8) {
      return -1;
    }
    var p = 2;
    while (p + 3 < bytes.length) {
      if (bytes[p] !== 0xff) return -1; // the marker chain is lost
      var marker = bytes[p + 1];
      if (marker === 0xff) {
        p += 1;
        continue;
      }
      if (marker === 0x01 || (marker >= 0xd0 && marker <= 0xd9)) {
        p += 2;
        continue;
      }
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

  function Tiff(bytes, at) {
    this.b = bytes;
    this.at = at; // where the TIFF header starts
    this.n = bytes.length;
    this.seen = {}; // IFD offsets already walked, against loops
    this.found = {}; // tag id -> value
    var a = bytes[at];
    var b = bytes[at + 1];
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

  Tiff.prototype.s32 = function (o) {
    return this.u32(o) | 0;
  };

  Tiff.prototype.value = function (type, count, at) {
    var size = EXIF_SIZE[type];
    if (!size || type === 11 || type === 12) return null;
    if (count < 1 || count > MAX_COUNT) return null;
    if (at < 0 || at + size * count > this.n) return null;
    var i;
    if (type === 2) {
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
      var at = size <= 4 ? e + 8 : this.at + this.u32(e + 8);
      var value = this.value(type, num, at);
      if (value !== null) this.found[tag] = value;
    }
    this.walk(this.u32(start + 2 + count * 12), depth + 1);
  };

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

  function utf16le(b) {
    var out = '';
    for (var i = 0; i + 1 < b.length; i += 2) {
      out += String.fromCharCode(b[i] | (b[i + 1] << 8));
    }
    return out;
  }

  function decodeText(bytes) {
    var text = utf8(bytes);
    return text === null ? latin1(bytes) : text;
  }

  // photo-collect's versioned UserComment packet.
  var PC_VERSION = 1;

  // The charset prefixes Exif puts in front of a `UserComment`, as bytes.
  var PC_ASCII = [
    0x41, 0x53, 0x43, 0x49, 0x49, 0x00, 0x00, 0x00, // "ASCII\0\0\0"
  ];
  var PC_UNICODE = [
    0x55, 0x4e, 0x49, 0x43, 0x4f, 0x44, 0x45, 0x00, // "UNICODE\0"
  ];

  var NOT_A_CATEGORY = { blur: true, sensitive: true };
  var CATEGORY_MIN = 0.5;

  function bytesOf(value) {
    if (typeof value === 'number') return [value];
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

  function pick(pairs, key) {
    for (var i = 0; i < pairs.length; i++) {
      if (pairs[i][0] === key) return pairs[i][1];
    }
    return '';
  }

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

  var EXPOSURE = ['Auto', 'Manual', 'Auto bracket'];
  var WHITE = ['Auto', 'Manual'];

  function round(value, places) {
    var p = Math.pow(10, places);
    return String(Math.round(value * p) / p);
  }

  function clip(value) {
    return value.length > 200 ? value.slice(0, 199) + '\u2026' : value;
  }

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

  function degrees(dms, ref) {
    if (!dms || dms.length < 3) return 0;
    var value = dms[0] + dms[1] / 60 + dms[2] / 3600;
    return ref === 'S' || ref === 'W' ? -value : value;
  }

  function lines(found) {
    var out = [];
    var pc = packet(found);
    var described = typeof found[0x010e] === 'string' ? found[0x010e] : '';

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
        if (found[0x0005] === 1) altitude = -altitude;
        out.push({ label: 'Altitude', value: round(altitude, 0) + ' m' });
      }
    }

    text(0x0131, 'Software');
    text(0x013b, 'Artist');
    text(0x8298, 'Copyright');
    if (caption && described && described !== caption) {
      text(0x010e, 'Description');
    }

    if (pc) {
      var source = pick(pc, 'fmt');
      var w = pick(pc, 'w');
      var h = pick(pc, 'h');
      if (w && h) source += (source ? ' ' : '') + w + ' \u00d7 ' + h;
      if (source) out.push({ label: 'Source', value: source });
      var src = pick(pc, 'src');
      if (src) out.push({ label: 'From', value: src });
    }

    return out;
  }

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
      if (typeof tiff.found[0x8769] === 'number') {
        tiff.walk(tiff.found[0x8769], 1);
      }
      if (typeof tiff.found[0x8825] === 'number') {
        tiff.walk(tiff.found[0x8825], 1);
      }
      return lines(tiff.found);
    } catch (err) {
      return [];
    }
  };
})(window);