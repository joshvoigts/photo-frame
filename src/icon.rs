//! The home-screen icon, drawn by the server instead of shipped as a
//! file.
//!
//! A page that declares no icon of its own is given whatever iOS can
//! photograph off the screen: a landscape screenshot squeezed into a
//! square tile and letterboxed with white above and below it. That is
//! the white band under a small photo that makes the tile look broken.
//! So the server draws one — a framed print on a dark wall — and
//! encodes it as PNG here, in the same program that draws the photos,
//! rather than carrying a binary blob through the repository.
//!
//! The encoder is the standard library and nothing else. A PNG is a
//! handful of chunks around a zlib stream, and a zlib stream is allowed
//! to hold its data uncompressed, which is what this does: the icon is
//! a hundred kilobytes, and on a LAN that is not worth a dependency. The
//! one cost of the shortcut is paid once an hour rather than once a look,
//! which is what `ICON_CACHE` in `crate::ws` is for.

use std::sync::{LazyLock, OnceLock};

/// Edge length in pixels. iOS asks for 180 at 2x and 3x and scales
/// smaller tiles down from it, so one size covers every device.
const SIZE: u32 = 180;

/// Samples per axis when resolving a pixel. The edges here are
/// diagonals and circles, and without this they are staircases.
const SS: usize = 3;

// Colours, as a print would hang on a wall at dusk.
const WALL: [u8; 3] = [0x0c, 0x0e, 0x13];
const FRAME: [u8; 3] = [0xef, 0xe9, 0xdc];
const SKY_TOP: [u8; 3] = [0x16, 0x26, 0x3f];
const SKY_LOW: [u8; 3] = [0x4a, 0x73, 0x96];
const GROUND: [u8; 3] = [0x10, 0x1d, 0x2e];
const PEAK_FAR: [u8; 3] = [0x2f, 0x4d, 0x6b];
const PEAK_NEAR: [u8; 3] = [0x1b, 0x2f, 0x45];
const SUN: [u8; 3] = [0xf5, 0xb9, 0x5c];

// The print, in fractions of the tile. Everything else is derived from
// these, so moving the frame moves the picture inside it.
const FRAME_HW: f32 = 0.39;
const FRAME_HH: f32 = 0.37;
const FRAME_R: f32 = 0.07;
const STROKE: f32 = 0.09;
const PICTURE_HW: f32 = FRAME_HW - STROKE;
const PICTURE_HH: f32 = FRAME_HH - STROKE;
const PICTURE_R: f32 = 0.035;
const PICTURE_TOP: f32 = 0.5 - PICTURE_HH;

// The picture: a horizon, a sun above it, and two peaks standing on
// the line. The near peak runs off the right edge and is cropped by
// the frame, which is what makes it read as a photograph rather than
// a diagram.
const HORIZON: f32 = 0.70;
const SUN_X: f32 = 0.685;
const SUN_Y: f32 = 0.355;
const SUN_R: f32 = 0.075;
const GLOW_R: f32 = 0.22;
const FAR_APEX: (f32, f32) = (0.345, 0.335);
const FAR_HALF: f32 = 0.30;
const NEAR_APEX: (f32, f32) = (0.635, 0.455);
const NEAR_HALF: f32 = 0.32;

static ICON: OnceLock<Vec<u8>> = OnceLock::new();

/// The icon as PNG bytes, drawn once and served to every display.
pub fn png() -> &'static [u8] {
  ICON.get_or_init(|| {
    let raw = scanlines();
    let mut out = Vec::with_capacity(raw.len() + 64);
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&SIZE.to_be_bytes());
    ihdr.extend_from_slice(&SIZE.to_be_bytes());
    // 8-bit truecolour, no interlace: the only layout worth the bytes.
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
  })
}

