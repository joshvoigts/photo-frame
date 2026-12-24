use std::{
  env,
  io::{self, Error, ErrorKind},
  path::PathBuf,
  time::Duration,
};

/// The three folders a library holds, and the only layout the frame speaks.
///
/// A library is one folder holding `final/`, `exclude/` and `thumbs/`, and one
/// setting names that folder: `PHOTO_LIBRARY` here, `[paths].library` in
/// `photo-collect`. Both derive the three names from that one path, so the whole
/// arrangement between the two programs is the same folder written down twice —
/// and there is no second path on either side that can point somewhere the other
/// will not look.
///
/// Naming the folders instead of pointing at them is what keeps the scan honest
/// without a rule to enforce. The walk starts *inside* `final/`, so a cache of
/// small copies is outside it by position rather than by recognition, which
/// matters because a file gets one test only: its extension. A folder of small
/// copies is indistinguishable from a folder of keepers the moment a walk is
/// inside one, and a walk that is never aimed there cannot make the mistake.
///
/// The same position settles the hide, the only operation that changes
/// library membership. Rotate separately edits EXIF metadata in place. A
/// rename from `final/` into a sibling cannot cross a mount point, and cannot
/// land in a folder `photo-collect` will not read — which is what a separately
/// configured exclude folder allowed, and a hide into a folder nobody reads is
/// a lost decision with nothing on the glass to show for it.
const FINAL: &str = "final";
const EXCLUDE: &str = "exclude";
const THUMBS: &str = "thumbs";

/// Settings read once at startup. All of it comes from the environment,
/// bar the address's optional command-line override, so the same binary
/// runs against any drive.
#[derive(Debug, Clone)]
pub struct Config {
  /// `host:port` to listen on: the first positional argument, or
  /// `PHOTO_ADDR`.
  pub addr: String,
  /// The library: the folder holding `final/`, `exclude/` and `thumbs/`.
  /// `PHOTO_COLLECT_DB`, when set, is a separate read-only metadata index.
  pub library: PathBuf,
  /// How long a photo stays up before the slideshow moves on. Sent to
  /// every display on connect as its starting point.
  pub interval: Duration,
  /// How long a manual swipe keeps the slideshow paused.
  pub pause: Duration,
  /// Salt for the display order: same seed and tree, same order. Unset
  /// means a fresh seed each run, so a restart starts somewhere new;
  /// setting it pins the order.
  pub seed: Option<u64>,
  /// Optional photo-collect SQLite database, opened read-only for captions
  /// and the occasion wall. Unset makes searches filename-only and disables
  /// occasion sorting.
  pub collect_db: Option<PathBuf>,
}

