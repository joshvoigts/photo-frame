//! Background thumbnail generation and display demand tracking.

use crate::exif;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{rotate180, rotate270, rotate90, thumbnail};
use image::{
  DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder,
  ImageReader, Rgb, RgbImage, RgbaImage,
};
use std::{
  collections::{HashMap, HashSet, VecDeque},
  fs::{self, File},
  io::{BufWriter, Cursor, ErrorKind, Write},
  path::{Path, PathBuf},
  sync::{Arc, Mutex},
  time::Duration,
};
use tokio::{sync::Notify, task};

// Keep rotation and thumbnail writes from producing stale copies.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

pub const EDGE: u32 = 640;
const QUALITY: u8 = 74;
const MAX_PIXELS: u64 = 128 * 1024 * 1024;
pub const RESWEEP: Duration = Duration::from_secs(3600);
const FOCUS: usize = 4;

/// A keeper and its thumbnail path; `id` is also the job's list index.
#[derive(Clone)]
pub struct Job {
  pub id: u32,
  pub keeper: PathBuf,
  pub thumb: PathBuf,
}

/// Recent display positions and the current thumbnail name index.
pub struct Demand {
  focus: Mutex<VecDeque<u32>>,
  by_name: Mutex<HashMap<String, u32>>,
  notify: Notify,
}

impl Demand {
  /// Index both keeper and thumbnail names.
  pub fn new(listing: &[(u32, String)]) -> Arc<Demand> {
    Arc::new(Demand {
      focus: Mutex::new(VecDeque::new()),
      by_name: Mutex::new(Self::index(listing)),
      notify: Notify::new(),
    })
  }

  pub fn wake(&self) {
    self.notify.notify_one();
  }

  pub async fn notified(&self) {
    self.notify.notified().await;
  }

  fn index(listing: &[(u32, String)]) -> HashMap<String, u32> {
    let mut by_name = HashMap::with_capacity(listing.len() * 2);
    for (id, name) in listing {
      by_name.insert(name.clone(), *id);
      by_name.insert(crate::library::thumb_name(name), *id);
    }
    by_name
  }

  pub fn reload(&self, listing: &[(u32, String)]) {
    let mut by_name =
      self.by_name.lock().unwrap_or_else(|e| e.into_inner());
    *by_name = Self::index(listing);
  }

  pub fn look(&self, id: u32) {
    let mut focus =
      self.focus.lock().unwrap_or_else(|e| e.into_inner());
    if focus.front() == Some(&id) {
      return;
    }
    focus.retain(|seen| *seen != id);
    focus.push_front(id);
    while focus.len() > FOCUS {
      focus.pop_back();
    }
  }

  /// Record demand for a missing thumbnail name.
  pub fn looked_at(&self, name: &str) {
    let found = self
      .by_name
      .lock()
      .unwrap_or_else(|e| e.into_inner())
      .get(name)
      .copied();
    if let Some(id) = found {
      self.look(id);
    }
  }

  /// Whether a name belongs to the current listing.
  pub fn knows(&self, name: &str) -> bool {
    self
      .by_name
      .lock()
      .unwrap_or_else(|e| e.into_inner())
      .contains_key(name)
  }

  fn points(&self) -> Vec<u32> {
    self
      .focus
      .lock()
      .unwrap_or_else(|e| e.into_inner())
      .iter()
      .copied()
      .collect()
  }
}

/// Filesystem-backed pending work and recent display demand.
pub struct Maker {
  jobs: Arc<Vec<Job>>,
  demand: Arc<Demand>,
  pending: HashSet<u32>,
}

impl Maker {
  pub fn new(jobs: Arc<Vec<Job>>, demand: Arc<Demand>) -> Maker {
    Maker {
      jobs,
      demand,
      pending: HashSet::new(),
    }
  }

  /// Find missing copies without blocking the event loop.
  pub fn missing(jobs: &[Job]) -> HashSet<u32> {
    jobs
      .iter()
      .filter(|job| !job.thumb.exists())
      .map(|job| job.id)
      .collect()
  }

  pub fn reload(&mut self, pending: HashSet<u32>) {
    self.pending = pending;
  }

  /// Choose the nearest missing copy, then the freshest demand.
  pub fn next(&mut self) -> Option<Job> {
    let points = self.demand.points();
    let nearest = |id: u32| -> u32 {
      points
        .iter()
        .map(|seen| seen.abs_diff(id))
        .min()
        .unwrap_or(id)
    };
    let freshest = |id: u32| -> u32 {
      points.first().map(|seen| seen.abs_diff(id)).unwrap_or(id)
    };
    let id = self
      .pending
      .iter()
      .copied()
      .min_by_key(|id| (nearest(*id), freshest(*id), *id))?;
    self.pending.take(&id);
    self.jobs.get(id as usize).cloned()
  }

