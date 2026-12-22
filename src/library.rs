use std::{
  collections::hash_map::RandomState,
  fs,
  hash::{BuildHasher, Hasher},
  io::{self, Error, ErrorKind},
  path::{Path, PathBuf},
};

/// Extensions the decoder handles; anything else in the tree is skipped.
const EXTENSIONS: [&str; 4] = ["jpg", "jpeg", "png", "gif"];

/// Depth cap for the walk. Symlinked folders can point anywhere, and one
/// pointing at its own parent would otherwise recurse forever.
const MAX_DEPTH: usize = 8;

/// A photo and the number it answers to.
///
/// The number, not the position, is what a display speaks. Positions are the
/// server's business — they are where a photo sits in the display order — and
/// a display that reorders its own list of photos has no way to keep a
/// position honest, while a hide moves every position after the gap anyway.
/// So the wire says `id`, ids are handed out once at scan and never handed
/// out again, and a photo keeps the same number for as long as the process
/// that found it is running.
pub struct Photo {
  pub id: u32,
  /// The scanned spelling used for serving and hiding. In particular, keep
  /// a symlink's spelling here so its relative name and rename stay intact.
  pub path: PathBuf,
  /// Canonical spelling used as an alternate key for photo-collect's
  /// `out_path` caption rows. Derived once at scan, not resolved per search.
  pub canonical_path: PathBuf,
}

/// One photo in a search snapshot. The paths are cloned only when a search
/// is requested; the blocking search task then owns this snapshot and never
/// holds the gallery lock while reading a file. `path` is used for EXIF reads
/// and as photo-collect's directory-entry spelling; `canonical_path` is an
/// alternate caption key for symlinked photos.
pub struct SearchPhoto {
  pub id: u32,
  pub path: PathBuf,
  pub canonical_path: PathBuf,
  pub name: String,
}

/// The photo tree in display order.
///
/// The order is deterministic but random-looking: each photo sits
/// wherever a hash of its path lands, rather than where a shuffle or a
/// timestamp put it. The same seed and the same tree always yield the
/// same order — wherever it is mounted — so paging back and forth always
/// finds the photo that was showing, and adding a photo only inserts it:
/// every other photo keeps its relative place. A seed drawn at startup
/// gives each run a different order; `PHOTO_SEED` pins it.
///
/// That hashed order is only the *default*. Every photo's number and name go
/// out in the welcome, so a display can put the library in its own order —
/// oldest first, say — without the server holding an order per display or
/// one display disturbing another. This side keeps one order and answers
/// for it; the ordering is wherever the reading is.
pub struct Library {
  root: PathBuf,
  photos: Vec<Photo>,
}

