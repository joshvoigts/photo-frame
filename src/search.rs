//! Keyword search over the library's names and captions.
//!
//! A search is explicit user input. Without an index, it reads a bounded head
//! of each photograph and asks the same EXIF reader photo-collect uses for its
//! captions. An optional photo-collect database can supply captions instead.
//! The resulting ids are sent back to the display; no photograph bytes are
//! decoded or sent.

use crate::library::SearchPhoto;
use exif::{In, Reader, Tag, Value};
use std::{
  collections::HashMap,
  fs::File,
  io::{Cursor, Read},
  path::{Path, PathBuf},
};

// EXIF normally sits in the first few kilobytes of a JPEG. This is a bound,
// not a promise that every camera puts it there; an unreadable or later header
// simply leaves the filename as the searchable text for that photo.
const HEAD: u64 = 256 * 1024;

fn finish_term(
  terms: &mut Vec<String>,
  word: &mut String,
  started: &mut bool,
) {
  if *started && !word.is_empty() {
    // photo-collect grep normalizes each shell-parsed argument the same way.
    let normalized = word
      .split_whitespace()
      .collect::<Vec<_>>()
      .join(" ")
      .to_lowercase();
    if !normalized.is_empty() {
      terms.push(normalized);
    }
  }
  word.clear();
  *started = false;
}

/// Parse the shell-like query syntax shared with the browser: whitespace
/// separates terms, quotes keep a phrase together, and backslash escapes the
/// next character. Each term is whitespace-normalized like `photo-collect
/// grep`; empty terms are ignored.
fn query_terms(query: &str) -> Vec<String> {
  let mut terms = Vec::new();
  let mut word = String::new();
  let mut quote = None;
  let mut escaped = false;
  let mut started = false;
  for c in query.chars() {
    if escaped {
      word.push(c);
      started = true;
      escaped = false;
      continue;
    }
    if c == '\\' {
      escaped = true;
      started = true;
      continue;
    }
    if let Some(delimiter) = quote {
      if c == delimiter {
        quote = None;
      } else {
        word.push(c);
      }
      started = true;
      continue;
    }
    if c == '"' || (c == '\'' && !started) {
      quote = Some(c);
      started = true;
      continue;
    }
    if c.is_whitespace() {
      finish_term(&mut terms, &mut word, &mut started);
      continue;
    }
    word.push(c);
    started = true;
  }
  if escaped {
    word.push('\\');
  }
  finish_term(&mut terms, &mut word, &mut started);
  terms
}

/// Return the ids whose name or EXIF caption contains every query term.
///
/// Terms are literal, case-insensitive substrings, like `photo-collect grep`:
/// `%` and `_` have no special meaning, and two words are an AND rather than an
/// OR. The filename is included as a useful fallback for photos without alt
/// text. Results stay in library order; the display applies its own sort.
pub fn find(photos: &[SearchPhoto], query: &str) -> Vec<u32> {
  find_with(photos, query, |photo| metadata(&photo.path))
}

/// Search names and captions already read from photo-collect's database.
///
/// This is the indexed alternative to [`find`]. Both scanned and canonical path
/// spellings are tried; conflicting captions are ignored. A missing row means no
/// caption, not a reason to reopen the photograph and read its EXIF again.
pub fn find_with_captions(
  photos: &[SearchPhoto],
  query: &str,
  captions: &HashMap<PathBuf, String>,
) -> Vec<u32> {
  find_with(photos, query, |photo| {
    let scanned = captions.get(&photo.path);
    let canonical = captions.get(&photo.canonical_path);
    match (scanned, canonical) {
      // The two spellings can name different rows. If they disagree, do not
      // guess which caption belongs to this directory entry.
      (Some(a), Some(b)) if a != b => String::new(),
      (Some(a), _) => a.clone(),
      (_, Some(b)) => b.clone(),
      _ => String::new(),
    }
  })
}

/// Search filenames only, used when a configured database cannot be read.
pub fn find_names(photos: &[SearchPhoto], query: &str) -> Vec<u32> {
  find_with(photos, query, |_| String::new())
}

fn find_with(
  photos: &[SearchPhoto],
  query: &str,
  caption: impl Fn(&SearchPhoto) -> String,
) -> Vec<u32> {
  let terms = query_terms(query);
  if terms.is_empty() {
    return photos.iter().map(|photo| photo.id).collect();
  }

  photos
    .iter()
    .filter(|photo| {
      // Avoid reading metadata when the name already answers the whole query.
      if matches_terms(&photo.name, "", &terms) {
        return true;
      }
      matches_terms(&photo.name, &caption(photo), &terms)
    })
    .map(|photo| photo.id)
    .collect()
}

