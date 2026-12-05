use std::{env, path::PathBuf, time::Duration};

/// Settings read once at startup. Everything but the address comes from
/// the environment, so the same binary runs against any drive.
#[derive(Debug, Clone)]
pub struct Config {
  /// `host:port` to listen on; the first positional argument.
  pub addr: String,
  /// Root of the photo tree. Subfolders are walked recursively.
  pub root: PathBuf,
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
    Config::parse(
      env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:8124".to_string()),
      |name| env::var(name).ok(),
    )
  }

  /// Builds a config from a name lookup. Kept apart from the environment
  /// so the defaults are testable without touching global state.
  pub fn parse(
    addr: String,
    get: impl Fn(&str) -> Option<String>,
  ) -> Config {
    let number = |name: &str, default: u64| {
      get(name)
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
    };
    Config {
      addr,
      root: PathBuf::from(
        get("PHOTO_ROOT").unwrap_or_else(|| "photos".to_string()),
      ),
      // The frame size and quality are the whole transfer cost: one
      // slide is a single JPEG of width x height pixels.
      width: number("PHOTO_WIDTH", 1024).clamp(1, 4096) as u32,
      height: number("PHOTO_HEIGHT", 768).clamp(1, 4096) as u32,
      quality: number("PHOTO_QUALITY", 85).clamp(1, 100) as u8,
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
    Config::parse("0.0.0.0:1".to_string(), |name| {
      pairs
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| (*value).to_string())
    })
  }

  #[test]
  fn defaults_fit_a_fullscreen_ipad() {
    let cfg = parse(&[]);
    assert_eq!(cfg.root, PathBuf::from("photos"));
    assert_eq!((cfg.width, cfg.height), (1024, 768));
    assert_eq!(cfg.quality, 85);
    assert_eq!(cfg.interval, Duration::from_secs(10));
    assert_eq!(cfg.pause, Duration::from_secs(120));
    // Unset, so each run picks its own order.
    assert_eq!(cfg.seed, None);
  }

  #[test]
  fn reads_overrides() {
    let cfg = parse(&[
      ("PHOTO_ROOT", "/mnt/photos"),
      ("PHOTO_WIDTH", "800"),
      ("PHOTO_QUALITY", "70"),
      ("PHOTO_INTERVAL", "3"),
      ("PHOTO_PAUSE", "30"),
      ("PHOTO_SEED", "42"),
    ]);
    assert_eq!(cfg.root, PathBuf::from("/mnt/photos"));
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
}
