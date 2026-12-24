//! Lossless EXIF orientation edits for the persistent rotate command.
//!
//! The pixel payload is never decoded or re-encoded here. Existing EXIF
//! orientation entries are normalized without moving their values. If an
//! existing block has no
//! orientation entry, a new IFD0 is appended with the tag while all existing
//! TIFF-relative offsets stay put. A minimal EXIF block is added only when
//! the file has no EXIF block at all.

use crate::exif;
use std::{
  fs::{self, File},
  io::Write,
  path::{Path, PathBuf},
};

const ORIENTATION: u16 = 0x0112;
const EXIF_HEADER: &[u8] = b"Exif\0\0";
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Compose a counterclockwise quarter-turn with the orientation already in a file.
///
/// EXIF orientations are transforms, not angles. Composing the transforms gives
/// this permutation; applying it four times is the identity.
pub fn rotate_counterclockwise(orientation: u16) -> u16 {
  match orientation {
    1 => 8,
    2 => 5,
    3 => 6,
    4 => 7,
    5 => 4,
    6 => 1,
    7 => 2,
    8 => 3,
    // The reader has already mapped an absent or invalid value to 1.
    _ => 8,
  }
}

/// Return updated bytes and the orientation they now carry.
pub fn rotate_bytes(bytes: &[u8]) -> Result<(Vec<u8>, u16), String> {
  let old = exif::orientation(bytes);
  let new = rotate_counterclockwise(old);
  let updated = write_orientation(bytes, new)?;
  Ok((updated, new))
}

/// Rotate a keeper without decoding its pixels, replacing it atomically.
pub fn rotate_file(path: &Path) -> Result<u16, String> {
  let bytes = fs::read(path).map_err(|err| err.to_string())?;
  let (updated, new) = rotate_bytes(&bytes)?;
  let mut temporary = path.as_os_str().to_os_string();
  temporary.push(".rotate.tmp");
  let temporary = PathBuf::from(temporary);
  let result = (|| -> Result<u16, String> {
    let mut file =
      File::create(&temporary).map_err(|err| err.to_string())?;
    file.write_all(&updated).map_err(|err| err.to_string())?;
    file.sync_all().map_err(|err| err.to_string())?;
    let permissions = fs::metadata(path)
      .map_err(|err| err.to_string())?
      .permissions();
    fs::set_permissions(&temporary, permissions)
      .map_err(|err| err.to_string())?;
    fs::rename(&temporary, path).map_err(|err| err.to_string())?;
    Ok(new)
  })();
  if result.is_err() {
    let _ = fs::remove_file(&temporary);
  }
  result
}

fn write_orientation(
  bytes: &[u8],
  value: u16,
) -> Result<Vec<u8>, String> {
  if bytes.starts_with(&[0xff, 0xd8]) {
    write_jpeg(bytes, value)
  } else if bytes.starts_with(PNG_SIGNATURE) {
    write_png(bytes, value)
  } else {
    Err("rotation needs a JPEG or PNG with EXIF support".into())
  }
}

/// Make a wire copy orientation-neutral without changing its pixels.
///
/// The server keeps the real orientation in the frame header. Setting the
/// in-band tag to 1 prevents a modern browser from applying it before the
/// client's manual renderer does. Existing entries are updated in place, so
/// this does not allocate a second full-size photograph.
pub fn neutralize(bytes: &mut [u8]) -> Result<(), String> {
  if bytes.starts_with(&[0xff, 0xd8]) {
    let span = jpeg_span(bytes)?
      .ok_or_else(|| "oriented JPEG has no EXIF block".to_string())?;
    if !update_tiff(&mut bytes[span.tiff..span.end], 1)? {
      return Err("oriented JPEG has no Orientation entry".into());
    }
    return Ok(());
  }
  if bytes.starts_with(PNG_SIGNATURE) {
    let span = png_span(bytes)?
      .ok_or_else(|| "oriented PNG has no EXIF chunk".to_string())?;
    if !update_tiff(&mut bytes[span.data..span.end], 1)? {
      return Err("oriented PNG has no Orientation entry".into());
    }
    let crc = crc32(&bytes[span.data - 4..span.end]);
    bytes[span.end..span.chunk_end]
      .copy_from_slice(&crc.to_be_bytes());
    return Ok(());
  }
  Err("orientation neutralization needs JPEG or PNG".into())
}

