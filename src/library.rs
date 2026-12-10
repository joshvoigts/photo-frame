use std::{
  collections::hash_map::RandomState,
  fs,
  hash::{BuildHasher, Hasher},
  io::{self, Error, ErrorKind},
  path::{Path, PathBuf},
};

/// Extensions the decoder handles; anything else in the tree is skipped.
const EXTENSIONS: [&str; 5] = ["jpg", "jpeg", "png", "webp", "gif"];

/// Depth cap for the walk. Symlinked folders can point anywhere, and one
/// pointing at its own parent would otherwise recurse forever.
const MAX_DEPTH: usize = 8;

/// The photo tree in display order.
///
/// The order is deterministic but random-looking: each photo sits
/// wherever a hash of its path lands, rather than where a shuffle or a
/// timestamp put it. The same seed and the same tree always yield the
/// same order — wherever it is mounted — so paging back and forth always
/// finds the photo that was showing, and adding a photo only inserts it:
/// every other photo keeps its relative place. A seed drawn at startup
/// gives each run a different order; `PHOTO_SEED` pins it.
pub struct Library {
  root: PathBuf,
  photos: Vec<PathBuf>,
}

impl Library {
  /// Walks `root` for photos and sorts them into display order. `hidden`
  /// is skipped even when it sits inside the tree under a name that is not
  /// a dotfolder, so photos put away are never scanned back in.
  pub fn scan(
    root: &Path,
    seed: u64,
    hidden: &Path,
  ) -> io::Result<Library> {
    if !root.is_dir() {
      return Err(Error::new(
        ErrorKind::NotFound,
        format!("{} is not a directory", root.display()),
      ));
    }
    let mut photos = Vec::new();
    walk(root, 0, hidden, &mut photos);
    let mut keyed: Vec<(u64, PathBuf)> = photos
      .into_iter()
      .map(|path| {
        // Hash the path relative to the root, so the order depends on
        // what the tree holds rather than on where it is mounted.
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let hash = key(relative, seed);
        (hash, path)
      })
      .collect();
    // Hash first, path only to settle a hash collision.
    keyed.sort();
    Ok(Library {
      root: root.to_path_buf(),
      photos: keyed.into_iter().map(|(_, path)| path).collect(),
    })
  }

  pub fn len(&self) -> usize {
    self.photos.len()
  }

  pub fn is_empty(&self) -> bool {
    self.photos.is_empty()
  }

  /// Path of the photo at `index`, which the caller keeps in range.
  pub fn path(&self, index: usize) -> &Path {
    &self.photos[index]
  }

  /// Path of the photo at `index` relative to the root, for showing on
  /// screen. The same spelling wherever the tree is mounted, and lossy
  /// because a photo with an odd name should still display.
  pub fn name(&self, index: usize) -> String {
    let path = &self.photos[index];
    path
      .strip_prefix(&self.root)
      .unwrap_or(path)
      .to_string_lossy()
      .into_owned()
  }

  /// Drops the photo at `index`, which the caller keeps in range. The
  /// position now holds the photo that followed it, and every later
  /// photo shifts down one, so callers must not reuse cached positions.
  pub fn remove(&mut self, index: usize) {
    self.photos.remove(index);
  }
}

fn walk(
  dir: &Path,
  depth: usize,
  hidden: &Path,
  out: &mut Vec<PathBuf>,
) {
  if depth > MAX_DEPTH {
    return;
  }
  // An unreadable subfolder is skipped, not fatal: a photo tree should
  // still display the parts of itself it can read.
  let Ok(entries) = fs::read_dir(dir) else {
    return;
  };
  for entry in entries.flatten() {
    // Dotfiles and dotfolders are never photos: thumbnails, resource
    // forks, sync metadata.
    if entry.file_name().to_string_lossy().starts_with('.') {
      continue;
    }
    let path = entry.path();
    // metadata() follows symlinks, so a linked photo folder works too.
    let Ok(meta) = fs::metadata(&path) else {
      continue;
    };
    if meta.is_dir() {
      // Compared by canonical path so the spelling of PHOTO_ROOT and
      // PHOTO_HIDDEN does not matter.
      if same_dir(&path, hidden) {
        continue;
      }
      walk(&path, depth + 1, hidden, out);
    } else if meta.is_file() && is_photo(&path) {
      out.push(path);
    }
  }
}

/// True when both paths name the same folder. Canonicalize where the
/// filesystem allows it, and fall back to the spelling.
fn same_dir(a: &Path, b: &Path) -> bool {
  match (fs::canonicalize(a), fs::canonicalize(b)) {
    (Ok(a), Ok(b)) => a == b,
    _ => a == b,
  }
}

fn is_photo(path: &Path) -> bool {
  let Some(ext) = path.extension().and_then(|ext| ext.to_str())
  else {
    return false;
  };
  let ext = ext.to_ascii_lowercase();
  EXTENSIONS.contains(&ext.as_str())
}

/// A seed for the display order when none was configured.
///
/// `RandomState` is seeded from the OS, so this differs every run: the
/// slideshow starts on a different photo each time the server comes up,
/// while the order inside that run stays fixed. Print it and set
/// `PHOTO_SEED` to it to get that order back.
pub fn random_seed() -> u64 {
  RandomState::new().build_hasher().finish()
}

