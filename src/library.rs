use std::{
  collections::hash_map::RandomState,
  fs,
  hash::{BuildHasher, Hasher},
  io::{self, Error, ErrorKind},
  path::{Path, PathBuf},
};

const EXTENSIONS: [&str; 4] = ["jpg", "jpeg", "png", "gif"];

// Bound recursion through symlinked folders.
const MAX_DEPTH: usize = 8;

/// A scanned photo and its id for this process.
pub struct Photo {
  pub id: u32,
  pub path: PathBuf,
  pub canonical_path: PathBuf,
}

/// An owned snapshot for metadata searches.
pub struct SearchPhoto {
  pub id: u32,
  pub path: PathBuf,
  pub canonical_path: PathBuf,
  pub name: String,
}

/// Photos in deterministic display order.
pub struct Library {
  root: PathBuf,
  photos: Vec<Photo>,
}

impl Library {
  /// Scan photos below `root`, skipping dotfiles and unsupported files.
  pub fn scan(root: &Path, seed: u64) -> io::Result<Library> {
    if !root.is_dir() {
      return Err(Error::new(
        ErrorKind::NotFound,
        format!("{} is not a directory", root.display()),
      ));
    }
    let mut photos = Vec::new();
    walk(root, 0, &mut photos);
    let mut keyed: Vec<(u64, PathBuf, PathBuf)> = photos
      .into_iter()
      .map(|path| {
        // Mount point does not affect the order.
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let hash = key(relative, seed);
        let canonical_path =
          fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        (hash, path, canonical_path)
      })
      .collect();
    keyed.sort();
    Ok(Library {
      root: root.to_path_buf(),
      photos: keyed
        .into_iter()
        .enumerate()
        .map(|(id, (_, path, canonical_path))| Photo {
          id: id as u32,
          path,
          canonical_path,
        })
        .collect(),
    })
  }

  pub fn len(&self) -> usize {
    self.photos.len()
  }

  pub fn path(&self, index: usize) -> &Path {
    &self.photos[index].path
  }

  pub fn name(&self, index: usize) -> String {
    let path = &self.photos[index].path;
    path
      .strip_prefix(&self.root)
      .unwrap_or(path)
      .to_string_lossy()
      .into_owned()
  }

  /// All photos as `(id, relative name)` in display order.
  pub fn listing(&self) -> Vec<(u32, String)> {
    (0..self.photos.len())
      .map(|index| (self.photos[index].id, self.name(index)))
      .collect()
  }

  pub fn search_photos(&self) -> Vec<SearchPhoto> {
    (0..self.photos.len())
      .map(|index| SearchPhoto {
        id: self.photos[index].id,
        path: self.photos[index].path.clone(),
        canonical_path: self.photos[index].canonical_path.clone(),
        name: self.name(index),
      })
      .collect()
  }

  /// Find a photo's current position by id.
  pub fn position_of(&self, id: u32) -> Option<usize> {
    self.photos.iter().position(|photo| photo.id == id)
  }

  pub fn remove(&mut self, index: usize) {
    self.photos.remove(index);
  }
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
  if depth > MAX_DEPTH {
    debug!(
      "{} is deeper than {MAX_DEPTH}; stopping here",
      dir.display()
    );
    return;
  }
  let Ok(entries) = fs::read_dir(dir) else {
    return;
  };
  for entry in entries.flatten() {
    if entry.file_name().to_string_lossy().starts_with('.') {
      continue;
    }
    let path = entry.path();
    let Ok(meta) = fs::metadata(&path) else {
      continue;
    };
    if meta.is_dir() {
      walk(&path, depth + 1, out);
    } else if meta.is_file() && is_photo(&path) {
      out.push(path);
    }
  }
}

pub(crate) fn is_photo(path: &Path) -> bool {
  let Some(ext) = path.extension().and_then(|ext| ext.to_str())
  else {
    return false;
  };
  let ext = ext.to_ascii_lowercase();
  EXTENSIONS.contains(&ext.as_str())
}

/// Map a keeper name to its thumbnail name.
pub(crate) fn thumb_name(name: &str) -> String {
  let folder = name.rfind('/').map(|at| at + 1).unwrap_or(0);
  let (folder, file) = name.split_at(folder);
  match file.rfind('.') {
    Some(dot) if dot > 0 => format!("{folder}{}.jpg", &file[..dot]),
    _ => name.to_string(),
  }
}