#[derive(Clone, Copy)]
struct JpegSpan {
  start: usize,
  tiff: usize,
  end: usize,
}

/// Locate the first EXIF APP1 segment without accepting a truncated segment.
fn jpeg_span(bytes: &[u8]) -> Result<Option<JpegSpan>, String> {
  let mut at = 2;
  while at + 4 <= bytes.len() {
    if bytes[at] != 0xff {
      return Err("invalid JPEG marker chain".into());
    }
    let marker = bytes[at + 1];
    if marker == 0xff {
      at += 1;
      continue;
    }
    if marker == 0x01 || (0xd0..=0xd9).contains(&marker) {
      at += 2;
      continue;
    }
    if marker == 0xda {
      return Ok(None);
    }
    let length =
      u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]) as usize;
    if length < 2 {
      return Err("invalid JPEG segment length".into());
    }
    let end = at + 2 + length;
    if end > bytes.len() {
      return Err("truncated JPEG segment".into());
    }
    let payload = at + 4;
    if marker == 0xe1
      && end - payload >= EXIF_HEADER.len()
      && &bytes[payload..payload + EXIF_HEADER.len()] == EXIF_HEADER
    {
      return Ok(Some(JpegSpan {
        start: at,
        tiff: payload + EXIF_HEADER.len(),
        end,
      }));
    }
    at = end;
  }
  Ok(None)
}

fn jpeg_insert_at(bytes: &[u8]) -> Result<usize, String> {
  // JFIF keeps APP0 immediately after SOI. EXIF conventionally follows it.
  let mut at = 2;
  while at + 4 <= bytes.len()
    && bytes[at] == 0xff
    && bytes[at + 1] == 0xe0
  {
    let length =
      u16::from_be_bytes([bytes[at + 2], bytes[at + 3]]) as usize;
    if length < 2 || at + 2 + length > bytes.len() {
      return Err("invalid JFIF segment".into());
    }
    at += 2 + length;
  }
  Ok(at)
}

fn jpeg_exif_segment(tiff: &[u8]) -> Result<Vec<u8>, String> {
  let payload = EXIF_HEADER
    .len()
    .checked_add(tiff.len())
    .ok_or_else(|| "EXIF block is too large".to_string())?;
  let length = payload
    .checked_add(2)
    .ok_or_else(|| "EXIF block is too large".to_string())?;
  if length > u16::MAX as usize {
    return Err("EXIF block is too large".into());
  }
  let mut segment = Vec::with_capacity(length + 2);
  segment.extend_from_slice(&[0xff, 0xe1]);
  segment.extend_from_slice(&(length as u16).to_be_bytes());
  segment.extend_from_slice(EXIF_HEADER);
  segment.extend_from_slice(tiff);
  Ok(segment)
}

fn write_jpeg(bytes: &[u8], value: u16) -> Result<Vec<u8>, String> {
  if let Some(span) = jpeg_span(bytes)? {
    let tiff = tiff_for_write(&bytes[span.tiff..span.end], value)?;
    let segment = jpeg_exif_segment(&tiff)?;
    let mut out = Vec::with_capacity(bytes.len() + segment.len());
    out.extend_from_slice(&bytes[..span.start]);
    out.extend_from_slice(&segment);
    out.extend_from_slice(&bytes[span.end..]);
    return Ok(out);
  }

  let segment = jpeg_exif_segment(&minimal_tiff(value))?;
  let at = jpeg_insert_at(bytes)?;
  let mut out = Vec::with_capacity(bytes.len() + segment.len());
  out.extend_from_slice(&bytes[..at]);
  out.extend_from_slice(&segment);
  out.extend_from_slice(&bytes[at..]);
  Ok(out)
}

#[derive(Clone, Copy)]
struct PngSpan {
  data: usize,
  end: usize,
  chunk_end: usize,
}