  /// Write one copy on a blocking thread.
  pub async fn make(job: Job) -> Option<u32> {
    let id = job.id;
    let keeper = job.keeper.clone();
    match task::spawn_blocking(move || write_serialized(&job)).await {
      Ok(Ok(())) => Some(id),
      Ok(Err(err)) => {
        debug!("no small copy for {}: {err}", keeper.display());
        None
      }
      Err(err) => {
        eprintln!("small copy of {} failed: {err}", keeper.display());
        None
      }
    }
  }
}

pub(crate) struct EditResult {
  pub orientation: u16,
  pub thumbnail: Result<(), String>,
}

/// Edit a keeper and regenerate its thumbnail under the write lock.
pub(crate) fn edit_and_remake(
  job: Option<&Job>,
  alternate: Option<&Path>,
  edit: impl FnOnce() -> Result<u16, String>,
) -> Result<EditResult, String> {
  let _guard =
    job.map(|_| WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner()));
  if let Some(job) = job {
    remove_rotation_copy(&job.thumb)?;
    if let Some(alternate) = alternate {
      if alternate != job.thumb {
        remove_rotation_copy(alternate)?;
      }
    }
  }
  let orientation = edit()?;
  let thumbnail = match job {
    Some(job) => write(job),
    None => Ok(()),
  };
  Ok(EditResult {
    orientation,
    thumbnail,
  })
}

fn remove_rotation_copy(path: &Path) -> Result<(), String> {
  match fs::remove_file(path) {
    Ok(()) => Ok(()),
    Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
    Err(err) => Err(format!("{}: {err}", path.display())),
  }
}

fn write_serialized(job: &Job) -> Result<(), String> {
  let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
  write(job)
}

/// Decode, orient, resize, and atomically write one thumbnail.
fn write(job: &Job) -> Result<(), String> {
  // Rotation may have appended EXIF data beyond the usual prefix.
  let bytes = fs::read(&job.keeper).map_err(|err| err.to_string())?;
  let orientation = exif::orientation(&bytes);
  let decoded = decode_bytes(&bytes)?;
  drop(bytes);
  let flat = flatten(&turn(decoded.to_rgba8(), orientation));
  let (width, height) = fitted(flat.width(), flat.height());
  let small = if (width, height) == (flat.width(), flat.height()) {
    flat
  } else {
    thumbnail(&flat, width, height)
  };

  if let Some(parent) = job.thumb.parent() {
    fs::create_dir_all(parent)
      .map_err(|err| format!("{}: {err}", parent.display()))?;
  }
  // The `.tmp` suffix keeps partial files out of scans and thumbnail routes.
  let mut temp = job.thumb.clone().into_os_string();
  temp.push(".tmp");
  let temp = PathBuf::from(temp);
  let made = (|| -> Result<(), String> {
    let file = File::create(&temp).map_err(|err| err.to_string())?;
    let mut writer = BufWriter::new(file);
    let (written, high) = (small.width(), small.height());
    let raw = small.into_raw();
    JpegEncoder::new_with_quality(&mut writer, QUALITY)
      .write_image(&raw, written, high, ExtendedColorType::Rgb8)
      .map_err(|err| err.to_string())?;
    writer.flush().map_err(|err| err.to_string())?;
    Ok(())
  })();
  if made.is_err() {
    fs::remove_file(&temp).ok();
  }
  made?;
  fs::rename(&temp, &job.thumb).map_err(|err| err.to_string())
}

/// Fit within `EDGE` without upscaling or changing proportions.
fn fitted(width: u32, height: u32) -> (u32, u32) {
  if width.max(height) <= EDGE {
    return (width, height);
  }
  let portrait = height > width;
  let (long, short) = if portrait {
    (height, width)
  } else {
    (width, height)
  };
  let other = (u64::from(short) * u64::from(EDGE)
    + u64::from(long) / 2)
    / u64::from(long);
  let other = other.max(1) as u32;
  if portrait {
    (other, EDGE)
  } else {
    (EDGE, other)
  }
}