/// FNV-1a over the seed then the whole path. Cheap, identical on every
/// platform and every run, and it scatters neighbours (`IMG_0001`,
/// `IMG_0002`) across the whole order instead of leaving them adjacent.
/// `path` is relative to the photo root, so a drive mounted somewhere
/// else keeps its order.
fn key(path: &Path, seed: u64) -> u64 {
  let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
  let path = path.to_string_lossy();
  let bytes = seed.to_le_bytes().into_iter().chain(path.bytes());
  for byte in bytes {
    hash ^= u64::from(byte);
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
  }
  hash
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A fresh scratch directory, named after the test so parallel tests
  /// cannot collide.
  fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
      .join(format!("photo-frame-lib-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
  }

  fn touch(dir: &Path, name: &str) {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
      fs::create_dir_all(parent).unwrap();
    }
    fs::write(&path, b"x").unwrap();
  }

  fn names(library: &Library) -> Vec<PathBuf> {
    (0..library.len())
      .map(|index| library.path(index).to_path_buf())
      .collect()
  }

  /// Scans with a hidden folder no test has to create; the scan's own
  /// dotfolder rule covers it either way.
  fn scan(dir: &Path, seed: u64) -> io::Result<Library> {
    Library::scan(dir, seed, &dir.join(".hidden"))
  }

  #[test]
  fn walks_subfolders_and_ignores_other_files() {
    let dir = scratch("walk");
    touch(&dir, "one.jpg");
    touch(&dir, "trip/two.PNG");
    touch(&dir, "trip/2019/deep/three.jpeg");
    touch(&dir, "trip/notes.txt");
    touch(&dir, "trip/clip.mp4");
    touch(&dir, ".thumbnails/hidden.jpg");
    let library = scan(&dir, 0).unwrap();
    assert_eq!(library.len(), 3, "only the three photos count");
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn order_is_the_same_on_every_scan() {
    let dir = scratch("stable");
    for index in 0..12 {
      touch(&dir, &format!("img{index}.jpg"));
    }
    let first = names(&scan(&dir, 7).unwrap());
    let second = names(&scan(&dir, 7).unwrap());
    assert_eq!(first, second);
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn names_are_relative_to_the_root() {
    let dir = scratch("names");
    touch(&dir, "trip/beach.jpg");
    let library = scan(&dir, 0).unwrap();
    assert_eq!(library.name(0), "trip/beach.jpg");
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn the_hidden_folder_is_not_scanned_back_in() {
    let dir = scratch("hidden");
    touch(&dir, "keep.jpg");
    touch(&dir, "away/put.jpg");
    let library = Library::scan(&dir, 0, &dir.join("away")).unwrap();
    assert_eq!(
      library.len(),
      1,
      "a hidden folder is never a photo source"
    );
    assert_eq!(library.name(0), "keep.jpg");
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn removing_a_photo_keeps_the_rest_in_order() {
    let dir = scratch("remove");
    for index in 0..5 {
      touch(&dir, &format!("img{index}.jpg"));
    }
    let mut library = scan(&dir, 0).unwrap();
    let before = names(&library);
    library.remove(2);
    let after = names(&library);
    let expected: Vec<PathBuf> = before
      .into_iter()
      .enumerate()
      .filter(|(index, _)| *index != 2)
      .map(|(_, path)| path)
      .collect();
    assert_eq!(after, expected, "the photo after the gap moves up");
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_new_photo_only_inserts_itself() {
    let dir = scratch("insert");
    for index in 0..12 {
      touch(&dir, &format!("img{index}.jpg"));
    }
    let before = names(&scan(&dir, 3).unwrap());
    touch(&dir, "img99.jpg");
    let after = names(&scan(&dir, 3).unwrap());
    let kept: Vec<PathBuf> = after
      .into_iter()
      .filter(|path| before.contains(path))
      .collect();
    assert_eq!(kept, before, "existing photos keep their order");
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_drawn_seed_is_fresh_each_call() {
    // Two runs of the server must not land on the same order.
    assert_ne!(random_seed(), random_seed());
  }

  #[test]
  fn seed_changes_the_order() {
    let dir = scratch("seed");
    for index in 0..12 {
      touch(&dir, &format!("img{index}.jpg"));
    }
    let first = names(&scan(&dir, 0).unwrap());
    let second = names(&scan(&dir, 1).unwrap());
    assert_ne!(first, second);
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn the_order_does_not_depend_on_the_root_spelling() {
    let dir = scratch("mount");
    for index in 0..12 {
      touch(&dir, &format!("img{index}.jpg"));
    }
    let direct = scan(&dir, 5).unwrap();
    let dotted = scan(&dir.join("."), 5).unwrap();
    let files = |library: &Library| -> Vec<String> {
      (0..library.len())
        .map(|index| {
          let name = library.path(index).file_name().unwrap();
          name.to_string_lossy().into_owned()
        })
        .collect()
    };
    assert_eq!(files(&direct), files(&dotted));
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_missing_root_is_an_error() {
    let dir = scratch("missing");
    let gone = dir.join("nope");
    assert!(scan(&gone, 0).is_err());
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn only_photo_extensions_count() {
    assert!(is_photo(Path::new("a/b/c.JPG")));
    assert!(is_photo(Path::new("c.webp")));
    assert!(!is_photo(Path::new("c.jpg.txt")));
    assert!(!is_photo(Path::new("noext")));
  }
}