/// The image as PNG wants it: a filter byte per row, then RGB.
fn scanlines() -> Vec<u8> {
  let n = SIZE as usize;
  let step = 1.0 / n as f32;
  let sub = SS as f32;
  let mut raw = Vec::with_capacity(n * (n * 3 + 1));
  for py in 0..n {
    raw.push(0);
    for px in 0..n {
      let mut sum = [0u32; 3];
      for sy in 0..SS {
        for sx in 0..SS {
          let u = (px as f32 + (sx as f32 + 0.5) / sub) * step;
          let v = (py as f32 + (sy as f32 + 0.5) / sub) * step;
          let c = shade(u, v);
          for (slot, channel) in sum.iter_mut().zip(c) {
            *slot += channel as u32;
          }
        }
      }
      let div = (SS * SS) as u32;
      raw.extend_from_slice(&[
        (sum[0] / div) as u8,
        (sum[1] / div) as u8,
        (sum[2] / div) as u8,
      ]);
    }
  }
  raw
}

/// The colour of one point of the tile, `u` across and `v` down, both
/// fractions of the edge.
fn shade(u: f32, v: f32) -> [u8; 3] {
  // The wall, then the frame's outline, then the picture it holds.
  if rounded(u, v, FRAME_HW, FRAME_HH, FRAME_R) > 0.0 {
    return WALL;
  }
  if rounded(u, v, PICTURE_HW, PICTURE_HH, PICTURE_R) > 0.0 {
    return FRAME;
  }
  let mut c = if v < HORIZON {
    let t = (v - PICTURE_TOP) / (HORIZON - PICTURE_TOP);
    mix(SKY_TOP, SKY_LOW, t)
  } else {
    GROUND
  };
  // A little dusk around the sun, so it reads as light and not as a
  // sticker. It falls over the ground too, which is the reflection.
  let d = (u - SUN_X).hypot(v - SUN_Y);
  if d < GLOW_R {
    let t = 1.0 - d / GLOW_R;
    c = mix(c, SUN, t * t * 0.4);
  }
  if d <= SUN_R {
    return SUN;
  }
  if v < HORIZON {
    if peak(u, v, FAR_APEX.0, FAR_APEX.1, FAR_HALF, HORIZON) {
      c = PEAK_FAR;
    }
    if peak(u, v, NEAR_APEX.0, NEAR_APEX.1, NEAR_HALF, HORIZON) {
      c = PEAK_NEAR;
    }
  }
  c
}

/// Signed distance from the edge of a rounded rectangle centred on the
/// tile, negative inside. `hw` and `hh` are half-widths.
fn rounded(u: f32, v: f32, hw: f32, hh: f32, r: f32) -> f32 {
  let qx = (u - 0.5).abs() - (hw - r);
  let qy = (v - 0.5).abs() - (hh - r);
  qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// True when the point is inside a peak: the triangle with its apex at
/// `(ax, ay)` and its base on `base`, `half` either side of the apex.
fn peak(
  u: f32,
  v: f32,
  ax: f32,
  ay: f32,
  half: f32,
  base: f32,
) -> bool {
  if v < ay || v > base {
    return false;
  }
  (u - ax).abs() <= half * ((v - ay) / (base - ay))
}

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
  let t = t.clamp(0.0, 1.0);
  let mut out = [0u8; 3];
  for (slot, (from, to)) in out.iter_mut().zip(a.iter().zip(b.iter()))
  {
    *slot = (*from as f32 + (*to as f32 - *from as f32) * t) as u8;
  }
  out
}

/// Appends one PNG chunk: length, type, body, then the checksum of the
/// type and body together.
fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
  out.extend_from_slice(&(body.len() as u32).to_be_bytes());
  let start = out.len();
  out.extend_from_slice(kind);
  out.extend_from_slice(body);
  let crc = crc32(&out[start..]);
  out.extend_from_slice(&crc.to_be_bytes());
}

/// Wraps raw bytes in a zlib stream. The deflate blocks are *stored*,
/// meaning the bytes are copied through with a five-byte header each:
/// no compression, but a decoder that is required to accept them, and
/// an encoder that fits in a few lines.
fn zlib(raw: &[u8]) -> Vec<u8> {
  const MAX_BLOCK: usize = u16::MAX as usize;
  let mut out =
    Vec::with_capacity(raw.len() + raw.len() / MAX_BLOCK * 5 + 16);
  out.extend_from_slice(&[0x78, 0x01]);
  let mut blocks = raw.chunks(MAX_BLOCK).peekable();
  if blocks.peek().is_none() {
    // Even an empty stream owes one final block.
    out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
  }
  while let Some(data) = blocks.next() {
    out.push(u8::from(blocks.peek().is_none()));
    let len = data.len() as u16;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&(!len).to_le_bytes());
    out.extend_from_slice(data);
  }
  out.extend_from_slice(&adler32(raw).to_be_bytes());
  out
}

