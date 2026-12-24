//! Small copies for the wall's tiles, made on the frame's own time.
//!
//! ## Why the frame makes them at all
//!
//! A wall of the whole library needs a small copy of every photograph in it,
//! and there are two places those can come from: a tool that has already run
//! over the library, or this one. `photo-collect` writes `thumbs/` and is the
//! better answer when it is in use, because it has the originals open anyway.
//! The frame is the only answer when it is not, which is the library this
//! project gets pointed at in practice — a folder of JPEGs with no cache beside
//! it, and a wall able to fill the handful of photographs its slideshow happens
//! to be holding and nothing else.
//!
//! ## Why on a background thread and not inside the request
//!
//! Decoding a twelve-megapixel JPEG and writing a few tens of kilobytes back out
//! is a few hundred milliseconds of real work. A tile cannot wait that long: the
//! wall would crawl one photograph per scroll. And a wall that opens while the
//! frame is catching up has to keep sliding whether or not anything is ready.
//! So a request for a missing copy is answered with what it always was — a 404 —
//! and is additionally noted as demand. The copies arrive when they arrive, and
//! each one that lands is announced so the tile that asked for it can be filled.
//! Serving stays exactly as fast as it was, because nothing about serving
//! changed.
//!
//! ## Why there is no queue
//!
//! The obvious shape is a queue the displays push ids into, reordered when
//! somebody scrolls: nearest the photo on the glass first, and when a wall
//! travels, the new neighbourhood bumped to the front. That works, and it is
//! wrong in a specific way. A queue is a second account of what people are
//! looking at, and every way it can fall out of step with the truth is a frame
//! busily making thumbnails of a library nobody is looking at.
//!
//! So nothing is queued. The worker keeps one list of what still *lacks* a copy
//! — a fact about the filesystem, read when it looks and shortened as it goes —
//! and one short list of where the displays last looked. When it is ready for a
//! job it asks which missing copy is nearest any of those points, and makes
//! that. There is no bumping to the front because there is no front: the next
//! job is chosen *after* the last scroll, so a wall that travels to the far end
//! of the library is answered by the next pick rather than by a bookkeeping step
//! somebody had to remember.
//!
//! What *nearest* quietly assumes is worth saying out loud. The points are
//! photograph numbers, and numbers are the order the server dealt. That is the
//! order a display walks until somebody sorts, so a wall on `shuffle` — the
//! listing exactly as sent — is asking for the copies either side of the point
//! it named, while a wall on `oldest` or `newest` is drawing a run of names
//! whose numbers are scattered across the library. Then the work done is near
//! the number without being near the glass. Nothing is lost: every copy is
//! wanted eventually, and a frame with nobody on it walks the order from the top
//! regardless. It is only why a sorted wall fills more slowly than an unsorted
//! one, and why the answer is a display saying where it has got to rather than
//! a cleverer guess here.
//!
//! With nobody connected there is nobody to be near, so it walks the order from
//! the start. A frame idle overnight fills its library from the top, which is as
//! good a place as any and does not depend on anybody.
//!
//! ## What it costs, said plainly
//!
//! This is the one place the frame decodes a photograph. Everything else
//! about serving is a file read, which is why serving needed no thread of its
//! own; here there is a decode, a rescale and an encode. All three are off the
//! socket, on a blocking thread. One photograph at a time, deliberately: a frame
//! that also drives a screen should not spend every core catching up on a
//! thumbnail backlog, and at one at a time a wall still fills in underneath you,
//! so parallelism is not worth the machine it would take away from the glass.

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

/// Serializes thumbnail writes and rotation edits. Rotation holds this lock
/// across keeper replacement and regeneration, so an older job cannot put a
/// stale copy back afterwards.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Long edge of a small copy, in pixels.
///
/// Sized against the glass this frame is built for rather than against every
/// glass: a tile is the smaller of the column share and the height share of the
/// wall (`wallTile` in `client/viewer.js`), which on the 1024×768 display is
/// about 300 CSS pixels, and a factor of two of headroom over that is what
/// leaves this number.
///
/// It is not a bound that holds everywhere, and it is worth saying where it
/// breaks. A tile is capped by the height as well as the columns and `DPR` is
/// whatever the browser reports, so a 3840×2160 glass at two draws tiles near
/// 1700 device pixels and upscales a 640 copy to fill them. Raising the number
/// buys that display sharper tiles and costs every display in the house more
/// wire and more decode per screenful, so it stays where the smallest glass
/// needs it and the largest pays in softness rather than everybody paying in
/// bytes.
pub const EDGE: u32 = 640;

