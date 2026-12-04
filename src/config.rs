use std::{env, path::PathBuf, time::Duration};

/// Settings read once at startup. Everything comes from the environment,
/// so the same binary runs against any drive and any display.
#[derive(Debug, Clone)]
pub struct Config {
  /// Host to listen on. `0.0.0.0` serves other devices on the network;
  /// `127.0.0.1` only this machine.
  pub host: String,
  /// Port to listen on.
  pub port: u16,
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
  /// Salt for the display order: same seed and tree, same order.
  pub seed: u64,
}

impl Config {
  pub fn from_env() -> Config {
    Config::parse(|name| env::var(name).ok())
  }

  /// Builds a config from a name lookup. Kept apart from the environment
  /// so the defaults are testable without touching global state.
  pub fn parse(get: impl Fn(&str) -> Option<String>) -> Config {
    let number = |name: &str, default: u64| {
      get(name)
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
    };
    Config {
      host: get("PHOTO_HOST")
        .unwrap_or_else(|| "127.0.0.1".to_string()),
      port: number("PHOTO_PORT", 8124).clamp(0, 65535) as u16,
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
      seed: number("PHOTO_SEED", 0),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn parse(pairs: &[(&str, &str)]) -> Config {
    Config::parse(|name| {
      pairs
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| (*value).to_string())
    })
  }

  #[test]
  fn defaults_fit_a_fullscreen_ipad() {
    let cfg = parse(&[]);
    assert_eq!(cfg.host, "127.0.0.1");
    assert_eq!(cfg.port, 8124);
    assert_eq!(cfg.root, PathBuf::from("photos"));
    assert_eq!((cfg.width, cfg.height), (1024, 768));
    assert_eq!(cfg.quality, 85);
    assert_eq!(cfg.interval, Duration::from_secs(10));
    assert_eq!(cfg.pause, Duration::from_secs(120));
    assert_eq!(cfg.seed, 0);
  }

  #[test]
  fn reads_overrides() {
    let cfg = parse(&[
      ("PHOTO_HOST", "0.0.0.0"),
      ("PHOTO_PORT", "9000"),
      ("PHOTO_ROOT", "/mnt/photos"),
      ("PHOTO_WIDTH", "800"),
      ("PHOTO_QUALITY", "70"),
      ("PHOTO_INTERVAL", "3"),
      ("PHOTO_PAUSE", "30"),
      ("PHOTO_SEED", "42"),
    ]);
    assert_eq!(cfg.host, "0.0.0.0");
    assert_eq!(cfg.port, 9000);
    assert_eq!(cfg.root, PathBuf::from("/mnt/photos"));
    assert_eq!((cfg.width, cfg.height), (800, 768));
    assert_eq!(cfg.quality, 70);
    assert_eq!(cfg.interval, Duration::from_secs(3));
    assert_eq!(cfg.pause, Duration::from_secs(30));
    assert_eq!(cfg.seed, 42);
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
  fn the_port_stays_bindable() {
    assert_eq!(parse(&[("PHOTO_PORT", "eighty")]).port, 8124);
    assert_eq!(parse(&[("PHOTO_PORT", "70000")]).port, 65535);
    assert_eq!(parse(&[("PHOTO_PORT", "0")]).port, 0);
  }

  #[test]
  fn quality_stays_encodable() {
    assert_eq!(parse(&[("PHOTO_QUALITY", "0")]).quality, 1);
    assert_eq!(parse(&[("PHOTO_QUALITY", "500")]).quality, 100);
  }
}