/// Generate a fresh order seed.
pub fn random_seed() -> u64 {
  RandomState::new().build_hasher().finish()
}

/// Hash the seed and relative path into a stable display order.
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

  fn scan(dir: &Path, seed: u64) -> io::Result<Library> {
    Library::scan(dir, seed)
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

  #[cfg(unix)]
  #[test]
  fn search_paths_are_canonical_without_changing_serving_paths() {
    let dir = scratch("canonical-search");
    let root = dir.join("final");
    let target = dir.join("target");
    touch(&target, "photo.jpg");
    fs::create_dir_all(&root).unwrap();
    let linked = root.join("linked.jpg");
    std::os::unix::fs::symlink(target.join("photo.jpg"), &linked)
      .unwrap();

    let root = fs::canonicalize(root).unwrap();
    let photo = fs::canonicalize(target.join("photo.jpg")).unwrap();
    let library = Library::scan(&root, 0).unwrap();
    let index = (0..library.len())
      .find(|&index| library.name(index) == "linked.jpg")
      .unwrap();
    let scanned = root.join("linked.jpg");
    assert_eq!(library.path(index), scanned.as_path());
    let search = library.search_photos();
    assert_eq!(search[index].path, scanned);
    assert_eq!(search[index].canonical_path, photo);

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
  fn the_tile_name_is_the_keepers_name_with_a_jpg_on_it() {
    for (keeper, tile) in [
      (
        "20240714-143022_a1b2c3d4.jpg",
        "20240714-143022_a1b2c3d4.jpg",
      ),
      (
        "20240714-143022_a1b2c3d4-2.jpg",
        "20240714-143022_a1b2c3d4-2.jpg",
      ),
      ("IMG_4000.png", "IMG_4000.jpg"),
      ("IMG_4000.JPG", "IMG_4000.jpg"),
      (".keep.jpg", ".keep.jpg"),
      ("a photo with spaces.jpeg", "a photo with spaces.jpg"),
    ] {
      assert_eq!(thumb_name(keeper), tile, "{keeper}");
    }
    assert_eq!(thumb_name("trip/beach.png"), "trip/beach.jpg");
  }

  #[test]
  fn the_walk_only_sees_the_folder_it_is_handed() {
    let dir = scratch("layout");
    touch(&dir, "final/keeper.jpg");
    touch(&dir, "final/trip/deep.jpg");
    touch(&dir, "thumbs/keeper.jpg");
    touch(&dir, "exclude/put.jpg");
    let library = scan(&dir.join("final"), 0).unwrap();
    let mut found: Vec<String> =
      (0..library.len()).map(|i| library.name(i)).collect();
    found.sort();
    assert_eq!(
      found,
      ["keeper.jpg", "trip/deep.jpg"],
      "the keepers, named relative to them, and nothing else"
    );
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
  fn every_photo_is_numbered_once_and_the_number_stays_its_own() {
    let dir = scratch("ids");
    for index in 0..5 {
      touch(&dir, &format!("img{index}.jpg"));
    }
    let mut library = scan(&dir, 0).unwrap();
    let listing = library.listing();
    let ids: Vec<u32> = listing.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, vec![0, 1, 2, 3, 4], "numbered in display order");
    let before: Vec<String> =
      listing.iter().map(|(_, name)| name.clone()).collect();
    for (place, (id, name)) in listing.iter().enumerate() {
      assert_eq!(&library.name(place), name);
      assert_eq!(library.position_of(*id), Some(place));
    }
    library.remove(2);
    assert_eq!(
      library.position_of(2),
      None,
      "a number is not reissued to whoever moves up"
    );
    assert_eq!(library.position_of(3), Some(2), "positions do shift");
    let after: Vec<String> = library
      .listing()
      .iter()
      .map(|(_, name)| name.clone())
      .collect();
    let expected: Vec<String> = before
      .iter()
      .enumerate()
      .filter(|(place, _)| *place != 2)
      .map(|(_, name)| name.clone())
      .collect();
    assert_eq!(
      after, expected,
      "the rest stay in order under their own numbers"
    );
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
    assert!(!is_photo(Path::new("c.webp")));
    assert!(!is_photo(Path::new("c.jpg.txt")));
    assert!(!is_photo(Path::new("noext")));
  }
}