/// JPEG quality for a small copy. Seventy-something is where a JPEG stops
/// showing its own work at tile size; past it the file grows to hold detail a
/// 300-pixel box cannot display.
const QUALITY: u8 = 74;

/// The biggest photograph this will decode, in pixels.
///
/// A decoded RGBA bitmap is four bytes a pixel, so one generation of a 128MP file is
/// 512MB — far above any camera, and low enough that a corrupt header claiming
/// 65535×65535 is refused rather than attempted. It is checked against the dimensions
/// in the file's own header, before anything is allocated. Note that `write` holds
/// several generations at once — the decoder's RGB, an RGBA copy, the turned copy and
/// the flattened RGB — so a file at this ceiling peaks nearer a gig and a half rather
/// than half a gig. The ceiling is there to refuse a corrupt header, not to promise a
/// memory figure; lowering it, or dropping a buffer in `write`, is how to change that.
const MAX_PIXELS: u64 = 128 * 1024 * 1024;

/// How long the worker rests before looking again, once the library has nothing
/// missing.
///
/// Not a poll of the wall — there is nothing to poll — but the one way a copy
/// deleted outside the frame, by a `photo-collect` rebuild or somebody tidying
/// the folder, comes back without a restart.
pub const RESWEEP: Duration = Duration::from_secs(3600);

/// How many recent looking-points to remember.
///
/// A handful, because their only job is to answer "which photographs is somebody
/// about to look at", and a point from four walls ago answers that badly. One
/// display is one point; several rooms get several, which is what stops a frame
/// serving three walls starving two of them while it works on one.
const FOCUS: usize = 4;

/// One photograph that could have a small copy: its number, the keeper, and the
/// file its copy belongs in.
///
/// `id` does double duty, and only [`jobs`] makes that safe. It is the number
/// the wire speaks *and* the index of this job in the list, because
/// [`crate::library::Library::scan`] numbers the keepers `0..len` in the very
/// order [`crate::library::Library::listing`] hands back, and `jobs` is built
/// from that listing. So `jobs[id]` is this photograph. Nothing else would
/// notice if that stopped being true — it would mean writing a small copy of
/// the wrong photograph, which looks entirely correct on the wall and is the
/// worst failure this file could have. Hence the assert in `jobs`.
#[derive(Clone)]
pub struct Job {
  pub id: u32,
  pub keeper: PathBuf,
  pub thumb: PathBuf,
}

/// What the displays are looking at, as far as the server can tell.
///
/// Not a queue, and not a position: a *number*, gathered from the two places a
/// display's attention becomes visible to the server — the photos it asks for,
/// and the small copies it asks for and is told are not there. Both mean the
/// same thing, which is that somebody's glass is somewhere around this
/// photograph.
pub struct Demand {
  /// Most recently seen first; the oldest is dropped past [`FOCUS`].
  focus: Mutex<VecDeque<u32>>,
  /// Every spelling a photograph can be asked for under, and the number it
  /// belongs to. Rebuilt from the current listing when the gallery changes.
  by_name: Mutex<HashMap<String, u32>>,
  /// Wakes the worker to rescan the filesystem after a failed regeneration.
  notify: Notify,
}

impl Demand {
  /// Indexes the listing by name, so a request that arrives by name — which is
  /// how `/thumbs/` works, and how a wall says where it has got to — can be
  /// read back as a number.
  ///
  /// Both spellings go in: the keeper's own name, and the `.jpg` name its small
  /// copy carries. Without the second, a wall looking at a PNG would be asking
  /// for something the frame has no number for — and noting a refused copy is
  /// precisely how you learn where that wall is.
  ///
  /// The map is also the serving gate behind `/thumbs/`: the listing it is built
  /// from is a scan of `final/` alone, so a name in it is a photo this server has
  /// actually handed to a display. [`Demand::knows`] is that gate, and the gallery
  /// reloads the map after a hide so a small copy for a photograph that is no
  /// longer in `final/` is never sent to a client.
  pub fn new(listing: &[(u32, String)]) -> Arc<Demand> {
    Arc::new(Demand {
      focus: Mutex::new(VecDeque::new()),
      by_name: Mutex::new(Self::index(listing)),
      notify: Notify::new(),
    })
  }

