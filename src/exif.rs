//! The EXIF tag the thumbnail path reads: `Orientation`.
//! Caption search lives in `search.rs`, which uses the EXIF reader directly.
//!
//! ## What the tag is
//!
//! A camera sensor is landscape and does not know how you were holding the
//! camera, so a portrait photograph is stored as a landscape one with a note
//! attached saying which way to turn it. That note is `Orientation`, tag
//! `0x0112`, one number from 1 to 8: 1 means already upright, 6 means turn it
//! ninety degrees clockwise, 8 means ninety anticlockwise, and the other four
//! are mirrorings of those.
//!
//! ## Why the frame needs it
//!
//! For the keepers it does not, and that is a deliberate arrangement rather
//! than an oversight: the display reads the same tag out of the same bytes
//! (`client/exif.js`) and turns the picture while it scales it
//! (`scaleFor` in `client/viewer.js`). The display has to, because iOS 9's
//! canvas ignores the tag and paints the raw pixels, so a portrait taken on a
//! phone lands on its side — while every modern browser quietly applies the
//! tag on its own and looks correct. One rule, read where the drawing happens,
//! and it is right on both.
//!
//! Small copies are different, and this is the reason the tag is read here at
//! all. A generated thumbnail is a file the frame *writes*, and a thumbnail
//! that carries an orientation note has two problems: the note is one more
//! thing the display has to remember to apply to a tile — and `bake` draws
//! tiles with a plain `drawImage`, so it does not, and a sideways keeper
//! written to a sideways thumb is a sideways tile on every display in the
//! house. So the turn is baked into the pixels and no note is written at all.
//! A small copy is then correct by construction, on a browser that reads
//! orientation and on one that ignores it, because there is nothing left to
//! read.
//!
//! ## Why this is not done by rewriting the keepers
//!
//! It cannot be done to the tag alone. The tag is a true statement about
//! pixels that stay where they are: setting it to 1 without turning the file
//! leaves a sideways picture that *every* viewer now shows sideways, and that
//! it once said 6 is nowhere left to be found. The only honest rewrite is to
//! turn the pixels and then set the tag, which means decoding and re-encoding
//! every photograph in somebody's library to fix a bug in one old browser —
//! lossy, slow, and the frame writes exactly one thing today: a rename into
//! `exclude/`. The keepers keep their note, the display keeps turning them,
//! and the files the frame makes arrive already straight.

/// `Orientation`'s tag number, and the only tag worth the walk.
const ORIENTATION: u16 = 0x0112;

/// JPEG's marker prefix, and the application-call range that holds the
/// Exif block.
const JPEG_MARKER: u8 = 0xFF;
const JPEG_APP1: u8 = 0xE1;

/// The seven bytes that say a JPEG's application segment is an Exif block
/// rather than a JFIF thumb or somebody's GPS dump.
const EXIF_HEADER: &[u8] = b"Exif\0\0";

/// The `Orientation` this file asks for, or 1 for "already upright" — which
/// is also the answer for every file whose Exif cannot be read. Defaults to
/// upright on purpose: a photograph drawn unrotated is a photograph drawn
/// wrong in a way a person can see and shrug at, while a photograph rotated
/// that did not need it is the same shrug turned ninety degrees, and guessing
/// loudly would be worse than guessing quietly.
///
/// Only the head of a file is passed, and only the head is needed: the Exif
/// block sits in the first few kilobytes of a JPEG or ahead of the pixels in a
/// PNG, so a scan that runs to the end of a twelve-megabyte file has already
/// gone wrong.
pub fn orientation(head: &[u8]) -> u16 {
  if let Some(tiff) = jpeg_exif(head) {
    return tiff_orientation(tiff);
  }
  if let Some(tiff) = png_exif(head) {
    return tiff_orientation(tiff);
  }
  1
}

/// The TIFF block inside a JPEG's first Exif segment.
///
/// The walk stops at the first thing that is not a segment the tag could
/// hide in, which is what makes it cheap: a real file yields its Exif block
/// within a handful of segments, and one that is not a JPEG at all falls out
/// on the second byte. A segment whose declared length would run past the end
/// of the buffer ends the walk rather than indexing past it, because a
/// truncated file is a file somebody has to be able to look at.
fn jpeg_exif(head: &[u8]) -> Option<&[u8]> {
  if head.len() < 2 || head[0] != JPEG_MARKER || head[1] != 0xD8 {
    return None;
  }
  let mut at = 2;
  while at + 4 <= head.len() {
    if head[at] != JPEG_MARKER {
      return None;
    }
    let marker = head[at + 1];
    // Standalone markers carry no length and no payload. Everything else is
    // `FF <marker> <length> <payload>`, length counting itself and not the
    // two bytes of the marker.
    if marker == 0x01 || (0xD0..=0xD9).contains(&marker) {
      at += 2;
      continue;
    }
    let length =
      u16::from_be_bytes([head[at + 2], head[at + 3]]) as usize;
    if length < 2 {
      return None;
    }
    // The payload runs from after the length to the end the segment declared,
    // clamped to the buffer: a truncated file is a file somebody still has to
    // be able to look at. Both ends are at or after `from` — the loop guard
    // puts the buffer's end there, and `length >= 2` puts the declared end
    // there — so this slice cannot invert however the file lies about itself.
    let from = at + 4;
    let to = (at + 2 + length).min(head.len());
    let payload = &head[from..to];
    if marker == JPEG_APP1 && payload.starts_with(EXIF_HEADER) {
      // The one that asked to be read. A later segment cannot beat it, and a
      // file with two Exif blocks is a file whose first one every other reader
      // uses too. Matched against the payload rather than the buffer so a
      // segment that declares less than the Exif header is a segment that does
      // not have one, whatever bytes happen to follow it.
      return Some(&payload[EXIF_HEADER.len()..]);
    }
    at += 2 + length;
  }
  None
}

