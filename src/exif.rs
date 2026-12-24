//! Read EXIF orientation from JPEG and PNG metadata.

const ORIENTATION: u16 = 0x0112;
const JPEG_MARKER: u8 = 0xFF;
const JPEG_APP1: u8 = 0xE1;
const EXIF_HEADER: &[u8] = b"Exif\0\0";

/// Return orientation 1–8, defaulting to 1 for unreadable metadata.
pub fn orientation(head: &[u8]) -> u16 {
  if let Some(tiff) = jpeg_exif(head) {
    return tiff_orientation(tiff);
  }
  if let Some(tiff) = png_exif(head) {
    return tiff_orientation(tiff);
  }
  1
}

/// Find the TIFF block in a JPEG's first EXIF segment.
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
    if marker == 0x01 || (0xD0..=0xD9).contains(&marker) {
      at += 2;
      continue;
    }
    let length =
      u16::from_be_bytes([head[at + 2], head[at + 3]]) as usize;
    if length < 2 {
      return None;
    }
    let from = at + 4;
    let to = (at + 2 + length).min(head.len());
    let payload = &head[from..to];
    if marker == JPEG_APP1 && payload.starts_with(EXIF_HEADER) {
      return Some(&payload[EXIF_HEADER.len()..]);
    }
    at += 2 + length;
  }
  None
}

/// Find the TIFF block in a PNG `eXIf` chunk.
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

/// Read IFD0 orientation in either byte order.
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
    let value = match number(&block[at + 2..at + 4]) {
      3 => number(&block[at + 8..at + 10]),
      4 => double(&block[at + 8..at + 12]) as u16,
      _ => return 1,
    };
    return match value {
      1..=8 => value,
      _ => 1,
    };
  }
  1
}

#[cfg(test)]
mod tests {
  use super::*;

  fn tiff(big: bool, value: u16) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(if big { b"MM" } else { b"II" });
    let magic = if big {
      42u16.to_be_bytes()
    } else {
      42u16.to_le_bytes()
    };
    out.extend(magic);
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
    let mut jfif = b"JFIF\0".to_vec();
    jfif.extend(0u16.to_be_bytes());
    assert_eq!(orientation(&jpeg(&jfif)), 1);
  }

  #[test]
  fn an_absent_entry_is_upright() {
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
    assert_eq!(orientation(&png(b"IDAT", &[1, 2, 3])), 1);
  }

  #[test]
  fn nonsense_is_answered_quietly() {
    assert_eq!(orientation(b"GIF89a"), 1);
    assert_eq!(orientation(&[]), 1);
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1];
    out.extend(9000u16.to_be_bytes());
    out.extend(b"Exif\0\0");
    assert_eq!(orientation(&out), 1);
    assert_eq!(orientation(&jpeg(&exif_block(0))), 1);
    assert_eq!(orientation(&jpeg(&exif_block(200))), 1);
  }

  #[test]
  fn a_segment_shorter_than_its_own_header_is_refused() {
    // Reject lengths that would slice outside the segment.
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x02];
    out.extend(exif_block(6));
    assert_eq!(orientation(&out), 1);
    let mut out = vec![0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x07];
    out.extend(exif_block(6));
    assert_eq!(orientation(&out), 1);
  }

  #[test]
  fn the_walk_stops_at_the_first_segment() {
    // The first EXIF block wins.
    let mut head = jpeg(&exif_block(6));
    head.extend([0xFF, 0xE1]);
    let second = exif_block(8);
    head.extend(((second.len() + 2) as u16).to_be_bytes());
    head.extend(second);
    assert_eq!(orientation(&head), 6);
  }
}