fn png_span(bytes: &[u8]) -> Result<Option<PngSpan>, String> {
  let mut at = 8;
  while at + 12 <= bytes.len() {
    let length = u32::from_be_bytes([
      bytes[at],
      bytes[at + 1],
      bytes[at + 2],
      bytes[at + 3],
    ]) as usize;
    let data = at + 8;
    let end = data
      .checked_add(length)
      .ok_or_else(|| "PNG chunk is too large".to_string())?;
    let chunk_end = end
      .checked_add(4)
      .ok_or_else(|| "PNG chunk is too large".to_string())?;
    if chunk_end > bytes.len() {
      return Err("truncated PNG chunk".into());
    }
    if &bytes[at + 4..at + 8] == b"eXIf" {
      return Ok(Some(PngSpan {
        data,
        end,
        chunk_end,
      }));
    }
    at = chunk_end;
  }
  Ok(None)
}

fn png_insert_at(bytes: &[u8]) -> Result<usize, String> {
  // eXIf belongs after IHDR and before IDAT. Inserting directly after IHDR
  // avoids disturbing any other chunk or its CRC.
  if bytes.len() < 33 || &bytes[12..16] != b"IHDR" {
    return Err("PNG has no valid IHDR".into());
  }
  let length =
    u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]])
      as usize;
  let end = 8 + 12 + length;
  if length != 13 || end > bytes.len() {
    return Err("invalid PNG IHDR".into());
  }
  Ok(end)
}

fn png_exif_chunk(tiff: &[u8]) -> Result<Vec<u8>, String> {
  if tiff.len() > u32::MAX as usize {
    return Err("EXIF block is too large".into());
  }
  let capacity = tiff
    .len()
    .checked_add(12)
    .ok_or_else(|| "EXIF block is too large".to_string())?;
  let mut chunk = Vec::with_capacity(capacity);
  chunk.extend_from_slice(&(tiff.len() as u32).to_be_bytes());
  chunk.extend_from_slice(b"eXIf");
  chunk.extend_from_slice(tiff);
  let crc = crc32(&chunk[4..]);
  chunk.extend_from_slice(&crc.to_be_bytes());
  Ok(chunk)
}

fn write_png(bytes: &[u8], value: u16) -> Result<Vec<u8>, String> {
  if let Some(span) = png_span(bytes)? {
    let tiff = tiff_for_write(&bytes[span.data..span.end], value)?;
    let chunk = png_exif_chunk(&tiff)?;
    let mut out = Vec::with_capacity(bytes.len() + chunk.len());
    out.extend_from_slice(&bytes[..span.data - 8]);
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&bytes[span.chunk_end..]);
    return Ok(out);
  }

  let chunk = png_exif_chunk(&minimal_tiff(value))?;
  let at = png_insert_at(bytes)?;
  let mut out = Vec::with_capacity(bytes.len() + chunk.len());
  out.extend_from_slice(&bytes[..at]);
  out.extend_from_slice(&chunk);
  out.extend_from_slice(&bytes[at..]);
  Ok(out)
}

/// A minimal little-endian TIFF block with one IFD0 Orientation entry.
fn minimal_tiff(value: u16) -> Vec<u8> {
  let mut out = Vec::with_capacity(26);
  out.extend_from_slice(b"II");
  out.extend_from_slice(&42u16.to_le_bytes());
  out.extend_from_slice(&8u32.to_le_bytes());
  out.extend_from_slice(&1u16.to_le_bytes());
  out.extend_from_slice(&ORIENTATION.to_le_bytes());
  out.extend_from_slice(&3u16.to_le_bytes());
  out.extend_from_slice(&1u32.to_le_bytes());
  out.extend_from_slice(&value.to_le_bytes());
  out.extend_from_slice(&[0, 0]);
  out.extend_from_slice(&0u32.to_le_bytes());
  out
}

/// Find an Orientation entry and normalize it to one inline SHORT value.
/// Normalizing the entry avoids moving any other TIFF value or offset.
fn update_tiff(block: &mut [u8], value: u16) -> Result<bool, String> {
  let Some(at) = orientation_entry(block)? else {
    return Ok(false);
  };
  let little = &block[..2] == b"II";
  write16(block, at + 2, 3, little);
  write32(block, at + 4, 1, little);
  write16(block, at + 8, value, little);
  write16(block, at + 10, 0, little);
  Ok(true)
}

