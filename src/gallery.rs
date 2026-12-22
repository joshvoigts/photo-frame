use crate::library::{Library, SearchPhoto};
use crate::protocol::{self, Entry, Welcome};
use futures_channel::mpsc::UnboundedSender;
use std::{
  fs, io,
  path::{Path, PathBuf},
  time::Duration,
};
use tokio_tungstenite::tungstenite::protocol::Message;

/// How often to log that the server is alive. Rare enough to spare the
/// SD card, frequent enough to tell a stuck frame from a quiet one in
/// the journal over many days.
pub const HEARTBEAT: Duration = Duration::from_secs(600);

/// The photo catalog, and the displays attached to it.
///
/// There is no clock here and no idea of which photo anyone is looking
/// at. A display asks for the index it wants and gets bytes back; it
/// keeps its own timer and its own place. Library membership changes through
/// hide, while rotate edits EXIF metadata and tells the sockets to refresh.
///
/// That is the whole point of the split. Rendering used to be the reason
/// for a central task: one decode at a time, shared by every display, so
/// a fast swiper queued up behind everyone else. Serving a photo is a
/// file read, so there is nothing left to serialize and nothing to keep
/// in sync.
pub struct Gallery {
  library: Library,
  /// Where hide moves a photo: the frame's word for `exclude/`.
  exclude: PathBuf,
  /// Optional photo-collect database used only as a read-only caption source.
  collect_db: Option<PathBuf>,
  /// The house defaults a display starts from, and the listing it starts
  /// ordering from. Kept whole rather than rebuilt per connection, so the
  /// welcome a display is handed can never disagree with the photos on
  /// offer — hide edits both in the same breath.
  welcome: Welcome,
  clients: Vec<UnboundedSender<Message>>,
}

impl Gallery {
  /// The library arrives already scanned, and the welcome is built from
  /// that scan rather than from a count kept beside it, so what a display
  /// is handed on connect cannot disagree with the photos on offer.
  pub fn new(
    library: Library,
    exclude: PathBuf,
    seed: u64,
    interval: Duration,
    pause: Duration,
    thumbs: bool,
    collect_db: Option<PathBuf>,
  ) -> Gallery {
    Gallery {
      welcome: Welcome {
        seed,
        interval_ms: interval.as_millis() as u64,
        pause_ms: pause.as_millis() as u64,
        thumbs,
        photos: library
          .listing()
          .into_iter()
          .map(|(id, name)| Entry { id, name })
          .collect(),
      },
      library,
      exclude,
      collect_db,
      clients: Vec::new(),
    }
  }

  /// The current listing, including removals made by `hide`.
  pub fn listing(&self) -> Vec<(u32, String)> {
    self.library.listing()
  }

  /// Photos for a search snapshot, in the same stable id order as the
  /// welcome.
  pub fn search_photos(&self) -> Vec<SearchPhoto> {
    self.library.search_photos()
  }

  /// The optional caption database, cloned so no gallery lock is held during
  /// the blocking database read.
  pub fn collect_db(&self) -> Option<PathBuf> {
    self.collect_db.clone()
  }

  /// Path of the photo with this id, or None when no photo answers to it —
  /// which is what a want for a photo that has just been hidden looks like,
  /// and is answered by silence rather than by a wrong file.
  pub fn photo(&self, id: u32) -> Option<PathBuf> {
    let index = self.library.position_of(id)?;
    Some(self.library.path(index).to_path_buf())
  }

  /// The keeper's library-relative name, for locating its small copy.
  pub fn name(&self, id: u32) -> Option<String> {
    let index = self.library.position_of(id)?;
    Some(self.library.name(index))
  }

  /// Hands a display its outbound channel and sends it the welcome.
  /// Sockets that have gone away are dropped here, so a long-dead
  /// connection does not sit in the list for good.
  ///
  /// The welcome goes out before the socket is listed, and both happen
  /// under the caller's lock, so a hide landing the moment a display
  /// joins cannot tell it about a gap ahead of the welcome that
  /// describes the library it just arrived in.
  pub fn join(&mut self, tx: UnboundedSender<Message>) {
    self.prune();
    if tx
      .unbounded_send(protocol::welcome(self.welcome.clone()))
      .is_err()
    {
      return;
    }
    self.clients.push(tx);
  }

