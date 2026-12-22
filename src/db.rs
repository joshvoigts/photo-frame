//! Optional read-only access to photo-collect's caption database.
//!
//! The frame's scanned library remains the source of photo membership. This
//! module only supplies captions keyed by the database's `out_path`; paths are
//! matched against the frame's scanned and canonical spellings by the search
//! code. Non-UTF-8 paths are left to filename search rather than being lossy.

use rusqlite::{Connection, OpenFlags};
use std::{
  collections::{HashMap, HashSet},
  path::{Path, PathBuf},
  time::Duration,
};

// Stay below SQLite's traditional 999-variable limit while keeping batches
// small enough to avoid a single very large statement.
const PATH_BATCH: usize = 256;

/// Read captions and landmarks without opening the database for writing.
///
/// `photo-collect` stores captions in `alt` and places in `landmark`. Keep both
/// as searchable text, while leaving filenames and library membership to the
/// frame. Only `photo_paths` are queried, in batches within one read snapshot.
/// If multiple rows claim one output path, that path is omitted: choosing one
/// would risk searching with another photo's caption.
pub fn captions(
  path: &Path,
  photo_paths: &[&Path],
) -> Result<HashMap<PathBuf, String>, rusqlite::Error> {
  if photo_paths.is_empty() {
    return Ok(HashMap::new());
  }

  let mut connection = Connection::open_with_flags(
    path,
    OpenFlags::SQLITE_OPEN_READ_ONLY,
  )?;
  connection.busy_timeout(Duration::from_millis(250))?;
  let transaction = connection.transaction()?;

  // A path can occur more than once when symlinks are scanned. Do not query it
  // repeatedly or allow batches to overwrite one another. photo-collect stores
  // paths as TEXT, so never lossy-convert a non-UTF-8 path into a different key.
  let mut seen = HashSet::new();
  let paths: Vec<&Path> = photo_paths
    .iter()
    .copied()
    .filter(|path| path.to_str().is_some())
    .filter(|path| seen.insert(*path))
    .collect();

  let mut captions = HashMap::new();
  for batch in paths.chunks(PATH_BATCH) {
    let placeholders = vec!["?"; batch.len()].join(",");
    // Count every claimant, including rows without a caption. Filtering
    // captions in WHERE would hide an uncaptioned duplicate and make an
    // ambiguous path look safe to search.
    let sql = format!(
      "SELECT out_path, alt, landmark FROM photos \
       WHERE out_path IN ({placeholders}) \
       GROUP BY out_path \
       HAVING COUNT(*) = 1"
    );
    let mut statement = transaction.prepare(&sql)?;
    let rows = statement.query_map(
      rusqlite::params_from_iter(
        batch.iter().map(|path| path.to_str().unwrap().to_owned()),
      ),
      |row| {
        let out_path: String = row.get(0)?;
        let alt: Option<String> = row.get(1)?;
        let landmark: Option<String> = row.get(2)?;
        let mut text = String::new();
        for value in [alt, landmark].into_iter().flatten() {
          if !text.is_empty() {
            text.push('\n');
          }
          text.push_str(&value);
        }
        Ok((PathBuf::from(out_path), text))
      },
    )?;
    for row in rows {
      let (path, text) = row?;
      if !text.is_empty() {
        captions.insert(path, text);
      }
    }
  }
  transaction.commit()?;
  Ok(captions)
}

#[cfg(test)]
mod tests {
  use super::*;
  use rusqlite::params;

  fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
      .join(format!("photo-frame-db-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::canonicalize(dir).unwrap()
  }

  #[test]
  fn reads_alt_and_landmark_through_a_read_only_connection() {
    let dir = scratch("captions");
    let database = dir.join("db.sqlite3");
    let photo = dir.join("final/a.jpg");
    {
      let connection = Connection::open(&database).unwrap();
      connection
        .execute(
          "CREATE TABLE photos (out_path TEXT, alt TEXT, landmark TEXT)",
          [],
        )
        .unwrap();
      connection
        .execute(
          "INSERT INTO photos (out_path, alt, landmark) VALUES (?1, ?2, ?3)",
          params![
            photo.to_string_lossy(),
            "A sandcastle at dusk",
            "Harbour"
          ],
        )
        .unwrap();
    }

    let found = captions(&database, &[photo.as_path()]).unwrap();
    assert_eq!(
      found.get(&photo).map(String::as_str),
      Some("A sandcastle at dusk\nHarbour")
    );
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn ambiguous_output_paths_are_not_guessed() {
    let dir = scratch("ambiguous");
    let database = dir.join("db.sqlite3");
    let photo = dir.join("final/a.jpg");
    {
      let connection = Connection::open(&database).unwrap();
      connection
        .execute(
          "CREATE TABLE photos (out_path TEXT, alt TEXT, landmark TEXT)",
          [],
        )
        .unwrap();
      for alt in ["keeper", "stale"] {
        connection
          .execute(
            "INSERT INTO photos (out_path, alt, landmark) VALUES (?1, ?2, ?3)",
            params![photo.to_string_lossy(), alt, None::<String>],
          )
          .unwrap();
      }
    }

    let found = captions(&database, &[photo.as_path()]).unwrap();
    assert!(!found.contains_key(&photo));
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn an_uncaptioned_duplicate_makes_the_path_ambiguous() {
    let dir = scratch("ambiguous-uncaptioned");
    let database = dir.join("db.sqlite3");
    let photo = dir.join("final/a.jpg");
    {
      let connection = Connection::open(&database).unwrap();
      connection
        .execute(
          "CREATE TABLE photos (out_path TEXT, alt TEXT, landmark TEXT)",
          [],
        )
        .unwrap();
      connection
        .execute(
          "INSERT INTO photos (out_path, alt, landmark) VALUES (?1, ?2, ?3)",
          params![photo.to_string_lossy(), "caption", None::<String>],
        )
        .unwrap();
      connection
        .execute(
          "INSERT INTO photos (out_path, alt, landmark) VALUES (?1, ?2, ?3)",
          params![
            photo.to_string_lossy(),
            None::<String>,
            None::<String>
          ],
        )
        .unwrap();
    }

    let found = captions(&database, &[photo.as_path()]).unwrap();
    assert!(found.is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[cfg(unix)]
  #[test]
  fn non_utf8_paths_are_not_lossy_queries() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = scratch("non-utf8");
    let database = dir.join("db.sqlite3");
    let photo = dir.join(PathBuf::from(OsString::from_vec(
      b"bad\xff.jpg".to_vec(),
    )));
    {
      let connection = Connection::open(&database).unwrap();
      connection
        .execute(
          "CREATE TABLE photos (out_path TEXT, alt TEXT, landmark TEXT)",
          [],
        )
        .unwrap();
      connection
        .execute(
          "INSERT INTO photos (out_path, alt, landmark) VALUES (?1, ?2, ?3)",
          params![
            photo.to_string_lossy(),
            "must not be used",
            None::<String>
          ],
        )
        .unwrap();
    }

    let found = captions(&database, &[photo.as_path()]).unwrap();
    assert!(found.is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn loads_only_current_paths_across_batches() {
    let dir = scratch("batches");
    let database = dir.join("db.sqlite3");
    let stale = dir.join("final/stale.jpg");
    let mut paths = Vec::new();
    {
      let connection = Connection::open(&database).unwrap();
      connection
        .execute(
          "CREATE TABLE photos (out_path TEXT, alt TEXT, landmark TEXT)",
          [],
        )
        .unwrap();
      for index in 0..=PATH_BATCH {
        let path = dir.join(format!("final/{index}.jpg"));
        connection
          .execute(
            "INSERT INTO photos (out_path, alt, landmark) VALUES (?1, ?2, ?3)",
            params![
              path.to_string_lossy(),
              format!("caption {index}"),
              None::<String>
            ],
          )
          .unwrap();
        paths.push(path);
      }
      connection
        .execute(
          "INSERT INTO photos (out_path, alt, landmark) VALUES (?1, ?2, ?3)",
          params![stale.to_string_lossy(), "stale", None::<String>],
        )
        .unwrap();
    }

    let refs: Vec<&Path> =
      paths.iter().map(|path| path.as_path()).collect();
    let found = captions(&database, &refs).unwrap();
    assert_eq!(found.len(), paths.len());
    assert!(!found.contains_key(&stale));
    let last = format!("caption {PATH_BATCH}");
    assert_eq!(
      found.get(&paths[PATH_BATCH]).map(String::as_str),
      Some(last.as_str())
    );
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_missing_database_is_not_created() {
    let dir = scratch("missing");
    let database = dir.join("missing.sqlite3");
    let photo = dir.join("photo.jpg");
    assert!(captions(&database, &[photo.as_path()]).is_err());
    assert!(!database.exists());
    std::fs::remove_dir_all(&dir).unwrap();
  }
}