struct Ifd0 {
  little: bool,
  at: usize,
  count: usize,
  next_at: usize,
}

fn ifd0(block: &[u8]) -> Result<Ifd0, String> {
  if block.len() < 8 {
    return Err("truncated TIFF header".into());
  }
  let little = match &block[..2] {
    b"II" => true,
    b"MM" => false,
    _ => return Err("unknown TIFF byte order".into()),
  };
  if read16(block, 2, little) != 42 {
    return Err("invalid TIFF magic".into());
  }
  let at = read32(block, 4, little) as usize;
  if at < 8 || at > block.len() || block.len() - at < 2 {
    return Err("TIFF IFD0 is outside the EXIF block".into());
  }
  let count = read16(block, at, little) as usize;
  let next_at = at
    .checked_add(2)
    .and_then(|at| at.checked_add(count.checked_mul(12)?))
    .ok_or_else(|| "TIFF IFD0 is too large".to_string())?;
  if next_at > block.len() || block.len() - next_at < 4 {
    return Err("truncated TIFF IFD0".into());
  }
  Ok(Ifd0 {
    little,
    at,
    count,
    next_at,
  })
}

fn orientation_entry(block: &[u8]) -> Result<Option<usize>, String> {
  let ifd = ifd0(block)?;
  for index in 0..ifd.count {
    let at = ifd.at + 2 + index * 12;
    if read16(block, at, ifd.little) == ORIENTATION {
      return Ok(Some(at));
    }
  }
  Ok(None)
}

/// Add an inline Orientation entry without invalidating TIFF offsets.
///
/// The TIFF header and every existing value stay at the same offset. Copy
/// the old IFD0 entries into a new word-aligned IFD0 at the end of the block,
/// insert the new SHORT in tag order, and point the header at that copy. The
/// copied entries still name the original out-of-line values, and the old
/// next-IFD pointer is copied unchanged. The old IFD is simply left behind.
fn insert_orientation(
  block: &[u8],
  value: u16,
) -> Result<Vec<u8>, String> {
  let ifd = ifd0(block)?;
  if ifd.count == u16::MAX as usize {
    return Err("TIFF IFD0 has too many entries".into());
  }
  let new_at = block
    .len()
    .checked_add(block.len() % 2)
    .ok_or_else(|| "EXIF block is too large".to_string())?;
  if new_at > u32::MAX as usize {
    return Err("EXIF block is too large".into());
  }
  let new_count = ifd.count + 1;
  let new_len = new_at
    .checked_add(2)
    .and_then(|at| at.checked_add(new_count.checked_mul(12)?))
    .and_then(|at| at.checked_add(4))
    .ok_or_else(|| "EXIF block is too large".to_string())?;

  // IFD entries are kept in tag order where the existing block has that
  // order. Copying the entries verbatim is what preserves their value offsets.
  let mut insert_at = ifd.count;
  for index in 0..ifd.count {
    let at = ifd.at + 2 + index * 12;
    if read16(block, at, ifd.little) > ORIENTATION {
      insert_at = index;
      break;
    }
  }

  let mut out = Vec::with_capacity(new_len);
  out.extend_from_slice(block);
  // resize also supplies the alignment byte when the old block is odd-sized.
  out.resize(new_at + 2, 0);
  write32(&mut out, 4, new_at as u32, ifd.little);
  write16(&mut out, new_at, new_count as u16, ifd.little);
  for index in 0..=ifd.count {
    if index == insert_at {
      let at = out.len();
      out.resize(at + 12, 0);
      write16(&mut out, at, ORIENTATION, ifd.little);
      write16(&mut out, at + 2, 3, ifd.little);
      write32(&mut out, at + 4, 1, ifd.little);
      write16(&mut out, at + 8, value, ifd.little);
    }
    if index < ifd.count {
      let old = ifd.at + 2 + index * 12;
      out.extend_from_slice(&block[old..old + 12]);
    }
  }
  out.extend_from_slice(&block[ifd.next_at..ifd.next_at + 4]);
  Ok(out)
}

