use std::{
  env,
  path::{Path, PathBuf},
  time::Duration,
};

/// Settings read once at startup. All of it comes from the environment,
/// bar the address's optional command-line override, so the same binary
/// runs against any drive.
#[derive(Debug, Clone)]
pub struct Config {
  /// `host:port` to listen on: the first positional argument, or
  /// `PHOTO_ADDR`.
  pub addr: String,
  /// Root of the photo tree. Subfolders are walked recursively.
  pub root: PathBuf,
  /// Folder the hide button moves a photo into: the frame's word for
  /// `photo-collect`'s `exclude/`. A relative value lives inside the
  /// photo root; the default is a dotfolder, which the scan skips, so
  /// a photo put away never walks back in.
  pub exclude: PathBuf,
  /// Folder of small copies, served at `/thumbs/<path>`. A relative
  /// value lives inside the photo root, and `photo-collect` keeps it as
  /// a sibling of `final/` rather than inside it.
  ///
  /// Two things follow from the name, and the frame does both whether or
  /// not anyone sets this. The scan never walks it — a thumbnail is not a
  /// photograph, and the frame tells one by extension alone, so a root
  /// above `final/` and `thumbs/` would otherwise page several hundred
  /// small copies of every keeper past on the glass. And when the folder
  /// exists its contents are served to a display, which is what lets the
  /// wall fill tiles from a kilobyte instead of a megabyte.
  pub thumbs: PathBuf,
  /// How long a photo stays up before the slideshow moves on. Sent to
  /// every display on connect as its starting point.
  pub interval: Duration,
  /// How long a manual swipe keeps the slideshow paused.
  pub pause: Duration,
  /// Salt for the display order: same seed and tree, same order. Unset
  /// means a fresh seed each run, so a restart starts somewhere new;
  /// setting it pins the order.
  pub seed: Option<u64>,
}

/// Reports a setting that changed name, so an upgrade says so instead of
/// quietly disagreeing with the unit it boots under. An `Environment=`
/// line nobody reads is indistinguishable from one nobody set: the frame
/// keeps serving photos while the hide goes somewhere else entirely,
/// which is the one way a hide fails without a trace. Reported rather
/// than honoured — half a rename honoured is two names to learn.
fn renamed(get: impl Fn(&str) -> Option<String>) -> Option<String> {
  if get("PHOTO_EXCLUDE").is_some() {
    return None;
  }
  get("PHOTO_HIDDEN").map(|value| {
    format!("PHOTO_HIDDEN is now PHOTO_EXCLUDE; ignoring {value}")
  })
}

/// A folder named by the environment: taken as given when it is written
/// as an absolute path, and hung inside the photo root otherwise, so a
/// relative `PHOTO_EXCLUDE` or `PHOTO_THUMBS` travels with the drive.
fn under(
  root: &Path,
  value: Option<String>,
  default: &str,
) -> PathBuf {
  let path =
    PathBuf::from(value.unwrap_or_else(|| default.to_string()));
  if path.is_absolute() {
    path
  } else {
    root.join(path)
  }
}

impl Config {
  pub fn from_env() -> Config {
    let get = |name: &str| env::var(name).ok();
    // Printed here rather than in `main`, so the moved name lives next to
    // the settings it moves, and goes to stdout with the rest of the
    // startup lines a deployed frame leaves in its journal.
    if let Some(note) = renamed(get) {
      println!("warning: {note}");
    }
    Config::parse(env::args().nth(1), get)
  }