fn matches_terms(
  name: &str,
  caption: &str,
  query: &[String],
) -> bool {
  let name = name.to_lowercase();
  let caption = caption.to_lowercase();
  query
    .iter()
    .all(|term| name.contains(term) || caption.contains(term))
}

/// Read the caption-bearing tags from a bounded head of a photograph.
///
/// `photo-collect` writes the caption to both `ImageDescription` and its
/// `UserComment` packet. Read both so either spelling can find a photo, and
/// also accept a `landmark`/`description` line if a newer packet carries one.
/// A malformed tag is not a reason to fail the whole library search.
fn metadata(path: &Path) -> String {
  let mut head = Vec::new();
  let read = File::open(path)
    .and_then(|file| file.take(HEAD).read_to_end(&mut head));
  if read.is_err() {
    return String::new();
  }

  metadata_from_bytes(&head)
}

fn metadata_from_bytes(head: &[u8]) -> String {
  let mut cursor = Cursor::new(head);
  let parsed = match Reader::new().read_from_container(&mut cursor) {
    Ok(parsed) => parsed,
    Err(_) => return String::new(),
  };
  let mut out = String::new();

  if let Some(field) =
    parsed.get_field(Tag::ImageDescription, In::PRIMARY)
  {
    if let Value::Ascii(values) = &field.value {
      for value in values {
        let text = decode_text(value);
        push_text(&mut out, text.trim_end_matches('\0'));
      }
    }
  }

  if let Some(field) = parsed.get_field(Tag::UserComment, In::PRIMARY)
  {
    if let Value::Undefined(bytes, _) = &field.value {
      if let Some(text) = user_comment(bytes) {
        push_text(&mut out, &packet_text(&text));
      }
    }
  }
  out
}

/// EXIF calls type ASCII, but real cameras and older tools write Latin-1 as
/// well as UTF-8. Match the browser's informed fallback instead of replacing
/// every non-UTF-8 byte with U+FFFD.
fn decode_text(bytes: &[u8]) -> String {
  if let Ok(text) = std::str::from_utf8(bytes) {
    return text.to_owned();
  }
  bytes.iter().map(|byte| char::from(*byte)).collect()
}

fn push_text(out: &mut String, text: &str) {
  if text.is_empty() {
    return;
  }
  if !out.is_empty() {
    out.push('\n');
  }
  out.push_str(text);
}

/// Decode the two charset prefixes photo-collect writes. Other UserComments
/// are foreign prose, not a provenance packet, and are not searched as a
/// caption.
fn user_comment(bytes: &[u8]) -> Option<String> {
  const ASCII: &[u8] = b"ASCII\0\0\0";
  const UNICODE: &[u8] = b"UNICODE\0";
  if bytes.starts_with(ASCII) {
    return std::str::from_utf8(&bytes[ASCII.len()..])
      .ok()
      .map(str::to_owned);
  }
  if bytes.starts_with(UNICODE) {
    let rest = &bytes[UNICODE.len()..];
    if !rest.len().is_multiple_of(2) {
      return None;
    }
    let units: Vec<u16> = rest
      .chunks_exact(2)
      .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
      .collect();
    return String::from_utf16(&units).ok();
  }
  None
}