  /// Ask the worker to look for missing copies again. The scan derives the
  /// work from the folder; no second pending list is needed.
  pub fn wake(&self) {
    self.notify.notify_one();
  }

  /// Wait for a wake-up from a rotation or another worker event.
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

  /// Replace the name index after the gallery changes.
  pub fn reload(&self, listing: &[(u32, String)]) {
    let mut by_name =
      self.by_name.lock().unwrap_or_else(|e| e.into_inner());
    *by_name = Self::index(listing);
  }

  /// Somebody's glass is at this photograph, or is showing a wall that contains
  /// it.
  pub fn look(&self, id: u32) {
    let mut focus =
      self.focus.lock().unwrap_or_else(|e| e.into_inner());
    // The common case by far: a slideshow asking for the same neighbourhood
    // half a dozen times, which is one point rather than six.
    if focus.front() == Some(&id) {
      return;
    }
    focus.retain(|seen| *seen != id);
    focus.push_front(id);
    while focus.len() > FOCUS {
      focus.pop_back();
    }
  }

  /// A small copy was asked for by name and could not be served.
  ///
  /// This is the only signal a wall ever gives: it asks for copies by name and
  /// never says it is a wall, so without it a person who has just scrolled to
  /// the other end of the library has told the frame nothing at all.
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

  /// Whether a name is one the scan handed to a display.
  ///
  /// This is the serving gate behind `/thumbs/`, and it costs one hash lookup where
  /// the route already pays a `canonicalize`. The current listing comes from `final/`
  /// alone and is reloaded after a hide, so a tile whose photograph is not in it — an
  /// exclusion, an orphan a move left behind, a file somebody else dropped into
  /// `thumbs/` — is never sent to a client, however much of a small copy is sitting
  /// on disk. What makes a photo hidden is whether it stands in `final/`, and that is
  /// a fact about the listing rather than about whether a tile exists. Both spellings
  /// are in the map, so the gate answers the same either way the request arrived.
  pub fn knows(&self, name: &str) -> bool {
    self
      .by_name
      .lock()
      .unwrap_or_else(|e| e.into_inner())
      .contains_key(name)
  }

  /// The points to be near, most recent first.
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

/// The worker: the whole job list, the ids it still owes a copy, and the shared
/// read of where the displays are.
pub struct Maker {
  /// Shared with the sweep, which is handed to a blocking thread once an hour
  /// and should not pay for forty thousand cloned paths to do it.
  jobs: Arc<Vec<Job>>,
  demand: Arc<Demand>,
  /// Ids with no small copy, as of the last look. A cache of the filesystem
  /// rather than a tracker: [`Maker::missing`] rebuilds it, nothing else makes
  /// it longer, and losing it costs one re-read and no correctness.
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

  /// Which photographs have no small copy, as the folder can say.
  ///
  /// One `exists` per keeper, which for a big library is forty thousand stats:
  /// a fraction of a second on a local disk, and the reason it runs on a
  /// blocking thread. This server turns its whole event loop on one thread, so
  /// a walk that stayed inside it would stall every socket for its duration.
  pub fn missing(jobs: &[Job]) -> HashSet<u32> {
    jobs
      .iter()
      .filter(|job| !job.thumb.exists())
      .map(|job| job.id)
      .collect()
  }

  /// Adopts the result of a look.
  pub fn reload(&mut self, pending: HashSet<u32>) {
    self.pending = pending;
  }