fn tiff_for_write(
  block: &[u8],
  value: u16,
) -> Result<Vec<u8>, String> {
  let mut out = block.to_vec();
  if update_tiff(&mut out, value)? {
    return Ok(out);
  }
  insert_orientation(block, value)
}

fn read16(bytes: &[u8], at: usize, little: bool) -> u16 {
  let pair = [bytes[at], bytes[at + 1]];
  if little {
    u16::from_le_bytes(pair)
  } else {
    u16::from_be_bytes(pair)
  }
}

fn read32(bytes: &[u8], at: usize, little: bool) -> u32 {
  let quad = [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]];
  if little {
    u32::from_le_bytes(quad)
  } else {
    u32::from_be_bytes(quad)
  }
}

fn write16(bytes: &mut [u8], at: usize, value: u16, little: bool) {
  let pair = if little {
    value.to_le_bytes()
  } else {
    value.to_be_bytes()
  };
  bytes[at..at + 2].copy_from_slice(&pair);
}

fn write32(bytes: &mut [u8], at: usize, value: u32, little: bool) {
  let quad = if little {
    value.to_le_bytes()
  } else {
    value.to_be_bytes()
  };
  bytes[at..at + 4].copy_from_slice(&quad);
}

/// PNG's CRC32 (the same polynomial as zip and PNG).
fn crc32(bytes: &[u8]) -> u32 {
  let mut crc = 0xffff_ffffu32;
  for &byte in bytes {
    crc ^= u32::from(byte);
    for _ in 0..8 {
      let mask = 0u32.wrapping_sub(crc & 1);
      crc = (crc >> 1) ^ (0xedb8_8320 & mask);
    }
  }
  !crc
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::thumb;
  use image::{Rgba, RgbaImage};

  fn big_tiff(value: u16) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"MM");
    out.extend_from_slice(&42u16.to_be_bytes());
    out.extend_from_slice(&8u32.to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&ORIENTATION.to_be_bytes());
    out.extend_from_slice(&3u16.to_be_bytes());
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(&value.to_be_bytes());
    out.extend_from_slice(&[0, 0]);
    out.extend_from_slice(&0u32.to_be_bytes());
    out
  }

  fn empty_tiff(big: bool) -> Vec<u8> {
    let little = !big;
    let mut out = vec![0; 14];
    out[..2].copy_from_slice(if big { b"MM" } else { b"II" });
    write16(&mut out, 2, 42, little);
    write32(&mut out, 4, 8, little);
    write16(&mut out, 8, 0, little);
    write32(&mut out, 10, 0, little);
    out
  }

  fn metadata_tiff(big: bool) -> Vec<u8> {
    let little = !big;
    let mut out = vec![0; 60];
    out[..2].copy_from_slice(if big { b"MM" } else { b"II" });
    write16(&mut out, 2, 42, little);
    write32(&mut out, 4, 8, little);
    write16(&mut out, 8, 2, little);

    // ImageDescription: six ASCII bytes stored out of line at offset 40.
    write16(&mut out, 10, 0x010e, little);
    write16(&mut out, 12, 2, little);
    write32(&mut out, 14, 6, little);
    write32(&mut out, 18, 40, little);
    // ExifIFD: a pointer to an empty sub-IFD at offset 54. Its tag is above
    // Orientation, so insertion has to happen between the two old entries.
    write16(&mut out, 22, 0x8769, little);
    write16(&mut out, 24, 4, little);
    write32(&mut out, 26, 1, little);
    write32(&mut out, 30, 54, little);
    // IFD0 is followed by another IFD at offset 48.
    write32(&mut out, 34, 48, little);
    out[40..46].copy_from_slice(b"hello\0");
    out
  }

  fn jpeg(exif: Option<&[u8]>) -> Vec<u8> {
    let mut out = vec![0xff, 0xd8];
    if let Some(block) = exif {
      let mut payload = EXIF_HEADER.to_vec();
      payload.extend_from_slice(block);
      out.extend_from_slice(&[0xff, 0xe1]);
      out.extend_from_slice(
        &((payload.len() + 2) as u16).to_be_bytes(),
      );
      out.extend_from_slice(&payload);
    }
    out.extend_from_slice(&[0xff, 0xda, 0, 2, 1, 2, 3, 4]);
    out
  }

  fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[4..]);
    out.extend_from_slice(&crc.to_be_bytes());
    out
  }

  fn png(exif: Option<&[u8]>) -> Vec<u8> {
    let mut out = PNG_SIGNATURE.to_vec();
    out.extend_from_slice(&chunk(b"IHDR", &[0; 13]));
    if let Some(block) = exif {
      out.extend_from_slice(&chunk(b"eXIf", block));
    }
    out.extend_from_slice(&chunk(b"IDAT", &[1, 2, 3, 4]));
    out
  }

  #[test]
  fn counterclockwise_composition_is_a_four_step_cycle() {
    let expected = [8, 5, 6, 7, 4, 1, 2, 3];
    for orientation in 1..=8u16 {
      assert_eq!(
        rotate_counterclockwise(orientation),
        expected[orientation as usize - 1]
      );
      let mut value = orientation;
      for _ in 0..4 {
        value = rotate_counterclockwise(value);
      }
      assert_eq!(value, orientation);
    }
  }

  #[test]
  fn composition_matches_the_pixel_transform_table() {
    let mut raw = RgbaImage::new(2, 3);
    for (x, y, pixel) in raw.enumerate_pixels_mut() {
      let value = (x + y * 2) as u8 * 35;
      *pixel = Rgba([value, 255 - value, value / 2, 255]);
    }
    for old in 1..=8u16 {
      let expected = thumb::turn(thumb::turn(raw.clone(), old), 8);
      let actual =
        thumb::turn(raw.clone(), rotate_counterclockwise(old));
      assert_eq!(
        actual.dimensions(),
        expected.dimensions(),
        "orientation {old}"
      );
      assert_eq!(
        actual.as_raw(),
        expected.as_raw(),
        "orientation {old}"
      );
    }
  }

  #[test]
  fn jpeg_tag_is_changed_in_place() {
    let original = jpeg(Some(&minimal_tiff(1)));
    let pixel_tail = &original[original.len() - 6..];
    let (updated, orientation) = rotate_bytes(&original).unwrap();
    assert_eq!(orientation, 8);
    assert_eq!(exif::orientation(&updated), 8);
    assert_eq!(&updated[updated.len() - 6..], pixel_tail);
    assert_eq!(updated.len(), original.len());
  }

  #[test]
  fn big_endian_tags_are_updated_and_neutralized() {
    let original = jpeg(Some(&big_tiff(6)));
    let (updated, orientation) = rotate_bytes(&original).unwrap();
    assert_eq!(orientation, 1);
    assert_eq!(exif::orientation(&updated), 1);
    let mut wire = updated;
    neutralize(&mut wire).unwrap();
    assert_eq!(exif::orientation(&wire), 1);
  }

  #[test]
  fn jpeg_without_exif_gets_a_minimal_block() {
    let original = jpeg(None);
    let (updated, orientation) = rotate_bytes(&original).unwrap();
    assert_eq!(orientation, 8);
    assert_eq!(exif::orientation(&updated), 8);
    assert!(updated.ends_with(&original[original.len() - 6..]));
  }

  #[test]
  fn png_tag_and_crc_are_updated() {
    let original = png(Some(&minimal_tiff(8)));
    let (updated, orientation) = rotate_bytes(&original).unwrap();
    assert_eq!(orientation, 3);
    assert_eq!(exif::orientation(&updated), 3);
    assert!(updated.ends_with(&original[original.len() - 16..]));
  }

  #[test]
  fn png_without_exif_gets_a_chunk() {
    let original = png(None);
    let (updated, orientation) = rotate_bytes(&original).unwrap();
    assert_eq!(orientation, 8);
    assert_eq!(exif::orientation(&updated), 8);
    assert!(updated.ends_with(&original[original.len() - 16..]));
  }

  #[test]
  fn an_existing_block_without_the_tag_gets_one() {
    for big in [false, true] {
      let empty = empty_tiff(big);
      let original = jpeg(Some(&empty));
      let (updated, orientation) = rotate_bytes(&original).unwrap();
      assert_eq!(orientation, 8);
      assert_eq!(exif::orientation(&updated), 8);
      assert!(updated.ends_with(&original[original.len() - 6..]));
      // Once inserted, later turns update that entry instead of adding IFDs.
      let (again, orientation) = rotate_bytes(&updated).unwrap();
      assert_eq!(orientation, 3);
      assert_eq!(again.len(), updated.len());
      let mut wire = updated.clone();
      neutralize(&mut wire).unwrap();
      assert_eq!(exif::orientation(&wire), 1);

      let original = png(Some(&empty));
      let (updated, orientation) = rotate_bytes(&original).unwrap();
      assert_eq!(orientation, 8);
      assert_eq!(exif::orientation(&updated), 8);
      assert!(updated.ends_with(&original[original.len() - 6..]));
      let mut wire = updated;
      neutralize(&mut wire).unwrap();
      assert_eq!(exif::orientation(&wire), 1);
    }
  }

  #[test]
  fn an_ifd0_overlapping_the_header_is_refused() {
    let mut block = vec![0; 58];
    block[..2].copy_from_slice(b"II");
    write16(&mut block, 2, 42, true);
    // The offset itself is also the IFD count at offset 4: four entries.
    // Four zero entries and a next pointer make the old structural walk accept
    // this malformed block, so the header-overlap check has to reject it.
    write32(&mut block, 4, 4, true);
    assert!(rotate_bytes(&jpeg(Some(&block))).is_err());
  }

  #[test]
  fn adding_orientation_preserves_existing_tiff_offsets() {
    for big in [false, true] {
      let original = metadata_tiff(big);
      let little = !big;
      let updated = insert_orientation(&original, 6).unwrap();
      let ifd = ifd0(&updated).unwrap();
      assert!(ifd.at >= original.len());
      assert_eq!(ifd.count, 3);
      assert_eq!(&updated[40..46], b"hello\0");
      assert_eq!(read32(&updated, ifd.next_at, little), 48);

      // Both old entries are copied byte-for-byte, including their offsets.
      for old_at in [10, 22] {
        let tag = read16(&original, old_at, little);
        let mut found = false;
        for index in 0..ifd.count {
          let at = ifd.at + 2 + index * 12;
          if read16(&updated, at, little) == tag {
            assert_eq!(
              &updated[at..at + 12],
              &original[old_at..old_at + 12]
            );
            found = true;
          }
        }
        assert!(found);
      }
      let at = orientation_entry(&updated).unwrap().unwrap();
      assert_eq!(read16(&updated, at + 2, little), 3);
      assert_eq!(read16(&updated, at + 8, little), 6);
    }
  }

  #[test]
  fn file_rotation_composes_without_changing_pixel_payload() {
    let dir = std::env::temp_dir()
      .join(format!("photo-frame-exif-write-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("keeper.jpg");
    let original = jpeg(Some(&minimal_tiff(1)));
    let pixel_tail = original[original.len() - 6..].to_vec();
    fs::write(&path, &original).unwrap();
    for expected in [8, 3, 6, 1] {
      assert_eq!(rotate_file(&path).unwrap(), expected);
      let bytes = fs::read(&path).unwrap();
      assert_eq!(exif::orientation(&bytes), expected);
      assert!(bytes.ends_with(&pixel_tail));
    }
    let mut temporary = path.as_os_str().to_os_string();
    temporary.push(".rotate.tmp");
    assert!(!PathBuf::from(temporary).exists());
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn wire_neutralization_preserves_pixels_and_clears_the_tag() {
    let original = jpeg(Some(&minimal_tiff(6)));
    let pixel_tail = original[original.len() - 6..].to_vec();
    let mut wire = original;
    neutralize(&mut wire).unwrap();
    assert_eq!(exif::orientation(&wire), 1);
    assert_eq!(&wire[wire.len() - 6..], &pixel_tail[..]);

    let original = png(Some(&minimal_tiff(8)));
    let mut wire = original;
    neutralize(&mut wire).unwrap();
    assert_eq!(exif::orientation(&wire), 1);
  }

  #[test]
  fn crc_matches_the_standard_check_value() {
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
  }
}