impl Library {
  /// Walks `root` for photos and sorts them into display order.
  ///
  /// Dotfiles and dotfolders are left out, and so is everything this call is
  /// not aimed at: a library's other folders are siblings of the keepers, and
  /// [`crate::config::Config::root`] hands over the keeper folder alone. That
  /// is the whole of the exclusion, and it is deliberate that nothing here
  /// knows the names — a file gets one test, its extension, so a folder of
  /// small copies and a folder of put-away photos are indistinguishable from
  /// keepers once a walk is standing inside either.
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
        // Hash the path relative to the root, so the order depends on
        // what the tree holds rather than on where it is mounted.
        let relative = path.strip_prefix(root).unwrap_or(&path);
        let hash = key(relative, seed);
        let canonical_path =
          fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        (hash, path, canonical_path)
      })
      .collect();
    // Hash first, path only to settle a hash collision.
    keyed.sort();
    Ok(Library {
      root: root.to_path_buf(),
      // Numbered in display order, so the first photo of a fresh scan is 0.
      // Nothing ever hands a number out twice: a hidden photo takes its
      // number out of the world with it, which is what lets a display trust
      // a number it has already cached to mean that photo and nothing else.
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

  /// Path of the photo at `index`, which the caller keeps in range.
  pub fn path(&self, index: usize) -> &Path {
    &self.photos[index].path
  }

  /// Path of the photo at `index` relative to the root, for showing on
  /// screen. The same spelling wherever the tree is mounted, and lossy
  /// because a photo with an odd name should still display.
  pub fn name(&self, index: usize) -> String {
    let path = &self.photos[index].path;
    path
      .strip_prefix(&self.root)
      .unwrap_or(path)
      .to_string_lossy()
      .into_owned()
  }

  /// Every photo, numbered and named, in display order.
  ///
  /// This goes out in the welcome, and it is the whole reason a display can
  /// have its own order without the server having one per display: hand out
  /// the list and let wherever the reading is happen do the sorting. Two
  /// thousand photos is a hundred kilobytes of JSON once, on a local
  /// network, and it buys a wall that knows what it is looking at and a sort
  /// that never has to fetch a photo in order to name it.
  pub fn listing(&self) -> Vec<(u32, String)> {
    (0..self.photos.len())
      .map(|index| (self.photos[index].id, self.name(index)))
      .collect()
  }

  /// A consistent snapshot for an explicit caption search. Keeping this
  /// separate from `listing` means the normal welcome stays small and the
  /// search task can own its paths without borrowing the gallery across an
  /// await.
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

  /// Where `id` sits in the display order, if it is in the library at all.
  ///
  /// A linear walk on purpose: it runs once per want against a couple of
  /// thousand integer comparisons, and the file read that follows is five
  /// orders of magnitude more work. A side table would answer faster and
  /// would have to be rebuilt on every hide to stay truthful.
  pub fn position_of(&self, id: u32) -> Option<usize> {
    self.photos.iter().position(|photo| photo.id == id)
  }

  /// Drops the photo at `index`. The position now holds the photo that
  /// followed it, and every later photo shifts down one, so callers must
  /// not reuse cached positions — which is the whole reason the wire speaks
  /// ids. A number belongs to a photo; a position belongs to an order.
  pub fn remove(&mut self, index: usize) {
    self.photos.remove(index);
  }
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
  if depth > MAX_DEPTH {
    // Only audible to someone looking for it, because the alternative is
    // silence and the two failures look the same on the glass: a tree
    // deeper than the cap loses the photos below it, which is
    // indistinguishable from a drive that holds nothing.
    debug!(
      "{} is deeper than {MAX_DEPTH}; stopping here",
      dir.display()
    );
    return;
  }
  // An unreadable subfolder is skipped, not fatal: a photo tree should
  // still display the parts of itself it can read.
  let Ok(entries) = fs::read_dir(dir) else {
    return;
  };
  for entry in entries.flatten() {
    // Dotfiles and dotfolders are never photos: resource forks, sync
    // metadata, and whatever a scanner or an editor left behind.
    if entry.file_name().to_string_lossy().starts_with('.') {
      continue;
    }
    let path = entry.path();
    // metadata() follows symlinks, so a linked photo folder works too.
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

/// True for a file the frame will treat as a photograph. Shared with the
/// `/thumbs/` route so a thumbnail is only handed out under an extension
/// the scan would have taken in the first place.
pub(crate) fn is_photo(path: &Path) -> bool {
  let Some(ext) = path.extension().and_then(|ext| ext.to_str())
  else {
    return false;
  };
  let ext = ext.to_ascii_lowercase();
  EXTENSIONS.contains(&ext.as_str())
}

/// Where a photograph's small copy lives, given the photograph's own name.
///
/// The keeper's path, with its extension replaced by `.jpg`. That is how
/// `photo-collect` names the copies it writes, and the only mapping that
/// survives a tree with subfolders: `trip/beach.png` has its copy at
/// `trip/beach.jpg`, in the same place the hide button would put the keeper.
///
/// One function rather than a habit in two places, because making a copy and
/// serving a copy have to agree on the name or the wall shows nothing and the
/// log says nothing. A JPEG's copy is its keeper's own name — which is why the
/// arrangement looks obvious until a PNG turns up.
///
/// A keeper in a subfolder is this frame's alone to name: `photo-collect`'s `final/`
/// is flat and its fill pass does not recurse, so the two programs name a tile
/// identically wherever collect can produce one.
pub(crate) fn thumb_name(name: &str) -> String {
  // The folder stays; only the extension changes. `Path` could do this too and
  // would then hand back a separator for the host it ran on, which is not what
  // a URL path or the layout on disk is made of.
  let folder = name.rfind('/').map(|at| at + 1).unwrap_or(0);
  let (folder, file) = name.split_at(folder);
  match file.rfind('.') {
    // A leading dot is part of the name, not an extension: `.keep` keeps its
    // name and gains a `.jpg`, rather than becoming a file called `.jpg`.
    Some(dot) if dot > 0 => format!("{folder}{}.jpg", &file[..dot]),
    // A name with no extension would already have failed `is_photo`, and a
    // strange file is better answered with itself than with something nobody
    // asked for.
    _ => name.to_string(),
  }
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

  /// The keepers' folder is all a scan is ever handed, so the helper takes
  /// the same one argument the frame does.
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

    // Both the scan root and the expected target use their canonical spelling.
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

  /// The name rule, as the two programs write it. The same table lives in
  /// `photo-collect`'s `thumbs::tests`, and the two are meant to be kept in step: for
  /// a flat `final/` a tile has one name or the wall is a folder of holes. A nested
  /// keeper is the frame's alone — `photo-collect`'s `final/` is flat — and is
  /// asserted here rather than there.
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

  /// The layout is the entire exclusion, and this is the test that says so.
  /// A library's three folders side by side, with the walk handed `final/`:
  /// the cache of small copies and the photos put away are not candidates,
  /// with nothing in this module knowing either name. A small copy ends in
  /// `.jpg`, which is the only test a file gets here, so the guarantee is
  /// worth holding down — the frame used to carry a name rule for it, and a
  /// rule like that has to be right about every folder it meets.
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

  /// The numbers a display keys everything off: handed out in display order,
  /// one per photo, and gone for good when the photo is.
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
    // Position and number answer for the same photo, which is the whole
    // translation the server does on behalf of a display.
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
    assert!(!is_photo(Path::new("c.webp")));
    assert!(!is_photo(Path::new("c.jpg.txt")));
    assert!(!is_photo(Path::new("noext")));
  }
}