  /// The photograph nearest where somebody has been looking, of those still
  /// owed a copy.
  ///
  /// Chosen at the moment work is wanted rather than maintained, which is the
  /// whole reason a scroll needs no handling: by the time this runs again the
  /// focus list already says wherever the wall went.
  pub fn next(&mut self) -> Option<Job> {
    let points = self.demand.points();
    // How far from the closest point anybody is near. With nobody connected a
    // photograph's distance is its own number, so an idle frame walks the order
    // from the top rather than in whatever order a hash happens to yield.
    let nearest = |id: u32| -> u32 {
      points
        .iter()
        .map(|seen| seen.abs_diff(id))
        .min()
        .unwrap_or(id)
    };
    // How far from the freshest point. This is the tie-break, and it matters
    // more than it looks: with two displays open, the photograph a wall has
    // just travelled to and the slideshow's neighbour are both at distance one,
    // and the only thing that should separate them is which glass moved last.
    // Distance alone would leave it to hash order — and a test that asserted one
    // answer would pass on some machines and not on others.
    let freshest = |id: u32| -> u32 {
      points.first().map(|seen| seen.abs_diff(id)).unwrap_or(id)
    };
    // And lastly by number, so the choice is a fact rather than a roll.
    let id = self
      .pending
      .iter()
      .copied()
      .min_by_key(|id| (nearest(*id), freshest(*id), *id))?;
    // Taken out here rather than after the work. A file that will not decode
    // will not start decoding itself, and retrying it between every two good
    // photographs is a frame that has stopped making progress while looking as
    // though it is making some. It comes back on the next look.
    self.pending.take(&id);
    self.jobs.get(id as usize).cloned()
  }

