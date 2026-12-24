use std::sync::LazyLock;

/// Frequent diagnostics are opt-in with `PHOTO_DEBUG`.
static DEBUG: LazyLock<bool> = LazyLock::new(|| {
  std::env::var("PHOTO_DEBUG")
    .map(|value| !value.is_empty() && value != "0")
    .unwrap_or(false)
});

pub fn enabled() -> bool {
  *DEBUG
}

/// Prints a diagnostic line to stdout when `PHOTO_DEBUG` is set.
macro_rules! debug {
  ($($arg:tt)*) => {
    if $crate::log::enabled() {
      println!($($arg)*);
    }
  };
}