  /// Moves the photo with this id into the exclude folder and tells every
  /// display. A failed move leaves the photo where it is and the
  /// displays untouched. On one filesystem the move is a metadata
  /// rename, so it is cheap enough to do here rather than add a round
  /// trip through a blocking task.
  pub fn hide(&mut self, id: u32) {
    let Some(index) = self.library.position_of(id) else {
      // A double tap, or two displays hiding the same photo a moment apart:
      // nothing is left to move and there is nothing to announce.
      return;
    };
    let from = self.library.path(index).to_path_buf();
    let to = free_name(&self.exclude.join(self.library.name(index)));
    if let Err(err) = move_photo(&from, &to) {
      eprintln!("could not hide {}: {err}", from.display());
      return;
    }
    debug!("hid {} as {}", from.display(), to.display());
    self.library.remove(index);
    // And out of the listing, which is the count as well as the names, so a
    // display joining after this is not handed a photo that no longer
    // exists: its first want would go unanswered and its wall would carry a
    // hole it has no way to account for.
    self.welcome.photos.retain(|entry| entry.id != id);
    self.removed(id);
  }

  /// Tells every display which photo left the library, so each can drop
  /// that one entry and re-ask. A socket that has gone away is dropped
  /// on the way past.
  ///
  /// It names the photo rather than the position it vacated, which is what
  /// lets a display that has put the library in its own order find it there.
  fn removed(&mut self, id: u32) {
    let msg = protocol::removed(id);
    self
      .clients
      .retain(|tx| tx.unbounded_send(msg.clone()).is_ok());
  }

  /// Tells every display that a small copy it may have been refused now
  /// exists, so the tile that asked for it can ask again.
  ///
  /// Sent to everyone rather than to whoever asked, because the server does
  /// not remember which socket wanted which copy — it does not remember which
  /// socket is which at all — and a display that had not asked yet ignores
  /// this in two lines. During a first pass over a large library it is a
  /// sixteen-byte frame per photograph, spread over the hours that takes.
  pub fn small_copy(&mut self, id: u32) {
    let msg = protocol::thumb(id);
    self
      .clients
      .retain(|tx| tx.unbounded_send(msg.clone()).is_ok());
  }

  /// Tell every display that a persistent EXIF rotation completed.
  pub fn rotated(&mut self, id: u32, orientation: u16) {
    let msg = protocol::rotated(id, orientation);
    self
      .clients
      .retain(|tx| tx.unbounded_send(msg.clone()).is_ok());
  }

  fn prune(&mut self) {
    self.clients.retain(|tx| !tx.is_closed());
  }

  /// Logs that the server is alive and how many displays are attached,
  /// so days of journal show it still turning without a line per slide.
  pub fn heartbeat(&mut self) {
    self.prune();
    println!(
      "heartbeat: {} photo(s), {} display(s)",
      self.library.len(),
      self.clients.len()
    );
  }
}

/// Renames a photo into the exclude folder, creating the subfolders its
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

#[cfg(test)]
mod tests {
  use super::*;
  use futures_channel::mpsc::{unbounded, UnboundedReceiver};

  /// A scratch tree of `count` photos that never really exist: the
  /// bookkeeping never reads them, and hide only renames.
  fn gallery(name: &str, count: usize) -> (Gallery, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
      "photo-frame-gallery-{}-{name}",
      std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for index in 0..count {
      fs::write(dir.join(format!("{index}.jpg")), b"x").unwrap();
    }
    let library = Library::scan(&dir, 0).unwrap();
    // A sibling of the keepers, which is where the layout puts them.
    let exclude = dir.join("exclude");
    let gallery = Gallery::new(
      library,
      exclude.clone(),
      0,
      Duration::from_secs(10),
      Duration::from_secs(120),
      false,
      None,
    );
    (gallery, dir)
  }

  /// Everything a channel has been sent so far, without waiting.
  fn drained(rx: &mut UnboundedReceiver<Message>) -> Vec<Message> {
    let mut out = Vec::new();
    while let Ok(msg) = rx.try_recv() {
      out.push(msg);
    }
    out
  }

  fn text(msg: &Message) -> String {
    msg.to_text().unwrap().to_string()
  }

  /// Drains the welcome a join puts on the channel and returns it, so a
  /// test can look at what comes after.
  fn take_welcome(rx: &mut UnboundedReceiver<Message>) -> String {
    let msgs = drained(rx);
    assert_eq!(msgs.len(), 1, "joining sends exactly one word");
    let text = text(&msgs[0]);
    assert!(text.contains("\"type\":\"welcome\""), "{text}");
    text
  }

  #[test]
  fn a_join_gets_a_welcome_and_is_counted() {
    let (mut gallery, dir) = gallery("join", 3);
    let (tx, mut rx) = unbounded();
    gallery.join(tx);
    let welcome = take_welcome(&mut rx);
    // The listing is how a display learns how big the library is, so all
    // three photos have to be named in it.
    for id in 0..3 {
      assert!(
        welcome.contains(&format!("\"i\":{id}")),
        "the welcome hands over every photo: {welcome}"
      );
    }
    assert_eq!(gallery.clients.len(), 1);
    fs::remove_dir_all(&dir).unwrap();
  }