/// Decode an in-memory keeper within `MAX_PIXELS`.
fn decode_bytes(bytes: &[u8]) -> Result<DynamicImage, String> {
  let reader = ImageReader::new(Cursor::new(bytes))
    .with_guessed_format()
    .map_err(|err| err.to_string())?;
  let decoder =
    reader.into_decoder().map_err(|err| err.to_string())?;
  let (width, height) = decoder.dimensions();
  if u64::from(width) * u64::from(height) > MAX_PIXELS {
    return Err(format!(
      "{width}x{height} is more than {MAX_PIXELS} pixels"
    ));
  }
  DynamicImage::from_decoder(decoder).map_err(|err| err.to_string())
}

/// Bake all eight EXIF orientations into thumbnail pixels.
pub(crate) fn turn(pixels: RgbaImage, orientation: u16) -> RgbaImage {
  let turned = match orientation {
    2 | 5 | 7 => mirror(&pixels, true),
    4 => mirror(&pixels, false),
    _ => pixels,
  };
  match orientation {
    3 => rotate180(&turned),
    5 | 8 => rotate270(&turned),
    6 | 7 => rotate90(&turned),
    _ => turned,
  }
}

fn mirror(pixels: &RgbaImage, horizontal: bool) -> RgbaImage {
  let (width, height) = (pixels.width(), pixels.height());
  let mut out = RgbaImage::new(width, height);
  for (x, y, pixel) in pixels.enumerate_pixels() {
    let at = if horizontal {
      (width - 1 - x, y)
    } else {
      (x, height - 1 - y)
    };
    out.put_pixel(at.0, at.1, *pixel);
  }
  out
}

/// Composite alpha onto black.
fn flatten(pixels: &RgbaImage) -> RgbImage {
  let mut out = RgbImage::new(pixels.width(), pixels.height());
  for (x, y, pixel) in pixels.enumerate_pixels() {
    let alpha = u32::from(pixel[3]);
    let dark =
      |channel: &u8| ((u32::from(*channel) * alpha) / 255) as u8;
    out.put_pixel(
      x,
      y,
      Rgb([dark(&pixel[0]), dark(&pixel[1]), dark(&pixel[2])]),
    );
  }
  out
}

/// Remove leftover `.tmp` files without following directory symlinks.
pub fn sweep_temp(dir: &Path) {
  let mut pending = vec![dir.to_path_buf()];
  while let Some(dir) = pending.pop() {
    let Ok(entries) = fs::read_dir(&dir) else {
      continue;
    };
    for entry in entries.flatten() {
      let path = entry.path();
      let Ok(kind) = entry.file_type() else {
        continue;
      };
      if kind.is_dir() {
        pending.push(path);
      } else if kind.is_file()
        && path.extension().is_some_and(|e| e == "tmp")
      {
        let _ = fs::remove_file(path);
      }
    }
  }
}

/// Build one job per keeper, preserving the listing's id-to-index invariant.
pub fn jobs(
  listing: &[(u32, String)],
  keepers: &Path,
  thumbs: &Path,
) -> Vec<Job> {
  let made: Vec<Job> = listing
    .iter()
    .map(|(id, name)| Job {
      id: *id,
      keeper: keepers.join(name),
      thumb: thumbs.join(crate::library::thumb_name(name)),
    })
    .collect();
  debug_assert!(
    made.iter().enumerate().all(|(at, job)| job.id as usize == at),
    "a job must sit at its own id, or the wall gets the wrong photographs"
  );
  made
}

#[cfg(test)]
mod tests {
  use super::*;
  use image::Rgba;
  use std::sync::atomic::{AtomicU32, Ordering};