/// Extract only caption-like fields from a provenance packet. In particular,
/// source paths, hashes and model probabilities must not become search terms.
/// A missing or unknown `pc` version makes the whole comment foreign, just as
/// it does for photo-collect's own reader.
fn packet_text(text: &str) -> String {
  let mut out = String::new();
  let mut ours = false;
  for line in text.lines() {
    let Some((key, value)) = line.split_once('=') else {
      continue;
    };
    match key {
      "pc" => {
        if value.parse::<u32>().ok() != Some(1) {
          return String::new();
        }
        ours = true;
      }
      "alt" | "landmark" | "description" => {
        push_text(&mut out, value);
      }
      _ => {}
    }
  }
  if ours {
    out
  } else {
    String::new()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn terms(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| word.to_lowercase()).collect()
  }

  #[test]
  fn quoted_phrases_and_escapes_stay_together() {
    assert_eq!(
      query_terms(r#"  "Harbour bridge"  DUSK"#),
      vec!["harbour bridge", "dusk"]
    );
    assert_eq!(
      query_terms("harbour\\ bridge"),
      vec!["harbour bridge"]
    );
    assert_eq!(query_terms("child's"), vec!["child's"]);
    assert_eq!(
      query_terms("\"  Harbour   bridge  \""),
      vec!["harbour bridge"]
    );
    assert!(query_terms("\"   \"").is_empty());
    assert!(query_terms("''").is_empty());
  }

  #[test]
  fn every_term_must_match_without_wildcards() {
    let query = terms(&["sand", "DUSK"]);
    assert!(matches_terms(
      "beach.jpg",
      "A sandcastle at dusk",
      &query
    ));
    assert!(matches_terms("sand-dusk.jpg", "", &query));
    assert!(!matches_terms(
      "beach.jpg",
      "a sandcastle at noon",
      &query
    ));
    assert!(matches_terms(
      "100%.jpg",
      "100% at dusk",
      &terms(&["%"])
    ));
  }

  #[test]
  fn indexed_captions_match_without_reading_photo_files() {
    let photos = vec![
      SearchPhoto {
        id: 4,
        path: PathBuf::from("/missing/alias/a.jpg"),
        canonical_path: PathBuf::from("/missing/canonical/a.jpg"),
        name: "a.jpg".into(),
      },
      SearchPhoto {
        id: 9,
        path: PathBuf::from("/missing/alias/b.jpg"),
        canonical_path: PathBuf::from("/missing/canonical/b.jpg"),
        name: "b.jpg".into(),
      },
    ];
    let mut captions = HashMap::new();
    captions.insert(
      photos[0].canonical_path.clone(),
      "A sandcastle at dusk".into(),
    );
    captions
      .insert(photos[1].canonical_path.clone(), "Harbour".into());

    assert_eq!(
      find_with_captions(&photos, "sand DUSK", &captions),
      vec![4]
    );
    assert_eq!(
      find_with_captions(&photos, "harbour", &captions),
      vec![9]
    );
    assert_eq!(
      find_with_captions(&photos, "a.jpg", &captions),
      vec![4]
    );
    assert!(find_names(&photos, "sand").is_empty());
    assert_eq!(find_names(&photos, "b.jpg"), vec![9]);
  }

  #[test]
  fn indexed_captions_use_either_path_spelling_without_guessing_conflicts(
  ) {
    let photos = vec![SearchPhoto {
      id: 4,
      path: PathBuf::from("/missing/alias/a.jpg"),
      canonical_path: PathBuf::from("/missing/canonical/a.jpg"),
      name: "a.jpg".into(),
    }];
    let mut captions = HashMap::new();
    captions.insert(photos[0].path.clone(), "from link".into());
    assert_eq!(
      find_with_captions(&photos, "link", &captions),
      vec![4]
    );

    captions
      .insert(photos[0].canonical_path.clone(), "from link".into());
    assert_eq!(
      find_with_captions(&photos, "link", &captions),
      vec![4]
    );

    captions
      .insert(photos[0].canonical_path.clone(), "from target".into());
    assert!(find_with_captions(&photos, "link", &captions).is_empty());
    assert!(
      find_with_captions(&photos, "target", &captions).is_empty()
    );
  }

  #[test]
  fn reads_an_image_description_from_a_jpeg_head() {
    let caption = b"A sandcastle at dusk\0";
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II");
    tiff.extend_from_slice(&42u16.to_le_bytes());
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x010eu16.to_le_bytes());
    tiff.extend_from_slice(&2u16.to_le_bytes());
    tiff.extend_from_slice(&(caption.len() as u32).to_le_bytes());
    // One IFD0 entry, its next-IFD pointer, then the string.
    tiff.extend_from_slice(&26u32.to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes());
    tiff.extend_from_slice(caption);

    let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe1];
    let length = 6 + tiff.len() + 2;
    jpeg.extend_from_slice(&(length as u16).to_be_bytes());
    jpeg.extend_from_slice(b"Exif\0\0");
    jpeg.extend_from_slice(&tiff);
    jpeg.extend_from_slice(&[0xff, 0xd9]);
    assert!(
      metadata_from_bytes(&jpeg).contains("A sandcastle at dusk")
    );
  }

  #[test]
  fn packet_reading_ignores_provenance_and_decodes_unicode() {
    let mut ascii = b"ASCII\0\0\0".to_vec();
    ascii.extend_from_slice(b"pc=1\nsrc=/private/photo.jpg\nalt=A caption\nlandmark=Harbour\n");
    let text = user_comment(&ascii).unwrap();
    assert_eq!(packet_text(&text), "A caption\nHarbour");

    let mut unicode = b"UNICODE\0".to_vec();
    for unit in "pc=1\nalt=Café\n".encode_utf16() {
      unicode.extend_from_slice(&unit.to_le_bytes());
    }
    assert_eq!(packet_text(&user_comment(&unicode).unwrap()), "Café");
    assert!(user_comment(b"not a packet").is_none());
    assert_eq!(packet_text("alt=foreign\n"), "");
    assert_eq!(packet_text("pc=2\nalt=future\n"), "");
    assert_eq!(packet_text("pc=1\nalt=ours\npc=2\n"), "");
  }

  #[test]
  fn description_text_uses_utf8_then_latin1() {
    assert_eq!(decode_text("Café".as_bytes()), "Café");
    assert_eq!(decode_text(b"Caf\xe9"), "Café");
  }
}