  /// A socket that has already gone away is not listed, so a hide does
  /// not spend a slot on it.
  #[test]
  fn a_join_that_cannot_send_is_not_listed() {
    let (mut gallery, dir) = gallery("dead", 3);
    let (tx, rx) = unbounded();
    drop(rx);
    gallery.join(tx);
    assert!(gallery.clients.is_empty());
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_dead_socket_is_dropped_on_the_next_join() {
    let (mut gallery, dir) = gallery("prune", 3);
    let (tx, rx) = unbounded();
    gallery.join(tx);
    drop(rx);
    let (tx2, _rx2) = unbounded();
    gallery.join(tx2);
    assert_eq!(
      gallery.clients.len(),
      1,
      "the socket that went away is gone"
    );
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_photo_resolves_from_its_id() {
    let (gallery, dir) = gallery("photo", 3);
    let path = gallery.photo(1).unwrap();
    assert!(path.is_file());
    assert!(gallery.photo(3).is_none(), "no photo answers to 3");
    // The name is not on this path any more: it went out in the listing.
    let named: Vec<&str> = gallery
      .welcome
      .photos
      .iter()
      .filter(|entry| entry.id == 1)
      .map(|entry| entry.name.as_str())
      .collect();
    assert_eq!(
      named,
      ["1.jpg"],
      "the listing numbers the same photo"
    );
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn hiding_moves_the_file_and_tells_every_display() {
    let (mut gallery, dir) = gallery("hide", 3);
    let (tx, mut rx) = unbounded();
    gallery.join(tx);
    take_welcome(&mut rx);
    let before = gallery.photo(0).unwrap();
    gallery.hide(0);
    assert_eq!(gallery.library.len(), 2);
    assert!(
      !before.exists(),
      "the photo left the tree: {}",
      before.display()
    );
    assert_eq!(
      gallery.welcome.photos.len(),
      2,
      "a later join sees the new count"
    );
    assert!(
      gallery.photo(0).is_none(),
      "and not a listing naming a photo that is gone"
    );
    let msgs = drained(&mut rx);
    assert_eq!(msgs.len(), 1);
    assert!(text(&msgs[0]).contains("\"type\":\"removed\""));
    assert!(text(&msgs[0]).contains("\"id\":0"));
    fs::remove_dir_all(&dir).unwrap();
  }

  /// The reason the wire speaks ids at all. A display holds a handful of
  /// decoded photos against their numbers; if hiding one renumbered the
  /// rest, every one of those would silently name a different picture.
  #[test]
  fn a_hide_leaves_every_other_photo_its_number() {
    let (mut gallery, dir) = gallery("numbers", 4);
    let before: Vec<u32> = gallery
      .welcome
      .photos
      .iter()
      .map(|entry| entry.id)
      .collect();
    gallery.hide(1);
    let after: Vec<u32> = gallery
      .welcome
      .photos
      .iter()
      .map(|entry| entry.id)
      .collect();
    assert_eq!(after, vec![0, 2, 3], "only the hidden number goes");
    assert_ne!(before, after, "the listing did change, though");
    // And the paths behind the surviving numbers are the same paths.
    for id in after {
      assert!(gallery.photo(id).unwrap().is_file());
    }
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn hiding_never_overwrites_a_photo_already_put_away() {
    let (mut gallery, dir) = gallery("collide", 2);
    fs::create_dir_all(&gallery.exclude).unwrap();
    let name = gallery.library.name(0);
    let taken = gallery.exclude.join(&name);
    fs::write(&taken, b"already here").unwrap();
    gallery.hide(0);
    assert_eq!(
      fs::read_to_string(&taken).unwrap(),
      "already here",
      "the photo already put away is untouched"
    );
    assert!(
      gallery.exclude.join("0-1.jpg").is_file(),
      "the one just hidden was numbered instead"
    );
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn hiding_past_the_end_does_nothing() {
    let (mut gallery, dir) = gallery("oob", 2);
    let (tx, mut rx) = unbounded();
    gallery.join(tx);
    take_welcome(&mut rx);
    gallery.hide(9);
    assert_eq!(gallery.library.len(), 2);
    assert!(
      drained(&mut rx).is_empty(),
      "nobody is told about nothing"
    );
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_free_name_is_numbered_rather_than_reused() {
    let dir = std::env::temp_dir()
      .join(format!("photo-frame-free-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("beach.jpg");
    fs::write(&path, b"x").unwrap();
    assert_eq!(free_name(&path), dir.join("beach-1.jpg"));
    fs::write(dir.join("beach-1.jpg"), b"x").unwrap();
    assert_eq!(free_name(&path), dir.join("beach-2.jpg"));
    fs::remove_dir_all(&dir).unwrap();
  }
}
