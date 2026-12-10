use crate::config::Config;
use crate::frame;
use crate::library::Library;
use crate::protocol::{state, welcome, Command, SlideState};
use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender};
use std::{
  collections::{HashMap, HashSet},
  fs, io,
  path::{Path, PathBuf},
  time::{Duration, Instant},
};
use tokio::time::{interval, MissedTickBehavior};
use tokio_tungstenite::tungstenite::{protocol::Message, Bytes};

/// How often the loop compares the clock against the slideshow's timers.
const TICK: Duration = Duration::from_millis(200);

/// Frames kept rendered either side of the current photo, so a swipe in
/// either direction paints immediately.
const KEEP: i64 = 1;

/// Messages a client may be behind before we stop queueing frames for it.
const BACKLOG: usize = 2;

/// How often to log that the frame is alive. Rare enough to spare the
/// SD card, frequent enough to tell a stuck frame from a quiet one in
/// the journal over many days.
const HEARTBEAT: Duration = Duration::from_secs(600);

/// The slideshow is one shared clock: one index, two timers and a cache of
/// rendered frames that every connected display draws from. Timing is
/// derived from two instants — when the current photo went up, and when a
/// manual pause ends — so there is no per-client state to keep in sync.
pub struct Slideshow {
  cfg: Config,
  library: Library,
  /// Where render tasks report back to.
  cmds: UnboundedSender<Command>,
  index: usize,
  /// When the current photo went up. The next automatic advance is one
  /// interval later.
  changed_at: Instant,
  /// When a manual pause ends, or None while the slideshow runs.
  resume_at: Option<Instant>,
  /// Rendered frames by index, each ready to send as-is.
  frames: HashMap<usize, Bytes>,
  /// Photos that failed to decode, so they are skipped rather than
  /// retried on every tick.
  failed: HashSet<usize>,
  /// The index being rendered right now, if any.
  preparing: Option<usize>,
  /// Bumped whenever a photo leaves the order. Renders report the epoch
  /// they started in, because a position alone stops meaning the same
  /// photo once the photos before it shift down.
  epoch: u64,
  clients: Vec<UnboundedSender<Message>>,
}

/// What the clock says the slideshow owes the clients.
#[derive(Debug, PartialEq, Eq)]
enum Beat {
  Nothing,
  /// The manual pause ran out: start a fresh interval.
  Resume,
  /// A full interval elapsed: show the next photo.
  Advance,
}

impl Slideshow {
  pub fn new(
    cfg: Config,
    library: Library,
    cmds: UnboundedSender<Command>,
  ) -> Slideshow {
    Slideshow {
      cfg,
      library,
      cmds,
      index: 0,
      changed_at: Instant::now(),
      resume_at: None,
      frames: HashMap::new(),
      failed: HashSet::new(),
      preparing: None,
      epoch: 0,
      clients: Vec::new(),
    }
  }

  fn state(&self) -> SlideState {
    SlideState {
      index: self.index as u32,
      total: self.library.len() as u32,
      interval_ms: self.cfg.interval.as_millis() as u64,
      paused: self.resume_at.is_some(),
      name: if self.library.is_empty() {
        String::new()
      } else {
        self.library.name(self.index)
      },
    }
  }

  /// The index `delta` photos away, wrapping in both directions.
  fn wrap(&self, delta: i64) -> usize {
    let len = self.library.len() as i64;
    if len == 0 {
      return 0;
    }
    (self.index as i64 + delta).rem_euclid(len) as usize
  }

  /// True once this photo is on hand, or known to be unusable.
  fn ready(&self, index: usize) -> bool {
    self.frames.contains_key(&index) || self.failed.contains(&index)
  }

  fn beat(&self, now: Instant) -> Beat {
    match self.resume_at {
      Some(resume) if now >= resume => Beat::Resume,
      Some(_) => Beat::Nothing,
      None if now >= self.changed_at + self.cfg.interval => {
        Beat::Advance
      }
      None => Beat::Nothing,
    }
  }

  /// Moves the slideshow and drops frames nobody will ask for again.
  fn move_to(&mut self, delta: i64, now: Instant) {
    if self.library.is_empty() {
      return;
    }
    self.index = self.wrap(delta);
    self.changed_at = now;
    debug!("showing {} of {}", self.index + 1, self.library.len());
    let keep: Vec<usize> =
      (-KEEP..=KEEP).map(|d| self.wrap(d)).collect();
    self.frames.retain(|index, _| keep.contains(index));
  }