  /// Writes one copy on a blocking thread, reporting the id if it landed.
  pub async fn make(job: Job) -> Option<u32> {
    let id = job.id;
    // Kept for the two failure lines, because the job itself goes into the
    // closure and takes its path with it.
    let keeper = job.keeper.clone();
    match task::spawn_blocking(move || write_serialized(&job)).await {
      Ok(Ok(())) => Some(id),
      Ok(Err(err)) => {
        debug!("no small copy for {}: {err}", keeper.display());
        None
      }
      // The blocking thread panicked, which is a fault rather than a bad file.
      Err(err) => {
        eprintln!("small copy of {} failed: {err}", keeper.display());
        None
      }
    }
  }
}

/// The result of a keeper edit and its optional thumbnail update.
pub(crate) struct EditResult {
  pub orientation: u16,
  pub thumbnail: Result<(), String>,
}

/// Edit a keeper and regenerate its small copy while excluding other
/// thumbnail writers. Both possible thumbnail spellings are removed before
/// the edit, so a crash leaves a missing copy rather than a stale one. The
/// caller supplies the edit; this module supplies the thumbnail write.
///
/// The photo read/write lock is dropped by the edit closure after the keeper
/// replacement, allowing new photo reads while the thumbnail is regenerated.
/// The thumbnail write lock remains held until the new copy is in place.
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

/// The whole of one small copy: read, turn, shrink, write.
///
/// Written under a temporary name and renamed into place, which is the argument
/// the hide already makes — a rename is atomic, so no display is ever handed
/// half a JPEG. A tile that arrives mid-generation gets the 404 it would have
/// got anyway, and is told once the file is really there.
fn write(job: &Job) -> Result<(), String> {
  // Read the keeper once for both operations. In particular, do not limit the
  // orientation read to a prefix: rotation may have appended a new IFD0 at the
  // end of a large EXIF block.
  let bytes = fs::read(&job.keeper).map_err(|err| err.to_string())?;
  let orientation = exif::orientation(&bytes);
  let decoded = decode_bytes(&bytes)?;
  // The decoder owns the pixels; release the compressed buffer before making
  // the full-size RGBA copies.
  drop(bytes);
  // Turned and flattened to three channels at full size, then shrunk once:
  // one resample rather than two, and a PNG with a soft alpha edge reaches the
  // same black ground as every JPEG beside it *before* shrinking blurs it into
  // its neighbours, which is the order that looks right.
  let flat = flatten(&turn(decoded.to_rgba8(), orientation));
  // The shape is decided here rather than left to the resampler: `thumbnail`
  // scales to exactly the dimensions it is handed and keeps nothing else, so
  // handing it a square box hands the wall a square photograph.
  let (width, height) = fitted(flat.width(), flat.height());
  // A keeper smaller than the box is copied rather than stretched. Blowing a
  // 120-pixel file up to 640 buys nothing a tile can show and costs the frame a
  // resample on every one of them.
  let small = if (width, height) == (flat.width(), flat.height()) {
    flat
  } else {
    thumbnail(&flat, width, height)
  };

  if let Some(parent) = job.thumb.parent() {
    fs::create_dir_all(parent)
      .map_err(|err| format!("{}: {err}", parent.display()))?;
  }
  // The temporary name is a suffix on the whole file name rather than
  // `with_extension`, which would discard everything after the last dot — and
  // names here are allowed to contain dots. It ends `.tmp`, so neither the scan
  // nor `/thumbs/` can ever mistake it for a picture.
  let mut temp = job.thumb.clone().into_os_string();
  temp.push(".tmp");
  let temp = PathBuf::from(temp);
  let made = (|| -> Result<(), String> {
    let file = File::create(&temp).map_err(|err| err.to_string())?;
    let mut writer = BufWriter::new(file);
    // The dimensions the pixels actually have, not the ones `fitted` asked
    // for: the resampler keeps the proportions and rounds, and an encoder
    // handed a buffer for one size and a header for another refuses the whole
    // photograph over a row.
    let (written, high) = (small.width(), small.height());
    let raw = small.into_raw();
    JpegEncoder::new_with_quality(&mut writer, QUALITY)
      .write_image(&raw, written, high, ExtendedColorType::Rgb8)
      .map_err(|err| err.to_string())?;
    writer.flush().map_err(|err| err.to_string())?;
    Ok(())
  })();
  // A half-written file under a name nothing looks for is worse than nothing,
  // because the rename below would promote it.
  if made.is_err() {
    fs::remove_file(&temp).ok();
  }
  made?;
  fs::rename(&temp, &job.thumb).map_err(|err| err.to_string())
}

/// The size a small copy is written at: the longer edge at [`EDGE`], the other
/// edge in the photograph's own proportion, and neither edge past what the
/// keeper has to give.
fn fitted(width: u32, height: u32) -> (u32, u32) {
  if width.max(height) <= EDGE {
    return (width, height);
  }
  // The ratio is worked out long-edge-first and then put back the way it came,
  // so that a portrait and its landscape twin differ only by which number is
  // which rather than by a row lost to the order the arithmetic was written in.
  let portrait = height > width;
  let (long, short) = if portrait {
    (height, width)
  } else {
    (width, height)
  };
  // Rounded rather than truncated, so a 6000x4000 frame lands on 427 and not 426.
  let other = (u64::from(short) * u64::from(EDGE)
    + u64::from(long) / 2)
    / u64::from(long);
  // A photograph one pixel deep still has to be one pixel deep, not zero.
  let other = other.max(1) as u32;
  if portrait {
    (other, EDGE)
  } else {
    (EDGE, other)
  }
}

/// Decodes an in-memory keeper, refusing one whose own header claims more than
/// [`MAX_PIXELS`].
fn decode_bytes(bytes: &[u8]) -> Result<DynamicImage, String> {
  // The extension has already been through `is_photo`, so this is a guess the
  // scan made; guessing again is what reads a file honestly when a `.jpg` turns
  // out to hold a PNG.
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

/// Turns a decoded bitmap the way the keeper's `Orientation` asks.
///
/// The turn is baked into the pixels and no orientation is written out, which is
/// what makes a tile correct on a browser that reads the tag *and* on one that
/// ignores it — see [`crate::exif`]. The eight cases are spelled out here rather
/// than left to the crate's own orientation handling because the mapping is a
/// published table of eight lines, and a crate's rotation direction is exactly
/// the sort of thing to hold still with a test rather than trust.
pub(crate) fn turn(pixels: RgbaImage, orientation: u16) -> RgbaImage {
  // A mirror first, then a turn: of the eight cases three are mirrored, and the
  // two diagonal mirrorings are a mirror plus a quarter turn each.
  let turned = match orientation {
    2 | 5 | 7 => mirror(&pixels, true),
    4 => mirror(&pixels, false),
    _ => pixels,
  };
  match orientation {
    3 => rotate180(&turned),
    5 | 8 => rotate270(&turned),
    6 | 7 => rotate90(&turned),
    // 1, and anything the parser could not make sense of, which it has already
    // reported as 1.
    _ => turned,
  }
}

/// Mirrors a bitmap, left-to-right or top-to-bottom.
///
/// Written here rather than taken from the crate because it is six lines and the
/// crate's signature for the same operation has changed shape between releases.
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

/// Drops the alpha channel onto black.
///
/// Black because that is what a tile is: a PNG with a transparent background
/// becomes a photograph on the same ground as every JPEG beside it rather than
/// an undefined one.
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

/// Remove the temporary names a killed run left anywhere under `dir`.
///
/// A copy is written `.tmp`-then-renamed, and a process killed between the two leaves
/// the temporary file behind for ever: nothing looks for it, nothing sweeps it, and a
/// folder full of them is indistinguishable from a library that never finished. So the
/// frame sweeps its temporary namespace at startup. A `.part` beside this folder
/// belongs to another program writing the same cache, and is not ours to clear.
/// Symlinked directories are not followed, keeping the sweep inside the cache tree.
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

/// The jobs a library implies: every keeper, and the small copy it should have.
///
/// A copy is the keeper's path relative to the library, under the thumbnail
/// folder, ending `.jpg` — [`crate::library::thumb_name`], the one rule shared
/// between making a copy and serving one. Two places that disagree about a file
/// name produce a wall of black tiles and nothing in the log, so it is a
/// function and not a habit.
///
/// This is also where a job's `id` becomes its index — see [`Job`]. The assert
/// is the cheap version of noticing, at startup in a debug build, what would
/// otherwise surface as every thumbnail of the wrong photograph.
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

  /// A fresh scratch folder per call, so two tests that ask for the same name
  /// cannot reach into each other's files.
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

  /// A wide keeper with a hard vertical edge, so a copy that came out the wrong
  /// size, or the wrong way round, shows up in the numbers instead of looking
  /// plausible.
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

  /// A PNG chunk with a real CRC, for metadata fixtures that must survive the
  /// decoder as well as the writer.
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

    // An empty IFD0 followed by enough trailing data to put the new IFD0 past
    // the old 256 KiB orientation prefix. The rest of the TIFF is zeroed.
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
    // 1200x400 turned counterclockwise is 400x1200, then fitted to 213x640.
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

  /// The box is a maximum in one direction only, and the photograph's own
  /// proportions survive it.
  #[test]
  fn the_box_leaves_the_shape_alone() {
    assert_eq!(fitted(6000, 4000), (640, 427));
    // The same photograph turned: the two differ only by which number is which.
    assert_eq!(fitted(4000, 6000), (427, 640));
    assert_eq!(fitted(1200, 1200), (640, 640));
    // Nothing is invented: a keeper that already fits is left at its own size.
    assert_eq!(fitted(120, 300), (120, 300));
    assert_eq!(fitted(EDGE, EDGE), (EDGE, EDGE));
    // A photograph one pixel deep is still a photograph.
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
    // A JPEG out whatever went in, because this is the file `/thumbs/` calls
    // `image/jpeg` and the bytes have to agree with that.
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
    // Renamed out of the way, so nothing can be served half-written and nothing
    // is left for a later run to wonder about.
    assert!(!dir.join("keeper.jpg.tmp").exists());
    fs::remove_dir_all(&dir).ok();
  }

  /// A killed run's temporary name is cleared at startup, including in subfolders.
  /// Tiles and another writer's `.part` files are left alone.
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
    // Nothing left under the temporary name for a later run to promote, and no
    // empty file where a thumbnail would be looked for.
    assert!(!dir.join("out.jpg.tmp").exists());
    assert!(!dir.join("out.jpg").exists());
    fs::remove_dir_all(&dir).ok();
  }