fn crc32(buf: &[u8]) -> u32 {
  static TABLE: LazyLock<[u32; 256]> = LazyLock::new(|| {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
      let mut c = i as u32;
      for _ in 0..8 {
        c = if c & 1 != 0 {
          0xedb8_8320 ^ (c >> 1)
        } else {
          c >> 1
        };
      }
      *slot = c;
    }
    table
  });
  let mut crc = 0xffff_ffffu32;
  for &byte in buf {
    crc = TABLE[((crc ^ byte as u32) & 0xff) as usize] ^ (crc >> 8);
  }
  !crc
}

fn adler32(buf: &[u8]) -> u32 {
  let (mut a, mut b) = (1u32, 0u32);
  for &byte in buf {
    a = (a + byte as u32) % 65_521;
    b = (b + a) % 65_521;
  }
  (b << 16) | a
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_icon_is_a_png_square() {
    let png = png();
    assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    assert_eq!(&png[12..16], b"IHDR");
    assert_eq!(&png[16..20], &SIZE.to_be_bytes());
    assert_eq!(&png[20..24], &SIZE.to_be_bytes());
    assert_eq!(png[24], 8, "bit depth");
    assert_eq!(png[25], 2, "colour type");
    assert!(png.ends_with(b"IEND\xaeB`\x82"));
  }

  // Walking the chunks is what a decoder does first, and a wrong length
  // or checksum here is a tile that never appears.
  #[test]
  fn every_chunk_carries_its_own_checksum() {
    let png = png();
    let mut i = 8;
    let mut kinds = Vec::new();
    while i < png.len() {
      let len = u32::from_be_bytes(png[i..i + 4].try_into().unwrap())
        as usize;
      let kind = &png[i + 4..i + 8];
      let end = i + 12 + len;
      let crc =
        u32::from_be_bytes(png[i + 8 + len..end].try_into().unwrap());
      assert_eq!(crc, crc32(&png[i + 4..i + 8 + len]), "{kind:?}");
      kinds.push(String::from_utf8_lossy(kind).into_owned());
      i = end;
    }
    assert_eq!(kinds, ["IHDR", "IDAT", "IEND"]);
  }

  #[test]
  fn the_picture_is_drawn_and_not_a_flat_colour() {
    assert_eq!(shade(0.02, 0.02), WALL);
    assert_eq!(shade(0.5, 0.17), FRAME);
    assert_eq!(shade(SUN_X, SUN_Y), SUN);
    assert_eq!(shade(0.5, 0.76), GROUND);
    // Far peak on the left, sky on the right of it.
    assert_eq!(shade(0.30, 0.60), PEAK_FAR);
    assert_ne!(shade(0.30, 0.60), shade(0.50, 0.30));
  }

  #[test]
  fn the_zlib_stream_holds_the_rows_uncompressed() {
    let raw = vec![7u8; 70_000];
    let z = zlib(&raw);
    assert_eq!(&z[..2], &[0x78, 0x01]);
    // First block: not the last, 65535 bytes, then that length's
    // complement, then the bytes themselves.
    assert_eq!(z[2], 0);
    assert_eq!(
      u16::from_le_bytes(z[3..5].try_into().unwrap()),
      65_535
    );
    assert_eq!(u16::from_le_bytes(z[5..7].try_into().unwrap()), 0);
    assert_eq!(&z[7..7 + 65_535], &raw[..65_535]);
    // The second block starts where the first one's data ends.
    let second = 7 + 65_535;
    assert_eq!(z[second], 1, "the last block");
    assert_eq!(
      u16::from_le_bytes(
        z[second + 1..second + 3].try_into().unwrap()
      ) as u32,
      70_000 - 65_535
    );
    assert_eq!(&z[z.len() - 4..], &adler32(&raw).to_be_bytes());
  }

  #[test]
  fn an_empty_stream_still_gets_a_final_block() {
    assert_eq!(
      zlib(&[]),
      vec![0x78, 0x01, 0x01, 0x00, 0x00, 0xff, 0xff, 0, 0, 0, 1]
    );
  }
}