  /// The interval elapsed on its own, so show the next photo.
  fn auto_advance(&mut self, now: Instant) {
    self.move_to(1, now);
    self.publish_state();
    self.publish_frame();
  }

  /// A swipe moved the photo, so hold the slideshow long enough to look
  /// around without it moving again.
  fn step(&mut self, delta: i64, now: Instant) {
    self.move_to(delta, now);
    self.resume_at = Some(now + self.cfg.pause);
    self.publish_state();
    self.publish_frame();
  }

  /// The pause expired: start a fresh interval, so the photo the viewer
  /// stopped on gets its full time on screen.
  fn resume(&mut self, now: Instant) {
    self.resume_at = None;
    self.changed_at = now;
    self.publish_state();
  }

  /// True while at least one display is still listening. Dead channels
  /// are dropped here, so this is the single answer to "is anyone
  /// watching?" — the slideshow does no work when the answer is no.
  fn watching(&mut self) -> bool {
    self.clients.retain(|tx| !tx.is_closed());
    !self.clients.is_empty()
  }

  /// Logs that the frame is alive, how far through the library it is
  /// and how many displays are attached, so days of journal show the
  /// slideshow still turning without a line per slide.
  fn heartbeat(&mut self) {
    self.watching();
    let total = self.library.len();
    let photo = if total == 0 { 0 } else { self.index + 1 };
    println!(
      "heartbeat: photo {photo} of {total}, {} display(s){}",
      self.clients.len(),
      if self.resume_at.is_some() {
        ", paused"
      } else {
        ""
      }
    );
  }

  fn join(&mut self, tx: UnboundedSender<Message>) {
    // A display arriving at an idle frame starts a fresh interval, so it
    // sees the photo it walked in on for its full time.
    if !self.watching() {
      self.changed_at = Instant::now();
    }
    let _ = tx.unbounded_send(welcome(self.state()));
    if let Some(frame) = self.frames.get(&self.index) {
      let _ = tx.unbounded_send(Message::binary(frame.clone()));
    }
    self.clients.push(tx);
  }

  fn sync(&mut self, tx: UnboundedSender<Message>) {
    if let Some(frame) = self.frames.get(&self.index) {
      let _ = tx.unbounded_send(Message::binary(frame.clone()));
    }
  }

  fn prepared(&mut self, epoch: u64, index: usize, frame: Bytes) {
    // A render still in flight when a photo was hidden now holds a frame
    // for a position that shows a different photo; drop it rather than
    // cache the wrong picture under the right index.
    if epoch != self.epoch || self.preparing != Some(index) {
      return;
    }
    self.preparing = None;
    self.frames.insert(index, frame);
    if index == self.index {
      self.publish_frame();
    }
  }

  fn failed(&mut self, epoch: u64, index: usize, now: Instant) {
    // As with `prepared`: a stale failure would mark a good photo broken
    // and move the slideshow past it.
    if epoch != self.epoch || self.preparing != Some(index) {
      return;
    }
    self.preparing = None;
    self.failed.insert(index);
    // A broken photo must not wedge the frame on black, so move past it.
    if index == self.index && self.failed.len() < self.library.len() {
      self.move_to(1, now);
      self.publish_state();
      self.publish_frame();
    }
  }

  /// Moves the photo on screen into the hidden folder, then carries on
  /// with the photo that followed it. Keeping the relative path means two
  /// `IMG_0001.jpg` from different folders stay apart, and a name already
  /// put away is numbered rather than overwritten. A failed move leaves
  /// the photo where it is, and the slideshow untouched. On one
  /// filesystem the move is a metadata rename, so it is cheap enough to
  /// do here rather than add a round trip through a render-style task.
  fn hide(&mut self, now: Instant) {
    if self.library.is_empty() {
      return;
    }
    let from = self.library.path(self.index).to_path_buf();
    let to =
      free_name(&self.cfg.hidden.join(self.library.name(self.index)));
    if let Err(err) = move_photo(&from, &to) {
      eprintln!("could not hide {}: {err}", from.display());
      return;
    }
    debug!("hid {} as {}", from.display(), to.display());
    self.library.remove(self.index);
    // The gap now holds the photo that followed it; removing the last
    // photo wraps back to the first.
    self.index = if self.library.is_empty() {
      0
    } else {
      self.index % self.library.len()
    };
    // Every position after the gap names a different file, so no cached
    // frame can be trusted, and no render in flight reports a position
    // that still means what it did when it started.
    self.frames.clear();
    self.failed.clear();
    self.preparing = None;
    self.epoch += 1;
    self.changed_at = now;
    self.publish_state();
  }

