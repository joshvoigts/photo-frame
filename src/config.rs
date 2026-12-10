use std::{env, path::PathBuf, time::Duration};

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
  /// Folder the hide button moves a photo into. A relative value is
  /// inside the photo root; the default is a dotfolder, which the scan
  /// skips, so hidden photos never come back.
  pub hidden: PathBuf,
  /// Size every photo is rendered at, in pixels.
  pub width: u32,
  pub height: u32,
  /// JPEG quality of the rendered frame, 1-100.
  pub quality: u8,
  /// How long a photo stays up before the slideshow moves on.
  pub interval: Duration,
  /// How long a manual swipe keeps the slideshow paused.
  pub pause: Duration,
  /// Salt for the display order: same seed and tree, same order. Unset
  /// means a fresh seed each run, so a restart starts somewhere new;
  /// setting it pins the order.
  pub seed: Option<u64>,
}

impl Config {
  pub fn from_env() -> Config {
    Config::parse(env::args().nth(1), |name| env::var(name).ok())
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
    let hidden = {
      let path = PathBuf::from(
        get("PHOTO_HIDDEN").unwrap_or_else(|| ".hidden".to_string()),
      );
      if path.is_absolute() {
        path
      } else {
        root.join(path)
      }
    };
    Config {
      addr,
      root,
      hidden,
      // The frame size and quality are the whole transfer cost: one
      // slide is a single JPEG of width x height pixels.
      width: number("PHOTO_WIDTH", 1024).clamp(1, 4096) as u32,
      height: number("PHOTO_HEIGHT", 768).clamp(1, 4096) as u32,
      quality: number("PHOTO_QUALITY", 92).clamp(1, 100) as u8,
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

  /// `argv_addr` is what was passed as the first command-line argument.
  fn parse_addr(
    argv_addr: Option<&str>,
    pairs: &[(&str, &str)],
  ) -> Config {
    Config::parse(argv_addr.map(str::to_string), |name| {
      pairs
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| (*value).to_string())
    })
  }

  #[test]
  fn defaults_fit_a_fullscreen_ipad() {
    let cfg = parse(&[]);
    // Loopback until told otherwise: an unconfigured server should not
    // publish the library to the network on its own.
    assert_eq!(cfg.addr, "127.0.0.1:8124");
    assert_eq!(cfg.root, PathBuf::from("photos"));
    // Inside the tree, so hidden photos travel with the drive, and a
    // dotfolder, so the scan never picks them up again.
    assert_eq!(cfg.hidden, PathBuf::from("photos/.hidden"));
    assert_eq!((cfg.width, cfg.height), (1024, 768));
    assert_eq!(cfg.quality, 92);
    assert_eq!(cfg.interval, Duration::from_secs(10));
    assert_eq!(cfg.pause, Duration::from_secs(120));
    // Unset, so each run picks its own order.
    assert_eq!(cfg.seed, None);
  }

  #[test]
  fn reads_overrides() {
    let cfg = parse(&[
      ("PHOTO_ROOT", "/mnt/photos"),
      ("PHOTO_HIDDEN", "away"),
      ("PHOTO_WIDTH", "800"),
      ("PHOTO_QUALITY", "70"),
      ("PHOTO_INTERVAL", "3"),
      ("PHOTO_PAUSE", "30"),
      ("PHOTO_SEED", "42"),
    ]);
    assert_eq!(cfg.root, PathBuf::from("/mnt/photos"));
    assert_eq!(
      cfg.hidden,
      PathBuf::from("/mnt/photos/away"),
      "a relative hidden folder lives inside the tree"
    );
    assert_eq!((cfg.width, cfg.height), (800, 768));
    assert_eq!(cfg.quality, 70);
    assert_eq!(cfg.interval, Duration::from_secs(3));
    assert_eq!(cfg.pause, Duration::from_secs(30));
    assert_eq!(cfg.seed, Some(42));
  }

  #[test]
  fn unusable_numbers_keep_defaults() {
    let cfg =
      parse(&[("PHOTO_WIDTH", "wide"), ("PHOTO_INTERVAL", "0")]);
    assert_eq!(cfg.width, 1024);
    // A zero interval would spin the slideshow; one second is the floor.
    assert_eq!(cfg.interval, Duration::from_secs(1));
  }

  #[test]
  fn quality_stays_encodable() {
    assert_eq!(parse(&[("PHOTO_QUALITY", "0")]).quality, 1);
    assert_eq!(parse(&[("PHOTO_QUALITY", "500")]).quality, 100);
  }

  /// A systemd unit names the executable and carries no command line, so
  /// a deployed server has to be able to hear its address from here.
  #[test]
  fn an_absolute_hidden_folder_stays_where_it_says() {
    let cfg = parse(&[("PHOTO_HIDDEN", "/mnt/trash")]);
    assert_eq!(cfg.hidden, PathBuf::from("/mnt/trash"));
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
