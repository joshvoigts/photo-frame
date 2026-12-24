use std::{
  env,
  io::{self, Error, ErrorKind},
  path::PathBuf,
  time::Duration,
};

// One library root derives all three folders.
const FINAL: &str = "final";
const EXCLUDE: &str = "exclude";
const THUMBS: &str = "thumbs";

/// Settings read once at startup.
#[derive(Debug, Clone)]
pub struct Config {
  pub addr: String,
  pub library: PathBuf,
  pub interval: Duration,
  pub pause: Duration,
  pub seed: Option<u64>,
  pub collect_db: Option<PathBuf>,
}

// Refuse old folder settings rather than guessing a new layout.
const RETIRED: [&str; 4] = [
  "PHOTO_ROOT",
  "PHOTO_EXCLUDE",
  "PHOTO_HIDDEN",
  "PHOTO_THUMBS",
];

impl Config {
  pub fn from_env() -> io::Result<Config> {
    Config::parse(env::args().nth(1), |name| env::var(name).ok())
  }

  /// Parse configuration without touching global state.
  pub fn parse(
    arg_addr: Option<String>,
    get: impl Fn(&str) -> Option<String>,
  ) -> io::Result<Config> {
    for name in RETIRED {
      if let Some(value) = get(name) {
        return Err(Error::new(
          ErrorKind::InvalidInput,
          format!(
            "{name}={value} is retired; PHOTO_LIBRARY names the folder \
             holding final/, exclude/ and thumbs/"
          ),
        ));
      }
    }
    let addr = arg_addr
      .or_else(|| get("PHOTO_ADDR"))
      .unwrap_or_else(|| "127.0.0.1:8124".to_string());
    let number = |name: &str, default: u64| {
      get(name)
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
    };
    let library = PathBuf::from(
      get("PHOTO_LIBRARY").unwrap_or_else(|| "library".to_string()),
    );
    Ok(Config {
      addr,
      library,
      interval: Duration::from_secs(
        number("PHOTO_INTERVAL", 10).max(1),
      ),
      pause: Duration::from_secs(number("PHOTO_PAUSE", 120)),
      seed: get("PHOTO_SEED").and_then(|value| value.parse().ok()),
      collect_db: get("PHOTO_COLLECT_DB")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from),
    })
  }

  pub fn root(&self) -> PathBuf {
    self.library.join(FINAL)
  }

  pub fn exclude(&self) -> PathBuf {
    self.library.join(EXCLUDE)
  }

  pub fn thumbs(&self) -> PathBuf {
    self.library.join(THUMBS)
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::path::Path;

  fn parse(pairs: &[(&str, &str)]) -> Config {
    parse_addr(None, pairs)
  }

  fn look<'a>(
    pairs: &'a [(&'a str, &'a str)],
  ) -> impl Fn(&str) -> Option<String> + 'a {
    move |name: &str| {
      pairs
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| (*value).to_string())
    }
  }

  fn parse_addr(
    argv_addr: Option<&str>,
    pairs: &[(&str, &str)],
  ) -> Config {
    Config::parse(argv_addr.map(str::to_string), look(pairs)).unwrap()
  }

  fn refused(pairs: &[(&str, &str)]) -> io::Error {
    Config::parse(None, look(pairs))
      .err()
      .expect("a retired name must not build a config")
  }

  #[test]
  fn defaults_fit_a_fullscreen_ipad() {
    let cfg = parse(&[]);
    assert_eq!(cfg.addr, "127.0.0.1:8124");
    assert_eq!(cfg.library, PathBuf::from("library"));
    assert_eq!(cfg.root(), PathBuf::from("library/final"));
    assert_eq!(cfg.exclude(), PathBuf::from("library/exclude"));
    assert_eq!(cfg.thumbs(), PathBuf::from("library/thumbs"));
    assert_eq!(cfg.interval, Duration::from_secs(10));
    assert_eq!(cfg.pause, Duration::from_secs(120));
    assert_eq!(cfg.seed, None);
    assert_eq!(cfg.collect_db, None);
  }

  #[test]
  fn reads_a_library_and_derives_its_folders() {
    let cfg = parse(&[
      ("PHOTO_LIBRARY", "/mnt/photos"),
      ("PHOTO_INTERVAL", "3"),
      ("PHOTO_PAUSE", "30"),
      ("PHOTO_SEED", "42"),
      ("PHOTO_COLLECT_DB", "/mnt/photos/db.sqlite3"),
    ]);
    assert_eq!(cfg.root(), PathBuf::from("/mnt/photos/final"));
    assert_eq!(cfg.exclude(), PathBuf::from("/mnt/photos/exclude"));
    assert_eq!(cfg.thumbs(), PathBuf::from("/mnt/photos/thumbs"));
    assert_eq!(cfg.interval, Duration::from_secs(3));
    assert_eq!(cfg.pause, Duration::from_secs(30));
    assert_eq!(cfg.seed, Some(42));
    assert_eq!(
      cfg.collect_db,
      Some(PathBuf::from("/mnt/photos/db.sqlite3"))
    );
  }

  #[test]
  fn the_three_folders_are_siblings() {
    let cfg = parse(&[("PHOTO_LIBRARY", "/mnt/photos")]);
    let above = Path::new("/mnt/photos");
    assert_eq!(cfg.root().parent(), Some(above));
    assert_eq!(cfg.exclude().parent(), Some(above));
    assert_eq!(cfg.thumbs().parent(), Some(above));
  }

  #[test]
  fn unusable_numbers_keep_defaults() {
    let cfg = parse(&[("PHOTO_INTERVAL", "0")]);
    assert_eq!(cfg.interval, Duration::from_secs(1));
  }

  #[test]
  fn a_retired_root_stops_the_frame() {
    let err = refused(&[("PHOTO_ROOT", "/mnt/photos/final")]);
    let said = err.to_string();
    assert!(
      said.starts_with("PHOTO_ROOT=/mnt/photos/final is retired"),
      "{said}"
    );
    assert!(said.contains("PHOTO_LIBRARY"), "{said}");
    assert_eq!(err.kind(), ErrorKind::InvalidInput);
  }

  #[test]
  fn the_old_hide_folder_stops_the_frame_too() {
    let said =
      refused(&[("PHOTO_HIDDEN", "/mnt/photos/.hidden")]).to_string();
    assert!(said.starts_with("PHOTO_HIDDEN="), "{said}");
    assert!(said.contains("is retired"), "{said}");
  }

  #[test]
  fn a_leftover_line_is_fatal_next_to_the_new_one() {
    let said = refused(&[
      ("PHOTO_LIBRARY", "/mnt/photos"),
      ("PHOTO_THUMBS", "/mnt/photos/thumbs"),
    ])
    .to_string();
    assert!(said.starts_with("PHOTO_THUMBS="), "{said}");
  }

  #[test]
  fn a_start_with_no_retired_name_builds() {
    let cfg = parse(&[("PHOTO_LIBRARY", "/mnt/photos")]);
    assert_eq!(cfg.root(), PathBuf::from("/mnt/photos/final"));
  }

  #[test]
  fn a_retired_name_with_no_value_still_stops_the_frame() {
    let said = refused(&[("PHOTO_ROOT", "")]).to_string();
    assert!(said.starts_with("PHOTO_ROOT= is retired"), "{said}");
  }

  #[test]
  fn address_can_come_from_the_environment() {
    let cfg = parse(&[("PHOTO_ADDR", "0.0.0.0:8124")]);
    assert_eq!(cfg.addr, "0.0.0.0:8124");
  }

  #[test]
  fn address_argument_beats_the_environment() {
    let cfg = parse_addr(
      Some("127.0.0.1:9000"),
      &[("PHOTO_ADDR", "0.0.0.0")],
    );
    assert_eq!(cfg.addr, "127.0.0.1:9000");
  }
}