  fn publish_state(&mut self) {
    let msg = state(self.state());
    self
      .clients
      .retain(|tx| tx.unbounded_send(msg.clone()).is_ok());
  }

  fn publish_frame(&mut self) {
    let Some(frame) = self.frames.get(&self.index).cloned() else {
      return;
    };
    let msg = Message::binary(frame);
    self.clients.retain(|tx| {
      // A display that is still draining earlier frames would otherwise
      // pile up megabytes while it is asleep or off the network. It asks
      // for the current frame itself once it catches up, so skipping is
      // safe; a dead channel is dropped.
      if tx.len() > BACKLOG {
        return true;
      }
      tx.unbounded_send(msg.clone()).is_ok()
    });
  }

  /// Keeps exactly one render in flight, most useful first: the current
  /// photo, then the next (so it is ready before the interval ends), then
  /// the previous (so a swipe back is instant).
  fn prepare(&mut self) {
    if self.preparing.is_some() || self.library.is_empty() {
      return;
    }
    // Decoding a photo for a display that is not there is pure waste, so
    // the first frame is rendered when the first client joins.
    if !self.watching() {
      return;
    }
    let wanted = [0, 1, -1]
      .into_iter()
      .map(|delta| self.wrap(delta))
      .find(|index| !self.ready(*index));
    let Some(index) = wanted else {
      return;
    };
    self.preparing = Some(index);
    let path = self.library.path(index).to_path_buf();
    let (width, height) = (self.cfg.width, self.cfg.height);
    let quality = self.cfg.quality;
    let epoch = self.epoch;
    let cmds = self.cmds.clone();
    // Decoding and scaling a full-size photo is far too slow for the
    // async loop, so it happens on a blocking thread and reports back.
    // It says how long it took, because on a slow disk or a huge photo
    // that is the difference between a photo and a black screen.
    tokio::task::spawn_blocking(move || {
      let started = Instant::now();
      let cmd = match frame::render(
        &path,
        index as u32,
        width,
        height,
        quality,
      ) {
        Ok(frame) => {
          debug!(
            "rendered {} in {}ms ({} KB)",
            index + 1,
            started.elapsed().as_millis(),
            frame.len() / 1024
          );
          Command::Prepared(epoch, index, frame)
        }
        Err(err) => {
          eprintln!("skipping {}: {err}", path.display());
          Command::Failed(epoch, index)
        }
      };
      cmds.unbounded_send(cmd).ok();
    });
  }

  pub fn handle(&mut self, cmd: Command) {
    let now = Instant::now();
    match cmd {
      Command::Join(tx) => self.join(tx),
      Command::Step(delta) => self.step(i64::from(delta), now),
      Command::Hide => self.hide(now),
      Command::Sync(tx) => self.sync(tx),
      Command::Prepared(epoch, index, frame) => {
        self.prepared(epoch, index, frame)
      }
      Command::Failed(epoch, index) => self.failed(epoch, index, now),
    }
    self.prepare();
  }

  pub fn tick(&mut self, now: Instant) {
    // With no display connected there is nothing to advance to: the
    // slideshow holds its photo and the clock is not consulted.
    if !self.watching() {
      return;
    }
    match self.beat(now) {
      Beat::Nothing => {}
      Beat::Resume => self.resume(now),
      Beat::Advance => self.auto_advance(now),
    }
    self.prepare();
  }
}

/// Renames a photo into the hidden folder, creating the subfolders its
/// relative path needs. On one filesystem a rename is metadata only: no
/// copying, no re-encoding, and the file keeps its own timestamp.
fn move_photo(from: &Path, to: &Path) -> io::Result<()> {
  if let Some(parent) = to.parent() {
    fs::create_dir_all(parent)?;
  }
  fs::rename(from, to)
}