  /// Builds a config from an optional address argument and a name lookup.
  /// Kept apart from the environment so the defaults are testable without
  /// touching global state.
  pub fn parse(
    arg_addr: Option<String>,
    get: impl Fn(&str) -> Option<String>,
  ) -> Config {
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
    let root = PathBuf::from(
      get("PHOTO_ROOT").unwrap_or_else(|| "photos".to_string()),
    );
    // Both of the folders the frame reaches for outside the plain walk
    // follow the same rule: absolute when written that way, inside the
    // root otherwise.
    let exclude = under(&root, get("PHOTO_EXCLUDE"), ".hidden");
    let thumbs = under(&root, get("PHOTO_THUMBS"), "thumbs");
    Config {
      addr,
      root,
      exclude,
      thumbs,
      interval: Duration::from_secs(
        number("PHOTO_INTERVAL", 10).max(1),
      ),
      pause: Duration::from_secs(number("PHOTO_PAUSE", 120)),
      seed: get("PHOTO_SEED").and_then(|value| value.parse().ok()),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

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

  /// `argv_addr` is what was passed as the first command-line argument.
  fn parse_addr(
    argv_addr: Option<&str>,
    pairs: &[(&str, &str)],
  ) -> Config {
    Config::parse(argv_addr.map(str::to_string), look(pairs))
  }

  #[test]
  fn defaults_fit_a_fullscreen_ipad() {
    let cfg = parse(&[]);
    // Loopback until told otherwise: an unconfigured server should not
    // publish the library to the network on its own.
    assert_eq!(cfg.addr, "127.0.0.1:8124");
    assert_eq!(cfg.root, PathBuf::from("photos"));
    // Inside the tree, so a photo put away travels with the drive, and
    // a dotfolder, so the scan never picks it up again.
    assert_eq!(cfg.exclude, PathBuf::from("photos/.hidden"));
    // Same rule for the thumbnails: a name of its own, inside the root,
    // so an unconfigured frame still refuses to walk a `thumbs/` folder
    // it happens to find in its tree.
    assert_eq!(cfg.thumbs, PathBuf::from("photos/thumbs"));
    assert_eq!(cfg.interval, Duration::from_secs(10));
    assert_eq!(cfg.pause, Duration::from_secs(120));
    // Unset, so each run picks its own order.
    assert_eq!(cfg.seed, None);
  }

  #[test]
  fn reads_overrides() {
    let cfg = parse(&[
      ("PHOTO_ROOT", "/mnt/photos/final"),
      ("PHOTO_EXCLUDE", "away"),
      // The photo-collect layout: the thumbnails are a sibling of the
      // root rather than inside it, which only an absolute path says.
      ("PHOTO_THUMBS", "/mnt/photos/thumbs"),
      ("PHOTO_INTERVAL", "3"),
      ("PHOTO_PAUSE", "30"),
      ("PHOTO_SEED", "42"),
    ]);
    assert_eq!(cfg.root, PathBuf::from("/mnt/photos/final"));
    assert_eq!(
      cfg.exclude,
      PathBuf::from("/mnt/photos/final/away"),
      "a relative exclude folder lives inside the tree"
    );
    assert_eq!(
      cfg.thumbs,
      PathBuf::from("/mnt/photos/thumbs"),
      "an absolute one stays where it was written"
    );
    assert_eq!(cfg.interval, Duration::from_secs(3));
    assert_eq!(cfg.pause, Duration::from_secs(30));
    assert_eq!(cfg.seed, Some(42));
  }

  #[test]
  fn unusable_numbers_keep_defaults() {
    let cfg = parse(&[("PHOTO_INTERVAL", "0")]);
    // A zero interval would spin the slideshow; one second is the floor.
    assert_eq!(cfg.interval, Duration::from_secs(1));
  }

  /// A systemd unit names the executable and carries no command line, so
  /// a deployed server has to be able to hear its address from here.
  #[test]
  fn an_absolute_exclude_folder_stays_where_it_says() {
    let cfg = parse(&[("PHOTO_EXCLUDE", "/mnt/photos/exclude")]);
    assert_eq!(cfg.exclude, PathBuf::from("/mnt/photos/exclude"));
  }

  /// The upgrade path: a deployed unit keeps its old `Environment=` line,
  /// and the frame has to say the name moved instead of hiding photos
  /// somewhere the operator never asked for.
  #[test]
  fn an_old_name_is_reported_as_moved() {
    let note =
      renamed(look(&[("PHOTO_HIDDEN", "/mnt/photos/exclude")]));
    assert_eq!(
      note,
      Some(
        "PHOTO_HIDDEN is now PHOTO_EXCLUDE; ignoring /mnt/photos/exclude"
          .to_string()
      ),
      "the notice names both spellings and the value it is dropping"
    );
  }

  #[test]
  fn a_setting_under_its_new_name_says_nothing() {
    assert_eq!(
      renamed(look(&[
        ("PHOTO_HIDDEN", "away"),
        ("PHOTO_EXCLUDE", "/mnt/photos/exclude")
      ])),
      None,
      "a unit that carries both has already moved"
    );
    assert_eq!(
      renamed(look(&[])),
      None,
      "and a clean start is silent"
    );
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