/// Settings a deployed unit may still carry that this build does not read.
///
/// **One of them stops the frame.** An `Environment=` line nobody reads looks
/// exactly like one nobody set, and the failure it hides is the worst one
/// available here: the frame serves photos happily while hiding them into a
/// folder nobody chose, and a wall on the other side of the house shows
/// nothing. Every one of these named a folder in its own right; now one folder
/// is named and the three are derived, so honouring a retired name half-way
/// would be running two layouts and answering for neither.
///
/// The refusal is the whole of the advice. An earlier cut derived a
/// `PHOTO_LIBRARY` suggestion from the old value, and that was a mistake twice
/// over: it had to guess which of four values to trust and what a parent folder
/// meant, and a printed guess at a path is a worse thing to hand an operator
/// than the rule. Read the rule, delete the line.
///
/// A name that is present but empty trips it too, which is a decision rather
/// than an accident. An empty value points at no folder, so it cannot hide a
/// photo anywhere unchosen — but the line is the trap either way, and nobody
/// reading the unit in a year can tell `PHOTO_ROOT=` from a path that used to
/// sit there.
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

  /// Builds a config from an optional address argument and a name lookup.
  /// Kept apart from the environment so the defaults are testable without
  /// touching global state.
  ///
  /// The one way it fails is a retired name. Everything else it reads falls
  /// back to a default, because a typo in an interval costs a slideshow and
  /// not a library; a retired folder name is the setting that cannot be
  /// defaulted without silently moving photos.
  pub fn parse(
    arg_addr: Option<String>,
    get: impl Fn(&str) -> Option<String>,
  ) -> io::Result<Config> {
    // Before anything is derived: a unit that still names one of these is
    // pointing at a layout this build does not have, and every folder below
    // would then be a guess about what it meant.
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
    // A deployed binary is started with no arguments at all — a systemd
    // unit names the executable, not its command line — so the address
    // has to be reachable from the environment like everything else.
    let addr = arg_addr
      .or_else(|| get("PHOTO_ADDR"))
      .unwrap_or_else(|| "127.0.0.1:8124".to_string());
    let number = |name: &str, default: u64| {
      get(name)
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
    };
    // One setting, one folder. The three inside it are the layout and not
    // the operator's to spell out, so a drive mounted anywhere needs one line.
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

  /// The keepers: the folder walked for photos. Subfolders are walked
  /// recursively, and nothing outside this one is reachable, which is the
  /// whole of how a thumbnail cache stays out of the library.
  pub fn root(&self) -> PathBuf {
    self.library.join(FINAL)
  }

  /// Where the hide button moves a photo: a sibling of the keepers, so the
  /// rename that is a hide lands in the folder `photo-collect` reads, on the
  /// filesystem the keepers are already on. Siblings are one filesystem unless
  /// `exclude/` is itself mounted over, which is the only way a hide can fail.
  pub fn exclude(&self) -> PathBuf {
    self.library.join(EXCLUDE)
  }

  /// Where a tile's small copy is looked up, and what goes out over
  /// `/thumbs/<path>`. Absent is ordinary: a wall then draws the photos it
  /// already holds and only pays for them slower.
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

  /// A `get` over a fixed list of pairs, the same one `Config::parse` is
  /// handed by the environment.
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

  /// `argv_addr` is what was passed as the first command-line argument. Every
  /// test that goes through here builds a config; the one way `parse` refuses
  /// is tested with [`refused`] instead.
  fn parse_addr(
    argv_addr: Option<&str>,
    pairs: &[(&str, &str)],
  ) -> Config {
    Config::parse(argv_addr.map(str::to_string), look(pairs)).unwrap()
  }

  /// The error a retired name turns into. The startup line an operator reads
  /// *is* the thing under test, so these tests read its text rather than
  /// checking a flag somewhere.
  fn refused(pairs: &[(&str, &str)]) -> io::Error {
    Config::parse(None, look(pairs))
      .err()
      .expect("a retired name must not build a config")
  }

  #[test]
  fn defaults_fit_a_fullscreen_ipad() {
    let cfg = parse(&[]);
    // Loopback until told otherwise: an unconfigured server should not
    // publish the library to the network on its own.
    assert_eq!(cfg.addr, "127.0.0.1:8124");
    // One folder named, three folders derived. A relative library carries
    // its own folders, so a drive mounted anywhere travels intact.
    assert_eq!(cfg.library, PathBuf::from("library"));
    assert_eq!(cfg.root(), PathBuf::from("library/final"));
    // Beside the keepers rather than inside them, which is what stops a
    // hidden photo walking back in and a small copy looking like a keeper.
    assert_eq!(cfg.exclude(), PathBuf::from("library/exclude"));
    assert_eq!(cfg.thumbs(), PathBuf::from("library/thumbs"));
    assert_eq!(cfg.interval, Duration::from_secs(10));
    assert_eq!(cfg.pause, Duration::from_secs(120));
    // Unset, so each run picks its own order.
    assert_eq!(cfg.seed, None);
    assert_eq!(cfg.collect_db, None);
  }

  /// The layout this frame is built for: a `photo-collect` library, named by
  /// the one folder that holds it.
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

  /// The invariant every other claim here rests on: the three folders share
  /// a parent. That is what puts the cache and the put-away photos outside a
  /// walk that starts in `final/`, and what keeps the rename that is a hide
  /// beside the keepers rather than across a mount point.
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
    // A zero interval would spin the slideshow; one second is the floor.
    assert_eq!(cfg.interval, Duration::from_secs(1));
  }

  /// The upgrade path is a wall rather than a note: a deployed unit that keeps
  /// an old line stops at startup naming it, instead of serving photos while
  /// hiding them into a folder nobody chose. The value is quoted because an
  /// operator reading a journal line wants to see the line they wrote.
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

  /// Including the name that was retired *before* this layout: a unit old
  /// enough to carry `PHOTO_HIDDEN` would otherwise boot cheerfully and hide
  /// into a folder it was never pointed at.
  #[test]
  fn the_old_hide_folder_stops_the_frame_too() {
    let said =
      refused(&[("PHOTO_HIDDEN", "/mnt/photos/.hidden")]).to_string();
    assert!(said.starts_with("PHOTO_HIDDEN="), "{said}");
    assert!(said.contains("is retired"), "{said}");
  }

  /// A retired name is fatal even next to a correct `PHOTO_LIBRARY`. The run
  /// would work — the derived folders are the only ones the frame knows — and
  /// the dead line is a trap for whoever reads the unit next and believes it.
  #[test]
  fn a_leftover_line_is_fatal_next_to_the_new_one() {
    let said = refused(&[
      ("PHOTO_LIBRARY", "/mnt/photos"),
      ("PHOTO_THUMBS", "/mnt/photos/thumbs"),
    ])
    .to_string();
    assert!(said.starts_with("PHOTO_THUMBS="), "{said}");
  }

  /// A clean start is quiet: a library, and nothing retired.
  #[test]
  fn a_start_with_no_retired_name_builds() {
    let cfg = parse(&[("PHOTO_LIBRARY", "/mnt/photos")]);
    assert_eq!(cfg.root(), PathBuf::from("/mnt/photos/final"));
  }

  /// The wall is about the line, not the value: a retired name with nothing
  /// in it still stops the frame, because the next person to read the unit
  /// cannot tell an empty one from an inert one.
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
