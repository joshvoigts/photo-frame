//! Keyword search over library names and optional database captions.
//!
//! A search is explicit user input. Captions come only from photo-collect's
//! optional SQLite database. Without a database, or if it cannot be read,
//! search filenames only. The resulting ids are sent back to the display; no
//! photograph bytes are decoded or sent.

use crate::library::SearchPhoto;
use std::{collections::HashMap, path::PathBuf};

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

/// Return the ids whose name or database caption contains every query term.
///
/// Terms are literal, case-insensitive substrings, like `photo-collect grep`:
/// `%` and `_` have no special meaning, and two words are an AND rather than an
/// OR. Both scanned and canonical path spellings are tried; conflicting captions
/// are ignored. An empty caption map gives filename-only search. Results stay in
/// library order; the display applies its own sort.
pub fn find(
  photos: &[SearchPhoto],
  query: &str,
  captions: &HashMap<PathBuf, String>,
) -> Vec<u32> {
  let terms = query_terms(query);
  if terms.is_empty() {
    return photos.iter().map(|photo| photo.id).collect();
  }

  photos
    .iter()
    .filter(|photo| {
      let scanned = captions.get(&photo.path);
      let canonical = captions.get(&photo.canonical_path);
      let caption = match (scanned, canonical) {
        // The two spellings can name different rows. If they disagree, do not
        // guess which caption belongs to this directory entry.
        (Some(a), Some(b)) if a != b => "",
        (Some(a), _) => a.as_str(),
        (_, Some(b)) => b.as_str(),
        _ => "",
      };
      matches_terms(&photo.name, caption, &terms)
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

    assert_eq!(find(&photos, "sand DUSK", &captions), vec![4]);
    assert_eq!(find(&photos, "harbour", &captions), vec![9]);
    assert_eq!(find(&photos, "a.jpg", &captions), vec![4]);
    let no_captions = HashMap::new();
    assert!(find(&photos, "sand", &no_captions).is_empty());
    assert_eq!(find(&photos, "b.jpg", &no_captions), vec![9]);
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
    assert_eq!(find(&photos, "link", &captions), vec![4]);

    captions
      .insert(photos[0].canonical_path.clone(), "from link".into());
    assert_eq!(find(&photos, "link", &captions), vec![4]);

    captions
      .insert(photos[0].canonical_path.clone(), "from target".into());
    assert!(find(&photos, "link", &captions).is_empty());
    assert!(find(&photos, "target", &captions).is_empty());
  }
}
