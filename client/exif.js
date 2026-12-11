'use strict';

// ---------------------------------------------------------------
// EXIF, read off the bytes a photo arrived as.
//
// The server is a catalog: it sends a file's own bytes and looks at none
// of them. That leaves the only copy of a photo's EXIF block in the
// display's hands, so it is read here, out of the same bytes that are
// handed to the decoder — nothing is asked of the server twice and no
// pixel is touched.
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
    if (count < 1 || count > 4096) return null;
    if (at < 0 || at + size * count > this.n) return null;
    var i;
    if (type === 2) {
      // ASCII, NUL terminated, and the count includes the terminator.
      // Bytes above 127 are passed through as they are: a camera writing
      // Shift-JIS into a description is not something to guess at.
      var text = '';
      for (i = 0; i < count; i++) {
        var c = this.b[at + i];
        if (c === 0) break;
        text += c < 32 ? ' ' : String.fromCharCode(c);
      }
      return text;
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

  // The plate's lines, in the order they are worth reading: what took the
  // photo, when and where, then the exposure, then everything else. Only
  // tags the file actually carries are emitted, so a phone photo shows a
  // handful of lines and a DSLR original shows most of them.
  function lines(found) {
    var out = [];

    function text(id, label, format) {
      var value = found[id];
      if (typeof value !== 'string' || !value) return;
      if (format) value = format(value);
      if (!value) return;
      // A description can be a paragraph; the plate is not the place for
      // one.
      if (value.length > 200) value = value.slice(0, 199) + '\u2026';
      out.push({ label: label, value: value });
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
    text(0x010e, 'Description');

    return out;
  }

  // -------------------------------------------------------------
  // The one exported function
  // -------------------------------------------------------------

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