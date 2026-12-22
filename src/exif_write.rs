//! Lossless EXIF orientation edits for the persistent rotate command.
//!
//! The pixel payload is never decoded or re-encoded here. Existing EXIF
//! orientation entries are changed in place. A minimal EXIF block is added
//! only when the file has no EXIF block at all; an existing block without an
//! orientation entry is refused rather than risking TIFF offset repair.

use crate::exif;
use std::{
  fs::{self, File},
  io::Write,
  path::{Path, PathBuf},
};

const ORIENTATION: u16 = 0x0112;
const EXIF_HEADER: &[u8] = b"Exif\0\0";
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Compose a clockwise quarter-turn with the orientation already in a file.
///
/// EXIF orientations are transforms, not a clockwise angle. Composing the
/// transforms gives this permutation; applying it four times is the identity.
pub fn rotate_clockwise(orientation: u16) -> u16 {
  match orientation {
    1 => 6,
    2 => 7,
    3 => 8,
    4 => 5,
    5 => 2,
    6 => 3,
    7 => 4,
    8 => 1,
    // The reader has already mapped an absent or invalid value to 1.
    _ => 6,
  }
}

/// Return updated bytes and the orientation they now carry.
pub fn rotate_bytes(bytes: &[u8]) -> Result<(Vec<u8>, u16), String> {
  let old = exif::orientation(bytes);
  let new = rotate_clockwise(old);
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

fn write_jpeg(bytes: &[u8], value: u16) -> Result<Vec<u8>, String> {
  if let Some(span) = jpeg_span(bytes)? {
    let mut out = bytes.to_vec();
    let changed = update_tiff(&mut out[span.tiff..span.end], value)?;
    if !changed {
      return Err(
        "EXIF block has no Orientation entry; refusing to rewrite it"
          .into(),
      );
    }
    return Ok(out);
  }

  let tiff = minimal_tiff(value);
  let mut payload =
    Vec::with_capacity(EXIF_HEADER.len() + tiff.len());
  payload.extend_from_slice(EXIF_HEADER);
  payload.extend_from_slice(&tiff);
  let length = payload.len() + 2;
  if length > u16::MAX as usize {
    return Err("EXIF block is too large".into());
  }
  let mut segment = Vec::with_capacity(length + 2);
  segment.extend_from_slice(&[0xff, 0xe1]);
  segment.extend_from_slice(&(length as u16).to_be_bytes());
  segment.extend_from_slice(&payload);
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

fn write_png(bytes: &[u8], value: u16) -> Result<Vec<u8>, String> {
  if let Some(span) = png_span(bytes)? {
    let mut out = bytes.to_vec();
    let changed = update_tiff(&mut out[span.data..span.end], value)?;
    if !changed {
      return Err(
        "EXIF block has no Orientation entry; refusing to rewrite it"
          .into(),
      );
    }
    let crc = crc32(&out[span.data - 4..span.end]);
    out[span.end..span.chunk_end].copy_from_slice(&crc.to_be_bytes());
    return Ok(out);
  }

  let tiff = minimal_tiff(value);
  let mut chunk = Vec::with_capacity(tiff.len() + 12);
  chunk.extend_from_slice(&(tiff.len() as u32).to_be_bytes());
  chunk.extend_from_slice(b"eXIf");
  chunk.extend_from_slice(&tiff);
  let crc = crc32(&chunk[4..]);
  chunk.extend_from_slice(&crc.to_be_bytes());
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

fn orientation_entry(block: &[u8]) -> Result<Option<usize>, String> {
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
  let ifd = read32(block, 4, little) as usize;
  if ifd + 2 > block.len() {
    return Err("TIFF IFD0 is outside the EXIF block".into());
  }
  let count = read16(block, ifd, little) as usize;
  let entries = ifd
    .checked_add(2)
    .and_then(|at| at.checked_add(count.checked_mul(12)?))
    .ok_or_else(|| "TIFF IFD0 is too large".to_string())?;
  if entries + 4 > block.len() {
    return Err("truncated TIFF IFD0".into());
  }
  for index in 0..count {
    let at = ifd + 2 + index * 12;
    if read16(block, at, little) == ORIENTATION {
      return Ok(Some(at));
    }
  }
  Ok(None)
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
  fn clockwise_composition_is_a_four_step_cycle() {
    let expected = [6, 7, 8, 5, 2, 3, 4, 1];
    for orientation in 1..=8u16 {
      assert_eq!(
        rotate_clockwise(orientation),
        expected[orientation as usize - 1]
      );
      let mut value = orientation;
      for _ in 0..4 {
        value = rotate_clockwise(value);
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
      let expected = thumb::turn(thumb::turn(raw.clone(), old), 6);
      let actual = thumb::turn(raw.clone(), rotate_clockwise(old));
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
    assert_eq!(orientation, 6);
    assert_eq!(exif::orientation(&updated), 6);
    assert_eq!(&updated[updated.len() - 6..], pixel_tail);
    assert_eq!(updated.len(), original.len());
  }

  #[test]
  fn big_endian_tags_are_updated_and_neutralized() {
    let original = jpeg(Some(&big_tiff(6)));
    let (updated, orientation) = rotate_bytes(&original).unwrap();
    assert_eq!(orientation, 3);
    assert_eq!(exif::orientation(&updated), 3);
    let mut wire = updated;
    neutralize(&mut wire).unwrap();
    assert_eq!(exif::orientation(&wire), 1);
  }

  #[test]
  fn jpeg_without_exif_gets_a_minimal_block() {
    let original = jpeg(None);
    let (updated, orientation) = rotate_bytes(&original).unwrap();
    assert_eq!(orientation, 6);
    assert_eq!(exif::orientation(&updated), 6);
    assert!(updated.ends_with(&original[original.len() - 6..]));
  }

  #[test]
  fn png_tag_and_crc_are_updated() {
    let original = png(Some(&minimal_tiff(8)));
    let (updated, orientation) = rotate_bytes(&original).unwrap();
    assert_eq!(orientation, 1);
    assert_eq!(exif::orientation(&updated), 1);
    assert!(updated.ends_with(&original[original.len() - 16..]));
  }

  #[test]
  fn png_without_exif_gets_a_chunk() {
    let original = png(None);
    let (updated, orientation) = rotate_bytes(&original).unwrap();
    assert_eq!(orientation, 6);
    assert_eq!(exif::orientation(&updated), 6);
    assert!(updated.ends_with(&original[original.len() - 16..]));
  }

  #[test]
  fn an_existing_block_without_the_tag_is_refused() {
    let mut empty = Vec::new();
    empty.extend_from_slice(b"II");
    empty.extend_from_slice(&42u16.to_le_bytes());
    empty.extend_from_slice(&8u32.to_le_bytes());
    empty.extend_from_slice(&0u16.to_le_bytes());
    empty.extend_from_slice(&0u32.to_le_bytes());
    let original = jpeg(Some(&empty));
    assert!(rotate_bytes(&original).is_err());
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
    for expected in [6, 3, 8, 1] {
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