/// `path`, or `path` numbered `-1`, `-2`... where something already sits,
/// so hiding one photo never destroys another already put away.
fn free_name(path: &Path) -> PathBuf {
  let mut candidate = path.to_path_buf();
  let mut n = 0;
  while candidate.exists() {
    n += 1;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    candidate = match path.extension() {
      Some(ext) => path.with_file_name(format!(
        "{stem}-{n}.{}",
        ext.to_string_lossy()
      )),
      None => path.with_file_name(format!("{stem}-{n}")),
    };
  }
  candidate
}

pub async fn slideshow_loop(
  mut rx: UnboundedReceiver<Command>,
  cmds: UnboundedSender<Command>,
  cfg: Config,
  library: Library,
) {
  let mut show = Slideshow::new(cfg, library, cmds);
  let mut ticker = interval(TICK);
  ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
  let mut heartbeat = interval(HEARTBEAT);
  heartbeat.set_missed_tick_behavior(MissedTickBehavior::Delay);
  loop {
    tokio::select! {
      Ok(cmd) = rx.recv() => show.handle(cmd),
      _ = ticker.tick() => show.tick(Instant::now()),
      _ = heartbeat.tick() => show.heartbeat(),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use futures_channel::mpsc::unbounded;
  use std::fs;

  /// A slideshow over `count` photos that never actually exist: the pure
  /// timing logic never reads them.
  fn slideshow(name: &str, count: usize) -> Slideshow {
    let dir = std::env::temp_dir().join(format!(
      "photo-frame-show-{}-{name}",
      std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for index in 0..count {
      fs::write(dir.join(format!("{index}.jpg")), b"x").unwrap();
    }
    let library =
      Library::scan(&dir, 0, &dir.join(".hidden")).unwrap();
    fs::remove_dir_all(&dir).unwrap();
    let cfg = Config::parse(Some("0.0.0.0:0".to_string()), |_| None);
    Slideshow::new(cfg, library, unbounded().0)
  }

  #[test]
  fn a_swipe_moves_and_pauses() {
    let mut show = slideshow("swipe", 3);
    let now = Instant::now();
    show.step(-1, now);
    assert_eq!(
      show.index, 2,
      "paging back from the first photo wraps"
    );
    assert!(show.state().paused);
    assert_eq!(
      show.beat(now + Duration::from_secs(1)),
      Beat::Nothing,
      "no automatic advance while the viewer is looking around"
    );
  }

  #[test]
  fn the_pause_runs_out_then_a_full_interval_passes() {
    let mut show = slideshow("pause", 3);
    let now = Instant::now();
    show.step(1, now);
    let resume = now + show.cfg.pause;
    assert_eq!(
      show.beat(resume - Duration::from_millis(1)),
      Beat::Nothing
    );
    assert_eq!(show.beat(resume), Beat::Resume);
    show.resume(resume);
    assert!(!show.state().paused);
    assert_eq!(
      show
        .beat(resume + show.cfg.interval - Duration::from_millis(1)),
      Beat::Nothing,
      "the photo the viewer stopped on gets its full time"
    );
    assert_eq!(show.beat(resume + show.cfg.interval), Beat::Advance);
  }

  #[test]
  fn an_unwatched_slideshow_holds_its_photo() {
    let mut show = slideshow("idle", 3);
    let now = Instant::now();
    show.tick(now + show.cfg.interval);
    show.tick(now + show.cfg.interval * 100);
    assert_eq!(show.index, 0, "no display, so nothing to advance to");
    assert!(
      show.frames.is_empty(),
      "and no photo is decoded for nobody"
    );
  }

  #[test]
  fn the_last_display_leaving_stops_the_clock() {
    let mut show = slideshow("leave", 3);
    let (tx, display) = unbounded::<Message>();
    show.join(tx);
    assert!(show.watching());
    drop(display);
    let now = Instant::now();
    show.tick(now + show.cfg.interval);
    assert_eq!(show.index, 0);
  }

  #[test]
  fn a_display_joining_starts_a_fresh_interval() {
    let mut show = slideshow("join", 3);
    let now = Instant::now();
    // A long time passes with nobody watching.
    show.tick(now + Duration::from_secs(3600));
    let (tx, _display) = unbounded::<Message>();
    show.join(tx);
    let joined = Instant::now();
    assert_eq!(
      show.beat(
        joined + show.cfg.interval - Duration::from_millis(100)
      ),
      Beat::Nothing,
      "the photo it walked in on gets its full time"
    );
    assert_eq!(show.beat(joined + show.cfg.interval), Beat::Advance);
  }

  #[test]
  fn an_untouched_slideshow_advances_once_per_interval() {
    let mut show = slideshow("auto", 3);
    let now = Instant::now();
    assert_eq!(show.beat(now + show.cfg.interval), Beat::Advance);
    show.auto_advance(now + show.cfg.interval);
    assert_eq!(show.index, 1);
    assert!(!show.state().paused);
    assert_eq!(
      show.beat(now + show.cfg.interval),
      Beat::Nothing,
      "the clock restarted when the photo changed"
    );
  }

  #[test]
  fn wrapping_works_both_ways() {
    let mut show = slideshow("wrap", 3);
    show.move_to(1, Instant::now());
    show.move_to(1, Instant::now());
    assert_eq!(show.index, 2);
    show.move_to(1, Instant::now());
    assert_eq!(
      show.index, 0,
      "the last photo leads back to the first"
    );
    show.move_to(-1, Instant::now());
    assert_eq!(show.index, 2);
  }

  #[test]
  fn an_empty_library_stays_put() {
    let mut show = slideshow("empty", 0);
    let now = Instant::now();
    show.step(1, now);
    assert_eq!(show.index, 0);
    assert_eq!(show.state().total, 0);
  }

  #[test]
  fn frames_far_from_the_current_photo_are_dropped() {
    let mut show = slideshow("cache", 6);
    for index in 0..6 {
      show.frames.insert(index, Bytes::from_static(b"f"));
    }
    show.move_to(1, Instant::now());
    let mut kept: Vec<usize> = show.frames.keys().copied().collect();
    kept.sort();
    assert_eq!(
      kept,
      vec![0, 1, 2],
      "only prev, current and next stay"
    );
  }

  /// A slideshow over a live scratch tree, so hiding can actually move
  /// files. The caller removes the returned folder when done.
  fn living(name: &str, files: &[&str]) -> (Slideshow, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
      "photo-frame-hide-{}-{name}",
      std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for file in files {
      let path = dir.join(file);
      if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
      }
      fs::write(&path, b"x").unwrap();
    }
    let hidden = dir.join(".hidden");
    let library = Library::scan(&dir, 0, &hidden).unwrap();
    let mut cfg =
      Config::parse(Some("0.0.0.0:0".to_string()), |_| None);
    cfg.hidden = hidden;
    (Slideshow::new(cfg, library, unbounded().0), dir)
  }

  #[test]
  fn hiding_moves_the_photo_out_and_shows_the_next() {
    let (mut show, dir) = living("out", &["a.jpg", "b.jpg", "c.jpg"]);
    let gone = show.library.path(show.index).to_path_buf();
    let relative = show.library.name(show.index);
    let next = show
      .library
      .path((show.index + 1) % show.library.len())
      .to_path_buf();
    show.frames.insert(show.index, Bytes::from_static(b"f"));

    show.hide(Instant::now());

    assert!(!gone.exists(), "the file left the photo tree");
    assert!(
      dir.join(".hidden").join(&relative).exists(),
      "and sits under the hidden folder at its relative path"
    );
    assert_eq!(show.library.len(), 2);
    assert_eq!(
      show.library.path(show.index),
      next.as_path(),
      "the photo after the gap takes its place"
    );
    assert!(
      show.frames.is_empty(),
      "shifted indices invalidate the cache"
    );
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn hiding_the_last_photo_wraps_to_the_first() {
    let (mut show, dir) =
      living("wrap", &["a.jpg", "b.jpg", "c.jpg"]);
    show.index = 2;
    let first = show.library.path(0).to_path_buf();
    show.hide(Instant::now());
    assert_eq!(show.index, 0);
    assert_eq!(show.library.path(0), first);
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn hiding_never_overwrites_a_photo_already_put_away() {
    let (mut show, dir) = living("clash", &["a.jpg"]);
    let name = show.library.name(0);
    let hidden = dir.join(".hidden");
    fs::create_dir_all(&hidden).unwrap();
    fs::write(hidden.join(&name), b"old").unwrap();

    show.hide(Instant::now());

    assert_eq!(
      fs::read(hidden.join(&name)).unwrap(),
      b"old",
      "the photo already there is untouched"
    );
    assert!(
      hidden.join("a-1.jpg").exists(),
      "the new one is numbered instead"
    );
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_render_from_before_a_hide_is_dropped() {
    let (mut show, dir) = living("stale", &["a.jpg", "b.jpg"]);
    let stale = show.epoch;
    show.hide(Instant::now());
    // A render that started before the hide reports the position the
    // next photo now occupies; only the epoch tells them apart.
    show.preparing = Some(show.index);
    show.prepared(stale, show.index, Bytes::from_static(b"stale"));
    assert!(
      show.frames.is_empty(),
      "a removed photo's pixels never come back"
    );
    show.preparing = Some(show.index);
    show.failed(stale, show.index, Instant::now());
    assert!(
      !show.failed.contains(&show.index),
      "and a stale failure cannot skip a good photo"
    );
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn hiding_an_empty_library_is_a_no_op() {
    let mut show = slideshow("none", 0);
    show.hide(Instant::now());
    assert_eq!(show.state().total, 0);
  }

  /// The whole pipeline through the command channel: a display joins,
  /// gets the state, then real pixels, then pages with a swipe.
  #[tokio::test]
  async fn a_display_gets_state_then_pixels() {
    use crate::frame::HEADER;
    use image::{Rgb, RgbImage};

    let dir = std::env::temp_dir()
      .join(format!("photo-frame-pipe-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for (name, color) in
      [("a.png", [255, 0, 0]), ("b.png", [0, 0, 255])]
    {
      let mut photo = RgbImage::new(8, 8);
      for pixel in photo.pixels_mut() {
        *pixel = Rgb(color);
      }
      photo.save(dir.join(name)).unwrap();
    }
    let library =
      Library::scan(&dir, 0, &dir.join(".hidden")).unwrap();
    assert_eq!(library.len(), 2);
    let first_name = library.name(0);
    let cfg = Config::parse(Some("0.0.0.0:0".to_string()), |_| None);
    let (cmds, rx) = unbounded();
    let (tx, mut display) = unbounded::<Message>();
    tokio::spawn(slideshow_loop(rx, cmds.clone(), cfg, library));

    cmds.unbounded_send(Command::Join(tx)).unwrap();
    let welcome = display.recv().await.unwrap();
    let text = welcome.to_text().unwrap();
    assert!(text.contains("\"type\":\"welcome\""), "{text}");
    assert!(text.contains("\"total\":2"), "{text}");
    assert!(
      text.contains(&format!("\"name\":\"{first_name}\"")),
      "the client is told which photo it is looking at: {text}"
    );

    // The first frame lands once the render thread finishes it.
    let frame = next_frame(&mut display).await;
    assert_eq!(
      u32::from_le_bytes(frame[0..4].try_into().unwrap()),
      0
    );
    let jpeg = &frame[HEADER..];
    assert!(
      jpeg.len() < 1024 * 768,
      "a slide is encoded, not raw pixels: {} bytes",
      jpeg.len()
    );
    let photo = image::load_from_memory(jpeg).unwrap();
    assert_eq!((photo.width(), photo.height()), (1024, 768));

    // A swipe moves the photo and holds the slideshow.
    cmds.unbounded_send(Command::Step(1)).unwrap();
    let state = next_text(&mut display).await;
    assert!(state.contains("\"index\":1"), "{state}");
    assert!(state.contains("\"paused\":true"), "{state}");

    fs::remove_dir_all(&dir).unwrap();
  }

  async fn next_frame(
    display: &mut UnboundedReceiver<Message>,
  ) -> Bytes {
    loop {
      let msg = display.recv().await.unwrap();
      if msg.is_binary() {
        return msg.into_data();
      }
    }
  }

  async fn next_text(
    display: &mut UnboundedReceiver<Message>,
  ) -> String {
    loop {
      let msg = display.recv().await.unwrap();
      if msg.is_text() {
        return msg.to_text().unwrap().to_string();
      }
    }
  }
}