  fn scratch(name: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let mut path = std::env::temp_dir();
    path.push(format!(
      "photo-frame-{pid}-{name}-{n}",
      pid = std::process::id(),
      n = COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(&path).unwrap();
    path
  }

  fn job(id: u32, keeper: PathBuf, thumb: PathBuf) -> Job {
    Job { id, keeper, thumb }
  }

  fn keeper(path: &Path) {
    let mut image = RgbaImage::new(1200, 400);
    for (x, _, pixel) in image.enumerate_pixels_mut() {
      *pixel = if x < 600 {
        Rgba([255, 0, 0, 255])
      } else {
        Rgba([0, 0, 255, 255])
      };
    }
    image.save(path).unwrap();
  }

  fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = 0xffff_ffffu32;
    for &byte in &out[4..] {
      crc ^= u32::from(byte);
      for _ in 0..8 {
        let mask = 0u32.wrapping_sub(crc & 1);
        crc = (crc >> 1) ^ (0xedb8_8320 & mask);
      }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
    out
  }

  fn placeholders(dir: &Path, count: u32) -> Arc<Vec<Job>> {
    Arc::new(
      (0..count)
        .map(|id| {
          job(
            id,
            dir.join("nope.jpg"),
            dir.join(format!("missing-{id}.jpg")),
          )
        })
        .collect(),
    )
  }

  fn decode_size(path: &Path) -> (u32, u32) {
    let reader = ImageReader::open(path)
      .unwrap()
      .with_guessed_format()
      .unwrap();
    let image = reader.decode().unwrap();
    (image.width(), image.height())
  }

  #[test]
  fn rotation_edit_removes_both_thumbnail_spellings() {
    let dir = scratch("rotate-edit");
    let thumbs = dir.join("thumbs");
    fs::create_dir_all(&thumbs).unwrap();
    let keeper_path = dir.join("keeper.png");
    keeper(&keeper_path);
    let canonical = thumbs.join("keeper.jpg");
    let alternate = thumbs.join("keeper.png");
    fs::write(&canonical, b"old canonical").unwrap();
    fs::write(&alternate, b"old alternate").unwrap();
    let job = job(0, keeper_path.clone(), canonical.clone());
    let rotating_path = keeper_path.clone();

    let edited =
      edit_and_remake(Some(&job), Some(&alternate), move || {
        crate::exif_write::rotate_file(&rotating_path)
      })
      .unwrap();
    assert_eq!(edited.orientation, 8);
    edited.thumbnail.unwrap();
    assert_eq!(
      exif::orientation(&fs::read(&keeper_path).unwrap()),
      8
    );
    assert_eq!(decode_size(&canonical), (213, 640));
    assert!(!alternate.exists());
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn large_exif_rotation_regenerates_an_oriented_thumbnail() {
    let dir = scratch("large-exif");
    let keeper_path = dir.join("final").join("keeper.png");
    fs::create_dir_all(keeper_path.parent().unwrap()).unwrap();
    keeper(&keeper_path);

    let mut tiff = vec![0; 256 * 1024];
    tiff[..2].copy_from_slice(b"II");
    tiff[2..4].copy_from_slice(&42u16.to_le_bytes());
    tiff[4..8].copy_from_slice(&8u32.to_le_bytes());

    let png = fs::read(&keeper_path).unwrap();
    assert_eq!(&png[12..16], b"IHDR");
    let at = 8 + 12 + 13; // PNG signature and the 13-byte IHDR chunk
    let chunk = png_chunk(b"eXIf", &tiff);
    let mut with_exif = Vec::with_capacity(png.len() + chunk.len());
    with_exif.extend_from_slice(&png[..at]);
    with_exif.extend_from_slice(&chunk);
    with_exif.extend_from_slice(&png[at..]);
    fs::write(&keeper_path, with_exif).unwrap();

    let thumb = dir.join("thumbs").join("keeper.jpg");
    let job = job(0, keeper_path.clone(), thumb.clone());
    let rotating_path = keeper_path.clone();
    let edited = edit_and_remake(Some(&job), None, move || {
      crate::exif_write::rotate_file(&rotating_path)
    })
    .unwrap();
    assert_eq!(edited.orientation, 8);
    edited.thumbnail.unwrap();
    assert_eq!(decode_size(&thumb), (213, 640));
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn a_refused_edit_leaves_no_stale_thumbnail() {
    let dir = scratch("rotate-refused");
    let thumbs = dir.join("thumbs");
    fs::create_dir_all(&thumbs).unwrap();
    let canonical = thumbs.join("keeper.jpg");
    let alternate = thumbs.join("keeper.png");
    fs::write(&canonical, b"old canonical").unwrap();
    fs::write(&alternate, b"old alternate").unwrap();
    let job = job(0, dir.join("keeper.png"), canonical.clone());

    let result =
      edit_and_remake(Some(&job), Some(&alternate), || {
        Err("refused".to_string())
      });
    assert!(result.is_err());
    assert!(!canonical.exists());
    assert!(!alternate.exists());
    fs::remove_dir_all(&dir).ok();
  }

  #[tokio::test]
  async fn a_wake_is_pending_for_the_worker() {
    let demand = Demand::new(&[]);
    demand.wake();
    tokio::time::timeout(
      Duration::from_millis(100),
      demand.notified(),
    )
    .await
    .unwrap();
  }

  #[test]
  fn the_box_leaves_the_shape_alone() {
    assert_eq!(fitted(6000, 4000), (640, 427));
    assert_eq!(fitted(4000, 6000), (427, 640));
    assert_eq!(fitted(1200, 1200), (640, 640));
    assert_eq!(fitted(120, 300), (120, 300));
    assert_eq!(fitted(EDGE, EDGE), (EDGE, EDGE));
    assert_eq!(fitted(6000, 1), (EDGE, 1));
  }

  #[test]
  fn a_copy_is_written_at_the_size_the_glass_draws() {
    let dir = scratch("write");
    let keeper_path = dir.join("keeper.png");
    let thumb = dir.join("keeper.jpg");
    keeper(&keeper_path);
    write(&job(0, keeper_path, thumb.clone())).unwrap();
    assert_eq!(decode_size(&thumb), (EDGE, EDGE / 3));
    assert_eq!(thumb.extension().unwrap(), "jpg");
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn the_temporary_name_is_gone_either_way() {
    let dir = scratch("temp");
    let keeper_path = dir.join("keeper.png");
    let thumb = dir.join("keeper.jpg");
    keeper(&keeper_path);
    write(&job(0, keeper_path, thumb.clone())).unwrap();
    assert!(thumb.exists());
    assert!(!dir.join("keeper.jpg.tmp").exists());
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn a_killed_runs_temporary_name_is_swept() {
    let dir = scratch("sweep");
    fs::write(dir.join("a.jpg.tmp"), b"half a tile").unwrap();
    fs::write(dir.join("b.jpg"), b"already a tile").unwrap();
    fs::write(dir.join("c.jpg.part"), b"another program's").unwrap();
    fs::create_dir_all(dir.join("trip")).unwrap();
    fs::write(dir.join("trip/nested.jpg.tmp"), b"half a nested tile")
      .unwrap();

    sweep_temp(&dir);

    assert!(
      !dir.join("a.jpg.tmp").exists(),
      "a killed write is cleared"
    );
    assert!(
      dir.join("b.jpg").exists(),
      "a tile somebody else made is left alone"
    );
    assert!(
      dir.join("c.jpg.part").exists(),
      "a `.part` belongs to another writer"
    );
    assert!(
      !dir.join("trip/nested.jpg.tmp").exists(),
      "a nested killed write is cleared too"
    );
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn a_keeper_that_is_not_a_picture_is_refused_not_panicked() {
    let dir = scratch("junk");
    let keeper_path = dir.join("keeper.jpg");
    fs::write(&keeper_path, b"not a photograph").unwrap();
    let err =
      write(&job(0, keeper_path, dir.join("out.jpg"))).unwrap_err();
    assert!(!err.is_empty());
    assert!(!dir.join("out.jpg.tmp").exists());
    assert!(!dir.join("out.jpg").exists());
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn a_small_keeper_is_not_resampled_up() {
    let dir = scratch("small");
    let keeper_path = dir.join("keeper.png");
    let thumb = dir.join("keeper.jpg");
    let mut small = RgbaImage::new(120, 300);
    for pixel in small.pixels_mut() {
      *pixel = Rgba([10, 200, 30, 255]);
    }
    small.save(&keeper_path).unwrap();
    write(&job(0, keeper_path, thumb.clone())).unwrap();
    assert_eq!(decode_size(&thumb), (120, 300));
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn the_nearest_missing_copy_is_made_first() {
    let dir = scratch("order");
    let demand = Demand::new(&[]);
    demand.look(7);
    let mut maker = Maker::new(placeholders(&dir, 10), demand);
    maker.reload((0..10).collect());
    let made: Vec<u32> =
      (0..5).map(|_| maker.next().unwrap().id).collect();
    assert_eq!(made, vec![7, 6, 8, 5, 9]);
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn scrolling_the_wall_moves_what_is_made_next() {
    let dir = scratch("scroll");
    let demand = Demand::new(&[]);
    demand.look(10);
    let mut maker =
      Maker::new(placeholders(&dir, 1000), demand.clone());
    maker.reload((0..1000).collect());
    assert_eq!(maker.next().unwrap().id, 10);
    assert_eq!(maker.next().unwrap().id, 9);
    demand.look(900);
    assert_eq!(maker.next().unwrap().id, 900);
    assert_eq!(maker.next().unwrap().id, 899);
    assert_eq!(maker.next().unwrap().id, 901);
    assert_eq!(maker.next().unwrap().id, 11);
    assert_eq!(maker.next().unwrap().id, 898);
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn with_nobody_connected_it_starts_at_the_start() {
    let dir = scratch("nobody");
    let mut maker =
      Maker::new(placeholders(&dir, 5), Demand::new(&[]));
    maker.reload([3u32, 1, 4].into_iter().collect());
    assert_eq!(maker.next().unwrap().id, 1);
    assert_eq!(maker.next().unwrap().id, 3);
    assert_eq!(maker.next().unwrap().id, 4);
    assert!(maker.next().is_none());
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn every_display_is_near_something() {
    let dir = scratch("rooms");
    let demand = Demand::new(&[]);
    demand.look(500);
    demand.look(10);
    let mut maker =
      Maker::new(placeholders(&dir, 1000), demand.clone());
    maker.reload((0..1000).collect());
    assert_eq!(maker.next().unwrap().id, 10);
    assert_eq!(maker.next().unwrap().id, 500);
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn a_refused_copy_says_where_the_wall_is() {
    let listing = vec![
      (0, "trip/beach.jpg".to_string()),
      (1, "party/beach.png".to_string()),
    ];
    let demand = Demand::new(&listing);
    demand.looked_at("party/beach.jpg");
    assert_eq!(demand.points(), vec![1]);
    demand.looked_at("trip/beach.jpg");
    assert_eq!(demand.points(), vec![0, 1]);
    demand.looked_at("party/beach.png");
    assert_eq!(demand.points()[0], 1);
    demand.looked_at("elsewhere.jpg");
    assert_eq!(demand.points(), vec![1, 0]);
  }

  #[test]
  fn a_name_is_known_only_while_its_photo_is_in_the_listing() {
    let listing = vec![
      (0, "trip/beach.png".to_string()),
      (1, "party/beach.jpg".to_string()),
    ];
    let demand = Demand::new(&listing);
    assert!(demand.knows("trip/beach.png"), "the keeper's own name");
    assert!(
      demand.knows("trip/beach.jpg"),
      "the `.jpg` spelling the tile lives under"
    );
    assert!(demand.knows("party/beach.jpg"));
    assert!(
      !demand.knows("elsewhere.jpg"),
      "a tile in `thumbs/` is not a reason to serve it"
    );
    assert!(
      !demand.knows("trip/other.jpg"),
      "a folder is no part of the answer"
    );

    demand.reload(&[(1, "party/beach.jpg".to_string())]);
    assert!(
      !demand.knows("trip/beach.png"),
      "a photo removed from the gallery is no longer known"
    );
    assert!(
      !demand.knows("trip/beach.jpg"),
      "its tile spelling is removed with it"
    );
    assert!(demand.knows("party/beach.jpg"));
  }

  #[test]
  fn the_focus_list_holds_the_recent_walls() {
    let demand = Demand::new(&[]);
    for id in 0..20 {
      demand.look(id);
    }
    assert_eq!(demand.points().len(), FOCUS);
    assert_eq!(demand.points()[0], 19);
    demand.look(17);
    assert_eq!(demand.points(), vec![17, 19, 18, 16]);
  }

  #[test]
  fn a_look_counts_only_what_is_missing() {
    let dir = scratch("missing");
    let jobs = vec![
      job(0, dir.join("a.jpg"), dir.join("a.jpg")),
      job(1, dir.join("b.jpg"), dir.join("b.jpg")),
      job(2, dir.join("c.jpg"), dir.join("c.jpg")),
    ];
    fs::write(dir.join("a.jpg"), b"x").unwrap();
    fs::write(dir.join("c.jpg"), b"x").unwrap();
    let found = Maker::missing(&jobs);
    let mut maker = Maker::new(Arc::new(jobs), Demand::new(&[]));
    maker.reload(found);
    assert_eq!(maker.pending.len(), 1);
    assert_eq!(maker.next().unwrap().id, 1);
    assert!(maker.next().is_none());
    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn a_copy_someone_else_made_is_left_alone() {
    let dir = scratch("already");
    let thumb = dir.join("keeper.jpg");
    fs::write(&thumb, b"already a thumbnail, not mine").unwrap();
    let jobs = vec![job(0, dir.join("keeper.jpg"), thumb.clone())];
    assert!(Maker::missing(&jobs).is_empty());
    assert_eq!(
      fs::read(&thumb).unwrap(),
      b"already a thumbnail, not mine"
    );
    fs::remove_dir_all(&dir).ok();
  }

  const RED: [u8; 4] = [255, 0, 0, 255];
  const GREEN: [u8; 4] = [0, 255, 0, 255];
  const BLUE: [u8; 4] = [0, 0, 255, 255];
  const YELLOW: [u8; 4] = [255, 255, 0, 255];

  fn corners() -> RgbaImage {
    let mut image = RgbaImage::new(4, 2);
    image.put_pixel(0, 0, Rgba(RED)); // top left
    image.put_pixel(3, 0, Rgba(GREEN)); // top right
    image.put_pixel(0, 1, Rgba(BLUE)); // bottom left
    image.put_pixel(3, 1, Rgba(YELLOW)); // bottom right
    image
  }

  fn corner_blocks(w: u32, h: u32) -> RgbaImage {
    let mut image = RgbaImage::new(w, h);
    let side = (w.min(h) / 4).max(1);
    for (x, y, colour) in [
      (0, 0, RED),
      (w - side, 0, GREEN),
      (0, h - side, BLUE),
      (w - side, h - side, YELLOW),
    ] {
      for dy in 0..side {
        for dx in 0..side {
          image.put_pixel(x + dx, y + dy, Rgba(colour));
        }
      }
    }
    image
  }

  fn corner_colours(image: &RgbaImage) -> [[u8; 4]; 4] {
    let (w, h) = image.dimensions();
    let side = (w.min(h) / 4).max(1);
    let at = side / 2;
    [
      image.get_pixel(at, at).0,
      image.get_pixel(w - 1 - at, at).0,
      image.get_pixel(at, h - 1 - at).0,
      image.get_pixel(w - 1 - at, h - 1 - at).0,
    ]
  }

  // Expected positions from the EXIF specification, not from `turn`.
  fn corners_after(orientation: u16) -> [([u8; 4], u32, u32); 4] {
    match orientation {
      // The stored pixels are the picture.
      1 => [(RED, 0, 0), (GREEN, 3, 0), (BLUE, 0, 1), (YELLOW, 3, 1)],
      // Mirror left to right.
      2 => [(RED, 3, 0), (GREEN, 0, 0), (BLUE, 3, 1), (YELLOW, 0, 1)],
      // Half a turn.
      3 => [(RED, 3, 1), (GREEN, 0, 1), (BLUE, 3, 0), (YELLOW, 0, 0)],
      // Mirror top to bottom.
      4 => [(RED, 0, 1), (GREEN, 3, 1), (BLUE, 0, 0), (YELLOW, 3, 0)],
      // The two diagonals: a mirror and a quarter turn each.
      5 => [(RED, 0, 0), (GREEN, 0, 3), (BLUE, 1, 0), (YELLOW, 1, 3)],
      // A quarter turn clockwise — the portrait every phone writes.
      6 => [(RED, 1, 0), (GREEN, 1, 3), (BLUE, 0, 0), (YELLOW, 0, 3)],
      7 => [(RED, 1, 3), (GREEN, 1, 0), (BLUE, 0, 3), (YELLOW, 0, 0)],
      // A quarter turn anticlockwise.
      8 => [(RED, 0, 3), (GREEN, 0, 0), (BLUE, 1, 3), (YELLOW, 1, 0)],
      _ => panic!("{orientation} is not one of the eight"),
    }
  }

  #[test]
  fn the_eight_orientations_are_the_eight_the_table_says() {
    for orientation in 1..=8u16 {
      let out = turn(corners(), orientation);
      let quarter = matches!(orientation, 5 | 6 | 7 | 8);
      assert_eq!(
        (out.width(), out.height()),
        if quarter { (2, 4) } else { (4, 2) },
        "orientation {orientation}"
      );
      for (colour, x, y) in corners_after(orientation) {
        assert_eq!(
          out.get_pixel(x, y).0,
          colour,
          "orientation {orientation} puts a corner at ({x}, {y})"
        );
      }
    }
  }

  #[test]
  fn orientation_six_turns_a_wide_frame_upright() {
    let turned = turn(corners(), 6);
    assert_eq!((turned.width(), turned.height()), (2, 4));
    assert_eq!(turned.get_pixel(0, 0).0, BLUE);
    assert_eq!(turned.get_pixel(1, 3).0, GREEN);
  }

  fn jpeg(image: &RgbaImage) -> Vec<u8> {
    let rgb = DynamicImage::ImageRgba8(image.clone()).to_rgb8();
    let (w, h) = rgb.dimensions();
    let mut buf = Vec::new();
    JpegEncoder::new_with_quality(&mut buf, 95)
      .write_image(rgb.as_raw(), w, h, ExtendedColorType::Rgb8)
      .unwrap();
    buf
  }

  // Add a minimal EXIF orientation segment.
  fn tag_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    let mut tiff: Vec<u8> = Vec::new();
    tiff.extend_from_slice(b"II"); // little-endian
    tiff.extend_from_slice(&[0x2A, 0x00]); // TIFF magic
    tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 starts here
    tiff.extend_from_slice(&1u16.to_le_bytes()); // one entry
    tiff.extend_from_slice(&[0x12, 0x01]); // 0x0112: Orientation
    tiff.extend_from_slice(&3u16.to_le_bytes()); // SHORT
    tiff.extend_from_slice(&1u32.to_le_bytes()); // one value
    tiff.extend_from_slice(&(orientation as u32).to_le_bytes());
    tiff.extend_from_slice(&0u32.to_le_bytes()); // no IFD1

    let payload: Vec<u8> = [b"Exif\0\0".as_slice(), &tiff].concat();
    let segment_len = (payload.len() + 2) as u16;
    let mut out =
      Vec::with_capacity(jpeg.len() + segment_len as usize);
    out.extend_from_slice(&jpeg[..2]); // SOI
    out.extend_from_slice(&[0xFF, 0xE1]); // APP1
    out.extend_from_slice(&segment_len.to_be_bytes());
    out.extend_from_slice(&payload);
    out.extend_from_slice(&jpeg[2..]);
    out
  }

  // Byte scan so a parser default cannot hide a missing tag.
  fn carries_exif(bytes: &[u8]) -> bool {
    const MARKER: &[u8] = b"Exif\0\0";
    bytes.windows(MARKER.len()).any(|w| w == MARKER)
  }

  /// Check orientation baking and EXIF removal end to end.
  #[test]
  fn a_tagged_keeper_gives_an_upright_tile_with_no_exif() {
    let upright = corner_blocks(20, 40);
    let stored = image::imageops::rotate270(&upright);
    let dir = scratch("orientation");
    let keepers = dir.join("final");
    let thumbs = dir.join("thumbs");
    fs::create_dir_all(&keepers).unwrap();
    let keeper_path = keepers.join("IMG_4000.jpg");
    fs::write(&keeper_path, tag_orientation(&jpeg(&stored), 6))
      .unwrap();

    let keeper_bytes = fs::read(&keeper_path).unwrap();
    assert_eq!(
      exif::orientation(&keeper_bytes),
      6,
      "the tag has to be readable from the file"
    );
    let raw = decode_bytes(&keeper_bytes).unwrap().to_rgba8();
    assert!(
      raw.width() > raw.height(),
      "the stored pixels are already upright, so the tile proves nothing"
    );
    assert!(carries_exif(&keeper_bytes));

    let thumb = thumbs.join("IMG_4000.jpg");
    write(&job(0, keeper_path, thumb.clone())).unwrap();

    let tile =
      decode_bytes(&fs::read(&thumb).unwrap()).unwrap().to_rgba8();
    assert_eq!(
      tile.dimensions(),
      upright.dimensions(),
      "the tile is the picture's shape, not the file's"
    );
    // JPEG re-encoding changes values, not corner identity.
    for (at, (got, want)) in corner_colours(&tile)
      .into_iter()
      .zip([RED, GREEN, BLUE, YELLOW])
      .enumerate()
    {
      let away = |c: [u8; 4]| -> i32 {
        (0..4)
          .map(|i| {
            let d = got[i] as i32 - c[i] as i32;
            d * d
          })
          .sum()
      };
      let nearest = [RED, GREEN, BLUE, YELLOW]
        .into_iter()
        .min_by_key(|c| away(*c))
        .unwrap();
      assert_eq!(
        nearest, want,
        "corner {at} is {got:?}, wanted {want:?} — the tile's corners are the photo's \
         corners, so the turn went into the samples"
      );
    }
    assert!(
      !carries_exif(&fs::read(&thumb).unwrap()),
      "a tile carrying an EXIF marker is a tile whose uprightness is an opinion the \
       viewer is asked to hold"
    );

    fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn transparency_goes_to_black() {
    let mut pixels = RgbaImage::new(2, 1);
    pixels.put_pixel(0, 0, Rgba([200, 100, 50, 0]));
    pixels.put_pixel(1, 0, Rgba([200, 100, 50, 255]));
    let flat = flatten(&pixels);
    assert_eq!(flat.get_pixel(0, 0).0, [0, 0, 0]);
    assert_eq!(flat.get_pixel(1, 0).0, [200, 100, 50]);
  }

  #[test]
  fn a_library_becomes_one_job_per_keeper() {
    let dir = scratch("jobs");
    let listing =
      vec![(0, "a.jpg".to_string()), (1, "trip/b.png".to_string())];
    let made = jobs(&listing, &dir, &dir.join("thumbs"));
    assert_eq!(made.len(), 2);
    assert_eq!(made[0].keeper, dir.join("a.jpg"));
    assert_eq!(made[1].keeper, dir.join("trip/b.png"));
    assert_eq!(made[0].thumb, dir.join("thumbs/a.jpg"));
    assert_eq!(made[1].thumb, dir.join("thumbs/trip/b.jpg"));
    fs::remove_dir_all(&dir).ok();
  }
}
