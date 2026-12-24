//! Read-only photo-collect metadata lookups.

use rusqlite::{Connection, OpenFlags};
use std::{
  collections::{HashMap, HashSet},
  path::{Path, PathBuf},
  time::Duration,
};

const PATH_BATCH: usize = 256;

/// Read captions and landmarks for unambiguous current paths.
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

/// Capture and occasion facts for one photo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OccasionMetadata {
  pub taken_at: Option<String>,
  pub occasion_id: Option<String>,
  pub label: Option<String>,
}

fn timestamp_number(
  value: &str,
  start: usize,
  end: usize,
) -> Option<u32> {
  value.get(start..end)?.parse().ok()
}

fn parse_taken_at(value: &str) -> Option<bool> {
  if value.len() != 15
    || !value.is_ascii()
    || value.as_bytes()[8] != b'-'
  {
    return None;
  }
  let year = timestamp_number(value, 0, 4)?;
  let month = timestamp_number(value, 4, 6)?;
  let day = timestamp_number(value, 6, 8)?;
  let hour = timestamp_number(value, 9, 11)?;
  let minute = timestamp_number(value, 11, 13)?;
  let second = timestamp_number(value, 13, 15)?;
  let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
  let days: u32 = match month {
    1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
    4 | 6 | 9 | 11 => 30,
    2 if leap => 29,
    2 => 28,
    _ => return None,
  };
  Some(
    (1970..=2200).contains(&year)
      && (1..=days).contains(&day)
      && hour <= 23
      && minute <= 59
      && second <= 60,
  )
}

/// Whether a value is a normalized photo-collect capture timestamp.
pub fn usable_taken_at(value: &str) -> bool {
  parse_taken_at(value).unwrap_or(false)
}

/// Read capture timestamps and occasion labels for current paths.
pub fn occasion_metadata(
  path: &Path,
  photo_paths: &[&Path],
) -> Result<HashMap<PathBuf, OccasionMetadata>, rusqlite::Error> {
  if photo_paths.is_empty() {
    return Ok(HashMap::new());
  }

  let mut connection = Connection::open_with_flags(
    path,
    OpenFlags::SQLITE_OPEN_READ_ONLY,
  )?;
  connection.busy_timeout(Duration::from_millis(250))?;
  let transaction = connection.transaction()?;

  let mut seen = HashSet::new();
  let paths: Vec<&Path> = photo_paths
    .iter()
    .copied()
    .filter(|path| path.to_str().is_some())
    .filter(|path| seen.insert(*path))
    .collect();

  let mut found = HashMap::new();
  for batch in paths.chunks(PATH_BATCH) {
    let placeholders = vec!["?"; batch.len()].join(",");
    let sql = format!(
      "SELECT p.out_path, p.taken_at, p.occasion_id, n.name \
         FROM photos p \
         LEFT JOIN occasion_names n ON n.occasion_id = p.occasion_id \
        WHERE p.out_path IN ({placeholders}) \
        GROUP BY p.out_path \
       HAVING COUNT(*) = 1"
    );
    let mut statement = transaction.prepare(&sql)?;
    let rows = statement.query_map(
      rusqlite::params_from_iter(
        batch.iter().map(|path| path.to_str().unwrap().to_owned()),
      ),
      |row| {
        let out_path: String = row.get(0)?;
        Ok((
          PathBuf::from(out_path),
          OccasionMetadata {
            taken_at: row.get(1)?,
            occasion_id: row.get(2)?,
            label: row.get(3)?,
          },
        ))
      },
    )?;
    for row in rows {
      let (path, metadata) = row?;
      found.insert(path, metadata);
    }
  }
  transaction.commit()?;
  Ok(found)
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
  fn reads_capture_dates_and_occasion_labels_without_guessing_duplicates(
  ) {
    let dir = scratch("occasions");
    let database = dir.join("db.sqlite3");
    let named = dir.join("final/named.jpg");
    let unnamed = dir.join("final/unnamed.jpg");
    let duplicate = dir.join("final/duplicate.jpg");
    {
      let connection = Connection::open(&database).unwrap();
      connection
        .execute(
          "CREATE TABLE photos (out_path TEXT, taken_at TEXT, occasion_id TEXT)",
          [],
        )
        .unwrap();
      connection
        .execute(
          "CREATE TABLE occasion_names (occasion_id TEXT PRIMARY KEY, name TEXT NOT NULL)",
          [],
        )
        .unwrap();
      connection
        .execute(
          "INSERT INTO photos (out_path, taken_at, occasion_id) VALUES (?1, ?2, ?3)",
          params![named.to_string_lossy(), "20240101-010000", "a"],
        )
        .unwrap();
      connection
        .execute(
          "INSERT INTO photos (out_path, taken_at, occasion_id) VALUES (?1, ?2, ?3)",
          params![unnamed.to_string_lossy(), "20240102-010000", "u"],
        )
        .unwrap();
      for taken in ["20240103-010000", "20240103-020000"] {
        connection
          .execute(
            "INSERT INTO photos (out_path, taken_at, occasion_id) VALUES (?1, ?2, ?3)",
            params![duplicate.to_string_lossy(), taken, "d"],
          )
          .unwrap();
      }
      connection
        .execute(
          "INSERT INTO occasion_names (occasion_id, name) VALUES (?1, ?2)",
          params!["a", "Alpha"],
        )
        .unwrap();
    }

    let found = occasion_metadata(
      &database,
      &[named.as_path(), unnamed.as_path(), duplicate.as_path()],
    )
    .unwrap();
    let named_meta = found.get(&named).unwrap();
    assert_eq!(
      named_meta.taken_at.as_deref(),
      Some("20240101-010000")
    );
    assert_eq!(named_meta.occasion_id.as_deref(), Some("a"));
    assert_eq!(named_meta.label.as_deref(), Some("Alpha"));
    assert_eq!(
      found.get(&unnamed).unwrap().label,
      None,
      "an unnamed group remains distinguishable from a named one"
    );
    assert!(
      !found.contains_key(&duplicate),
      "two rows for one output path are not a safe metadata source"
    );
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn occasion_timestamps_are_normalized_and_real() {
    assert!(usable_taken_at("19700101-000000"));
    assert!(usable_taken_at("20240229-235960"));
    assert!(usable_taken_at("22001231-235959"));
    for value in [
      "",
      "sometime in june",
      "20230229-000000",
      "20241301-000000",
      "20240101-240000",
      "20240101-006000",
      "20240101_000000",
      "20240101-00000x",
    ] {
      assert!(!usable_taken_at(value), "accepted {value:?}");
    }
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
