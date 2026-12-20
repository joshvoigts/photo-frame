use std::sync::LazyLock;

/// Runtime diagnostics stay off unless `PHOTO_DEBUG` is set, so a frame
/// left running for months does not fill its journal one slide at a
/// time. The flag is read once, from whichever task asks first.
///
/// It is for what is ordinary and frequent and would otherwise be an
/// error line: a hide, a want whose photo left the library mid-read, a
/// folder the walk refused to descend into.
static DEBUG: LazyLock<bool> = LazyLock::new(|| {
  std::env::var("PHOTO_DEBUG")
    .map(|value| !value.is_empty() && value != "0")
    .unwrap_or(false)
});

/// True when diagnostics should be printed.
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