  /// The other half of the size rule, which only shows on small files: the
  /// phone snapshots of the world are regularly narrower than a tile, and
  /// resampling one up costs a thumbnail worse than the box it fills.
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
    // Nearest the photograph on the glass, then outwards from there.
    let made: Vec<u32> =
      (0..5).map(|_| maker.next().unwrap().id).collect();
    assert_eq!(made, vec![7, 6, 8, 5, 9]);
    fs::remove_dir_all(&dir).ok();
  }

  /// The whole point of not keeping a queue: a wall that travels is answered by
  /// the next choice, with nothing to reorder and nothing stale left behind.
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
    // Halfway down the queue the wall goes to the far end of the library.
    demand.look(900);
    // The next copy is the one under the wall and then its two neighbours: the
    // frame followed the glass with nothing reordered.
    assert_eq!(maker.next().unwrap().id, 900);
    assert_eq!(maker.next().unwrap().id, 899);
    assert_eq!(maker.next().unwrap().id, 901);
    // And the glass that was left behind is still owed its copies. It is one
    // away from the point the wall abandoned, so it outranks the next ring
    // round 900 — distance decides the order, freshness only settles ties.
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

  /// Several displays, several points to be near: the wall in the hallway is
  /// somebody's wall too.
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

  /// A wall asks for copies by name and never by number, so a refused one has to
  /// be readable as "somebody is looking at this photograph".
  #[test]
  fn a_refused_copy_says_where_the_wall_is() {
    let listing = vec![
      (0, "trip/beach.jpg".to_string()),
      (1, "party/beach.png".to_string()),
    ];
    let demand = Demand::new(&listing);
    // Two photographs called `beach` in different folders: the folder is part of
    // the answer, or the wall would be looking at the wrong one.
    demand.looked_at("party/beach.jpg");
    assert_eq!(demand.points(), vec![1]);
    demand.looked_at("trip/beach.jpg");
    assert_eq!(demand.points(), vec![0, 1]);
    // The keeper's own name means the same photograph, because that is the name
    // the wall was handed — which is the case a PNG reaches.
    demand.looked_at("party/beach.png");
    assert_eq!(demand.points()[0], 1);
    // A name the library does not have is a name nobody is looking at.
    demand.looked_at("elsewhere.jpg");
    assert_eq!(demand.points(), vec![1, 0]);
  }

  /// The gate is the listing, not the folder of tiles: both spellings of a photo in
  /// `final/` are known, and a name the scan never handed out is refused however much
  /// of a small copy exists on disk.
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

  /// The focus list is short and the freshest thing in it wins, so a slideshow
  /// that walked here through nine hundred photographs does not spend the
  /// evening making copies of where it has been.
  #[test]
  fn the_focus_list_holds_the_recent_walls() {
    let demand = Demand::new(&[]);
    for id in 0..20 {
      demand.look(id);
    }
    assert_eq!(demand.points().len(), FOCUS);
    assert_eq!(demand.points()[0], 19);
    // Asking again for a photo already in the list makes it the freshest point
    // rather than a duplicate, which is what a window of six asking for the
    // same neighbourhood looks like.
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
    // And having made it, there is nothing left until the next look.
    assert!(maker.next().is_none());
    fs::remove_dir_all(&dir).ok();
  }

  /// A photograph that has already been given a copy by something else —
  /// `photo-collect`, or the hour before — is not made again.
  #[test]
  fn a_copy_someone_else_made_is_left_alone() {
    let dir = scratch("already");
    let thumb = dir.join("keeper.jpg");
    fs::write(&thumb, b"already a thumbnail, not mine").unwrap();
    let jobs = vec![job(0, dir.join("keeper.jpg"), thumb.clone())];
    assert!(Maker::missing(&jobs).is_empty());
    // And it is still there afterwards: the frame does not overwrite a cache it
    // did not write.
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

  /// A wide frame with a different colour in every corner, so that a turn can be
  /// followed rather than guessed at, and so a mirror cannot pass for a turn.
  fn corners() -> RgbaImage {
    let mut image = RgbaImage::new(4, 2);
    image.put_pixel(0, 0, Rgba(RED)); // top left
    image.put_pixel(3, 0, Rgba(GREEN)); // top right
    image.put_pixel(0, 1, Rgba(BLUE)); // bottom left
    image.put_pixel(3, 1, Rgba(YELLOW)); // bottom right
    image
  }

  /// The same four colours, as blocks big enough that JPEG's chroma subsampling and
  /// ringing cannot move a corner onto the wrong colour. A 4×2 fixture survives a
  /// round trip as a coin toss; a block a quarter of the short edge survives it as a
  /// fact.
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

  /// The four corner colours, read half-way into the blocks: [top-left, top-right,
  /// bottom-left, bottom-right].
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

  /// Where the four corners above land, one row per orientation.
  ///
  /// Written out from the published table rather than derived from `turn`, which
  /// is the whole point: a test that recomputed the answer from the code under
  /// test could not notice a rotation the wrong way round.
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

  /// The rotation table, all eight rows, plus the shape each one implies.
  #[test]
  fn the_eight_orientations_are_the_eight_the_table_says() {
    for orientation in 1..=8u16 {
      let out = turn(corners(), orientation);
      // The four turns and the two diagonals trade width for height; `1` and the
      // two straight mirrorings do not.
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

  /// The one case worth naming, because it is the one that arrives by the
  /// thousand: a portrait from a phone.
  #[test]
  fn orientation_six_turns_a_wide_frame_upright() {
    let turned = turn(corners(), 6);
    assert_eq!((turned.width(), turned.height()), (2, 4));
    // The bottom-left of the stored pixels becomes the top-left of the picture,
    // which is clockwise and not the other way round.
    assert_eq!(turned.get_pixel(0, 0).0, BLUE);
    assert_eq!(turned.get_pixel(1, 3).0, GREEN);
  }

  /// `image` as JPEG, at a quality high enough that the fixture survives its own
  /// round trip — the tile's own quality is not what this test is about.
  fn jpeg(image: &RgbaImage) -> Vec<u8> {
    let rgb = DynamicImage::ImageRgba8(image.clone()).to_rgb8();
    let (w, h) = rgb.dimensions();
    let mut buf = Vec::new();
    JpegEncoder::new_with_quality(&mut buf, 95)
      .write_image(rgb.as_raw(), w, h, ExtendedColorType::Rgb8)
      .unwrap();
    buf
  }

  /// `jpeg` with a one-field EXIF APP1 spliced in behind SOI, saying `orientation`.
  ///
  /// Hand-written — twenty-odd bytes of little-endian TIFF with `0x0112` in it — so
  /// the fixture owns the whole of the thing a thumbnail must not contain: the
  /// marker, the segment, and the tag. Splicing it the way a keeper is stamped would
  /// be exactly the shortcut a well-meant change would take.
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

  /// Whether a file holds the EXIF marker `Exif\0\0` anywhere in it. A byte scan and
  /// not a parse, because the claim is that there is nothing there for a viewer to
  /// read — a parser quietly defaulting an unreadable file to 1 would pass the test
  /// for the wrong reason.
  fn carries_exif(bytes: &[u8]) -> bool {
    const MARKER: &[u8] = b"Exif\0\0";
    bytes.windows(MARKER.len()).any(|w| w == MARKER)
  }

  /// The rule that breaks quietly, end to end. A keeper stored the way a phone stores
  /// one — sideways, with a tag saying which way to turn it — and a tile written from
  /// it by `write`, which is the whole path: the tag read from the file,
  /// the turn, the shrink, the encode, the rename. Both halves are asserted on the
  /// file that landed, not on an intermediate image: the corners say the turn went
  /// into the pixels, and a byte scan says no tag is left for a viewer to disagree
  /// with.
  #[test]
  fn a_tagged_keeper_gives_an_upright_tile_with_no_exif() {
    // The picture as taken — a portrait, one colour per corner — then as a phone
    // stores it: turned back through a quarter turn, with the tag that says turn me
    // clockwise and I stand up.
    let upright = corner_blocks(20, 40);
    let stored = image::imageops::rotate270(&upright);
    let dir = scratch("orientation");
    let keepers = dir.join("final");
    let thumbs = dir.join("thumbs");
    fs::create_dir_all(&keepers).unwrap();
    let keeper_path = keepers.join("IMG_4000.jpg");
    fs::write(&keeper_path, tag_orientation(&jpeg(&stored), 6))
      .unwrap();

    // Three claims about the fixture before anything is made from it, because a
    // fixture that quietly lost its tag would let everything below pass by proving
    // nothing.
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
    // Nearest, rather than equal: the picture went through a JPEG on the way in and
    // another on the way out, and a flat block comes back a few units off in each
    // channel. What has to hold is which corner is which.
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

  /// A transparency has to land on the same ground as everything else, or a PNG
  /// with an alpha edge arrives on the wall over whatever happened to be in
  /// memory behind it.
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
    // A small copy is a JPEG wherever the keeper came from, and keeps the folder
    // it was found in.
    assert_eq!(made[0].thumb, dir.join("thumbs/a.jpg"));
    assert_eq!(made[1].thumb, dir.join("thumbs/trip/b.jpg"));
    fs::remove_dir_all(&dir).ok();
  }
}