/// The TIFF block inside a PNG's `eXIf` chunk, if it has one. Chunks are
/// `length(4) type(4) data length(4) crc(4)`, so the walk can hop straight
/// over the ones that are not it — which matters because the one after
/// `eXIf` is usually the whole photograph.
fn png_exif(head: &[u8]) -> Option<&[u8]> {
  const SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
  if head.len() < 8 || head[..8] != SIGNATURE {
    return None;
  }
  let mut at = 8;
  while at + 8 <= head.len() {
    let length = u32::from_be_bytes([
      head[at],
      head[at + 1],
      head[at + 2],
      head[at + 3],
    ]) as usize;
    if &head[at + 4..at + 8] == b"eXIf" {
      let end = (at + 8 + length).min(head.len());
      if end <= at + 8 {
        return None;
      }
      return Some(&head[at + 8..end]);
    }
    at += 12 + length;
  }
  None
}

/// The `Orientation` entry of an IFD0, read in whatever byte order the block
/// declared.
///
/// Anything that does not parse returns 1 rather than an error. This runs on
/// the path that makes a thumbnail, and a photograph with a mangled Exif block
/// still deserves a tile: the worst outcome here is the one the tag was
/// already refusing to answer on every other viewer in the house.
fn tiff_orientation(block: &[u8]) -> u16 {
  if block.len() < 8 {
    return 1;
  }
  let little = match &block[..2] {
    b"II" => true,
    b"MM" => false,
    _ => return 1,
  };
  let number = |bytes: &[u8]| -> u16 {
    if little {
      u16::from_le_bytes([bytes[0], bytes[1]])
    } else {
      u16::from_be_bytes([bytes[0], bytes[1]])
    }
  };
  let double = |bytes: &[u8]| -> u32 {
    if little {
      u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    } else {
      u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    }
  };
  // The magic 42 is the block saying it is a TIFF at all.
  if number(&block[2..4]) != 42 {
    return 1;
  }
  let ifd = double(&block[4..8]) as usize;
  if ifd + 2 > block.len() {
    return 1;
  }
  let entries = number(&block[ifd..ifd + 2]) as usize;
  let first = ifd + 2;
  for entry in 0..entries {
    let at = first + entry * 12;
    if at + 12 > block.len() {
      return 1;
    }
    if number(&block[at..at + 2]) != ORIENTATION {
      continue;
    }
    // Short is what the tag is specified as; a Long is what some writers
    // write anyway, and both put the answer in the four value bytes rather
    // than behind an offset, because one number is smaller than an offset.
    let value = match number(&block[at + 2..at + 4]) {
      3 => number(&block[at + 8..at + 10]),
      4 => double(&block[at + 8..at + 12]) as u16,
      _ => return 1,
    };
    return match value {
      1..=8 => value,
      // 0 and 9 upwards are not orientations. A file that says one is a file
      // that does not know, which is what 1 already means.
      _ => 1,
    };
  }
  1
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A TIFF block with one `Orientation` entry, big or little endian.
  fn tiff(big: bool, value: u16) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(if big { b"MM" } else { b"II" });
    let magic = if big {
      42u16.to_be_bytes()
    } else {
      42u16.to_le_bytes()
    };
    out.extend(magic);
    // IFD0 straight after the eight-byte header.
    let offset = if big {
      8u32.to_be_bytes()
    } else {
      8u32.to_le_bytes()
    };
    out.extend(offset);
    let count = if big {
      1u16.to_be_bytes()
    } else {
      1u16.to_le_bytes()
    };
    out.extend(count);
    // tag, type Short, one value, value in place.
    let entry: [u8; 12] = if big {
      let mut e = [0; 12];
      e[0..2].copy_from_slice(&ORIENTATION.to_be_bytes());
      e[2..4].copy_from_slice(&3u16.to_be_bytes());
      e[4..8].copy_from_slice(&1u32.to_be_bytes());
      e[8..10].copy_from_slice(&value.to_be_bytes());
      e
    } else {
      let mut e = [0; 12];
      e[0..2].copy_from_slice(&ORIENTATION.to_le_bytes());
      e[2..4].copy_from_slice(&3u16.to_le_bytes());
      e[4..8].copy_from_slice(&1u32.to_le_bytes());
      e[8..10].copy_from_slice(&value.to_le_bytes());
      e
    };
    out.extend(entry);
    out.extend(if big {
      0u16.to_be_bytes()
    } else {
      0u16.to_le_bytes()
    });
    out
  }

  /// A JPEG head: SOI, one application segment, then the start of entropy
  /// data. The parser never needs a real picture, so giving it one would be
  /// a fixture that tests the decoder instead of this module.
  fn jpeg(segment: &[u8]) -> Vec<u8> {
    let mut out = vec![0xFF, 0xD8];
    if !segment.is_empty() {
      out.push(0xFF);
      out.push(0xE1);
      let length = (segment.len() + 2) as u16;
      out.extend(length.to_be_bytes());
      out.extend(segment);
    }
    out.extend([0xFF, 0xDA, 0x00, 0x02]);
    out
  }

  fn png(chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = vec![137, 80, 78, 71, 13, 10, 26, 10];
    if !chunk_type.eq(b"\0\0\0\0") {
      out.extend((data.len() as u32).to_be_bytes());
      out.extend(chunk_type);
      out.extend(data);
      out.extend(0u32.to_be_bytes());
    }
    out.extend((0u32).to_be_bytes());
    out
  }

  fn exif_block(value: u16) -> Vec<u8> {
    let mut out = EXIF_HEADER.to_vec();
    out.extend(tiff(false, value));
    out
  }

  #[test]
  fn reads_a_portrait_note() {
    assert_eq!(orientation(&jpeg(&exif_block(6))), 6);
    assert_eq!(orientation(&jpeg(&exif_block(8))), 8);
  }

  #[test]
  fn reads_either_byte_order() {
    let mut block = EXIF_HEADER.to_vec();
    block.extend(tiff(true, 3));
    assert_eq!(orientation(&jpeg(&block)), 3);
  }

  #[test]
  fn a_file_with_no_note_is_upright() {
    assert_eq!(orientation(&jpeg(&[])), 1);
    // An application segment that is JFIF rather than Exif carries no tag.
    let mut jfif = b"JFIF\0".to_vec();
    jfif.extend(0u16.to_be_bytes());
    assert_eq!(orientation(&jpeg(&jfif)), 1);
  }

  #[test]
  fn an_absent_entry_is_upright() {
    // A TIFF block that parses and simply does not mention orientation.
    let mut block = EXIF_HEADER.to_vec();
    block.extend(b"II");
    block.extend(42u16.to_le_bytes());
    block.extend(8u32.to_le_bytes());
    block.extend(0u16.to_le_bytes());
    assert_eq!(orientation(&jpeg(&block)), 1);
  }

  #[test]
  fn a_png_carries_one_too() {
    assert_eq!(orientation(&png(b"eXIf", &tiff(false, 6))), 6);
    // And the walk hops the ones it is not aimed at.
    assert_eq!(orientation(&png(b"IDAT", &[1, 2, 3])), 1);
  }

  #[test]
  fn nonsense_is_answered_quietly() {
    // Not a JPEG and not a PNG.
    assert_eq!(orientation(b"GIF89a"), 1);
    assert_eq!(orientation(&[]), 1);
    // A JPEG whose segment claims more file than there is.
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend(9000u16.to_be_bytes());
    out.extend(b"Exif\0\0");
    assert_eq!(orientation(&out), 1);
    // A value that is not an orientation at all.
    assert_eq!(orientation(&jpeg(&exif_block(0))), 1);
    assert_eq!(orientation(&jpeg(&exif_block(200))), 1);
  }

  #[test]
  fn a_segment_shorter_than_its_own_header_is_refused() {
    // The dangerous direction of a bad length: a segment declaring a payload
    // smaller than the seven Exif bytes, with those bytes physically following
    // it anyway. Reading the tag out of them meant slicing *backwards* past the
    // end the segment declared, which panics rather than declines — and this
    // runs one file at a time on a thread nothing else is waiting on, so the
    // honest answer is the same 1 every other unreadable file gets.
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x02];
    out.extend(exif_block(6));
    assert_eq!(orientation(&out), 1);
    // Two bytes short of the header is the same trap, one step gentler.
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x07];
    out.extend(exif_block(6));
    assert_eq!(orientation(&out), 1);
  }

  #[test]
  fn the_walk_stops_at_the_first_segment() {
    // Two Exif blocks: the first one wins, which is what every other reader
    // does with a file that has two, and what makes this cheap enough to run
    // on the head of a file rather than the whole of it.
    let mut head = jpeg(&exif_block(6));
    head.extend([0xFF, 0xE1]);
    let second = exif_block(8);
    head.extend(((second.len() + 2) as u16).to_be_bytes());
    head.extend(second);
    assert_eq!(orientation(&head), 6);
  }
}
