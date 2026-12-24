use crate::db::OccasionMetadata;
use crate::exif;
use crate::exif_write;
use crate::gallery::Gallery;
use crate::library;
use crate::protocol::{self, parse_client_msg, ClientMsg};
use crate::thumb::{self, Demand};
use futures_channel::mpsc::{unbounded, UnboundedSender};
use futures_util::{future, pin_mut, StreamExt};
use std::{
  collections::HashMap,
  io::{self, ErrorKind},
  path::{Path, PathBuf},
  sync::{Arc, LazyLock},
};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{watch, Mutex, MutexGuard, RwLock, Semaphore};
use tokio::{fs, task};
use tokio_tungstenite::tungstenite::{
  handshake::derive_accept_key,
  protocol::{Message, Role},
};
use tokio_tungstenite::WebSocketStream;

/// Photos one display may have in flight at once.
///
/// A display asks for a window around the photo it is showing — two
/// behind it, itself, and three after it, which is six — and asks for
/// the whole window at once when it lands on a new photo. The read loop
/// awaits a permit before it will read the next message, so a ceiling
/// below the window serialises its tail: the last want sits waiting for
/// one of the first five to finish reading before its own disk read even
/// starts. Seven is the window plus one, so a want that arrives while the
/// glass is already moving does not have to wait behind one that is
/// already spent.
///
/// The window is six on purpose: it is also the wall of tiles a pinch
/// opens, which wants every photo on it already in hand. A ceiling that
/// cannot keep up with it is a wall that fills in one tile at a time.
///
/// It is still a ceiling rather than an unbounded queue, so a client
/// asking for the whole library queues in its own read loop instead of
/// filling memory with megabytes nobody is going to draw. Taking the
/// permit in that loop is what makes the bound reach the socket, which is
/// the only bound a client cannot grow: queueing wants as tasks instead
/// would park a pending task per request and cap nothing but disk reads.
///
/// The price is a serial loop, so a `hide` that arrives behind a full
/// window waits for one read to finish before it is seen. On a local disk
/// that is milliseconds, and a hide a moment late is cheaper than the
/// memory the other shape gives away.
const IN_FLIGHT: usize = 7;

/// Hide and rotate are edits to the keeper or its small copy. Serialize them
/// with one another so a rotation cannot race a hide.
static EDIT_LOCK: LazyLock<Mutex<()>> =
  LazyLock::new(|| Mutex::new(()));

/// Photo reads take a read guard; replacing a keeper takes the write guard.
/// The guard lives in the blocking read/write task, so independent reads can
/// still proceed concurrently without observing a half-replaced file.
static PHOTO_LOCK: LazyLock<RwLock<()>> =
  LazyLock::new(|| RwLock::new(()));

/// What is in the repo is what lands on the glass after a reload, which is
/// the whole development model of a page with no build step — so no page,
/// photo or small copy may be answered out of a browser's cache.
const NO_STORE: &str = "no-store";

/// The drawn icon is the one response that is not in the repo to reload and
/// is identical on every boot. It is encoded uncompressed — see
/// `crate::icon` — so it is near enough a hundred kilobytes, more than the
/// page that asks for it. An hour rather than a year, because the colours
/// are constants someone edits and rebuilds, and a tile that took a year to
/// change would make that look broken.
const ICON_CACHE: &str = "max-age=3600";

/// Routes one accepted connection: serve static files or upgrade to
/// WebSocket. Every connection says who asked for what, so a display that
/// shows nothing can be told apart from a display that never reached us.
///
/// `thumbs` is the folder of small copies, or None when there is none —
/// decided once at startup, so a request cannot ask for a folder of its own
/// choosing. It arrives canonical for the same reason: the check that a
/// small copy stays inside that folder needs the spelling the filesystem
/// resolves to, once, rather than every tile request working it out again.
///
/// `demand` is how a connection tells the small-copy worker where its glass
/// is: by asking for photographs, and by asking for small copies that turn out
/// not to exist. Nothing else in the server learns what anyone is looking at,
/// and nothing here waits on the worker.
pub async fn handle_connection(
  mut stream: TcpStream,
  gallery: Arc<Mutex<Gallery>>,
  thumbs: Option<PathBuf>,
  demand: Arc<Demand>,
  search_permits: Arc<Semaphore>,
) {
  let peer = match stream.peer_addr() {
    Ok(addr) => addr.to_string(),
    Err(_) => "unknown".to_string(),
  };
  let head = match read_head(&mut stream).await {
    Ok(head) => head,
    Err(err) => {
      println!("{peer} dropped: {err}");
      return;
    }
  };
  match request_path(&head) {
    Some(path) if path == b"/ws" => {
      let _ = handle_ws(
        stream,
        &head[..],
        &peer,
        gallery,
        thumbs,
        demand,
        search_permits,
      )
      .await;
    }
    Some(path) => {
      // Thumbnail requests are the highest-frequency log line on a wall.
      // Keep them out of the journal unless diagnostics were explicitly
      // enabled; other static routes remain visible.
      if path.starts_with(b"/thumbs/") {
        debug!("{peer} {}", String::from_utf8_lossy(path));
      } else {
        println!("{peer} {}", String::from_utf8_lossy(path));
      }
      let _ = serve_static(&mut stream, path, &thumbs, &demand).await;
    }
    None => {
      println!("{peer} unreadable request: {}", first_bytes(&head));
    }
  }
}

/// The first bytes of a request that was not one, so a wrong protocol
/// and a probe can be told apart from a client that simply broke.
///
/// `request_path` wants a space in the request line, and finds none in
/// anything that is not HTTP at all. Sixteen bytes is enough to name
/// what arrived — a TLS handshake starts `16 03`, which is what an
/// `https://` aimed at this plain HTTP port looks like from here — and
/// keeps the journal to one line. An empty head means the connection
/// was opened and dropped without sending anything, which is what a
/// port scan looks like.
fn first_bytes(head: &[u8]) -> String {
  if head.is_empty() {
    return "nothing sent".to_string();
  }
  let shown = head.len().min(16);
  let mut out = String::with_capacity(shown * 3);
  for (i, byte) in head[..shown].iter().enumerate() {
    if i > 0 {
      out.push(' ');
    }
    out.push_str(&format!("{byte:02x}"));
  }
  if head.len() > shown {
    out.push_str("...");
  }
  out
}

/// Reads the HTTP request head (up to `\r\n\r\n`), truncated at 8 KiB.
async fn read_head(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
  let mut buf = vec![0; 1024];
  let mut head = Vec::new();
  loop {
    let read = stream.read(&mut buf).await?;
    if read == 0 {
      break;
    }
    head.extend(&buf[..read]);
    if find_head_end(&head).is_some() || head.len() > 8192 {
      break;
    }
  }
  Ok(head)
}

/// Upgrades one connection and then runs it. `peer` is for the log: a
/// display that shows nothing has to be tellable from one that never
/// reached the port, and a refusal has to be tellable from both.
async fn handle_ws(
  mut stream: TcpStream,
  head: &[u8],
  peer: &str,
  gallery: Arc<Mutex<Gallery>>,
  thumbs: Option<PathBuf>,
  demand: Arc<Demand>,
  search_permits: Arc<Semaphore>,
) -> io::Result<()> {
  let Some(key) = header_value(head, b"Sec-WebSocket-Key") else {
    // Not an upgrade request at all.
    return reject(stream, "400 Bad Request").await;
  };
  if !origin_is_this_host(head) {
    println!("{peer} refused: origin is not this host");
    return reject(stream, "403 Forbidden").await;
  }
  let accept = derive_accept_key(key);
  let mut resp = Vec::new();
  resp.extend(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: ");
  resp.extend(accept.as_bytes());
  resp.extend(b"\r\n\r\n");
  stream.write_all(&resp).await?;
  stream.flush().await?;
  println!("{peer} websocket open");

  let ws =
    WebSocketStream::from_raw_socket(stream, Role::Server, None)
      .await;
  client_loop(ws, gallery, thumbs, demand, search_permits).await;
  println!("{peer} websocket closed");
  Ok(())
}

/// Answers a request that will not be upgraded, and closes.
async fn reject(
  mut stream: TcpStream,
  status: &str,
) -> io::Result<()> {
  let head = format!(
    "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
  );
  stream.write_all(head.as_bytes()).await?;
  stream.flush().await?;
  Ok(())
}

/// True when the request either named no `Origin` or named this host.
///
/// Nothing along a websocket upgrade is same-origin: a browser will open
/// `ws://192.0.2.7:8124/ws` from any page it likes, and the only thing a
/// plain HTTP server can hold that request against is the `Origin` the
/// browser insists on sending. So this is the one line that keeps a page
/// somebody else opened — on a laptop across the room, on the same wifi —
/// from driving a wall and hiding every photo on it.
///
/// It costs the displays nothing. Safari sends the address of the page it
/// loaded, which is this host by definition, and a client that is not a
/// browser sends no `Origin` to refuse at all.
fn origin_is_this_host(head: &[u8]) -> bool {
  // `Sec-WebSocket-Origin` is the name from the older draft; both mean the
  // same thing and a browser sends one of them.
  let Some(origin) = header_value(head, b"Origin")
    .or_else(|| header_value(head, b"Sec-WebSocket-Origin"))
  else {
    return true;
  };
  // Nothing to compare against. A client that sends an `Origin` but no
  // `Host` is not a browser, and HTTP/1.0 has no `Host` to insist on.
  let Some(host) = header_value(head, b"Host") else {
    return true;
  };
  // `http://frame.example:8124/` and `https://frame.example:8124` both reduce
  // to the authority, which is what `Host` holds.
  let scheme = match origin.windows(3).position(|part| part == b"://")
  {
    Some(at) => &origin[at + 3..],
    None => origin,
  };
  let authority = match scheme.iter().position(|&byte| byte == b'/') {
    Some(cut) => &scheme[..cut],
    None => scheme,
  };
  eq_ignore_case_ascii(authority, host)
}

#[derive(Clone)]
struct SearchRequest {
  q: String,
  generation: u64,
}

fn generation_is_latest(
  rx: &watch::Receiver<Option<SearchRequest>>,
  generation: u64,
) -> bool {
  rx.borrow().as_ref().map(|current| current.generation)
    == Some(generation)
}

/// Coalesce searches for one socket into one worker. A watch slot holds only
/// the newest request, while the shared semaphore bounds searches across all
/// sockets. Generations are checked before and after the blocking
/// read so a superseded request never sends an answer.
fn spawn_search_worker(
  gallery: Arc<Mutex<Gallery>>,
  tx: UnboundedSender<Message>,
  permits: Arc<Semaphore>,
  mut rx: watch::Receiver<Option<SearchRequest>>,
) {
  task::spawn(async move {
    while rx.changed().await.is_ok() {
      if tx.is_closed() {
        return;
      }
      let request = match rx.borrow().clone() {
        Some(request) => request,
        None => continue,
      };
      let generation = request.generation;
      let permit = match permits.clone().acquire_owned().await {
        Ok(permit) => permit,
        Err(_) => return,
      };
      if !generation_is_latest(&rx, generation) || tx.is_closed() {
        continue;
      }
      let (photos, collect_db) = {
        let gallery = gallery.lock().await;
        (gallery.search_photos(), gallery.collect_db())
      };
      if !generation_is_latest(&rx, generation) || tx.is_closed() {
        continue;
      }
      let result = task::spawn_blocking(move || {
        // Keep the permit in the blocking task, so it is held for the whole
        // database query and search and released even if the task unwinds.
        let _permit = permit;
        let captions = match collect_db {
          Some(path) => {
            // photo-collect can record either the directory-entry spelling or
            // its canonical target, depending on how the row was written.
            let mut paths = Vec::with_capacity(photos.len() * 2);
            for photo in &photos {
              paths.push(photo.path.as_path());
              if photo.canonical_path != photo.path {
                paths.push(photo.canonical_path.as_path());
              }
            }
            match crate::db::captions(&path, &paths) {
              Ok(captions) => captions,
              Err(err) => {
                // Caption search requires the database. If it cannot be read,
                // an empty map leaves filename results as the fallback.
                eprintln!(
                  "could not read caption database {}: {err}",
                  path.display()
                );
                HashMap::new()
              }
            }
          }
          None => HashMap::new(),
        };
        let ids = crate::search::find(&photos, &request.q, &captions);
        (request.q, ids)
      })
      .await;
      if !generation_is_latest(&rx, generation) || tx.is_closed() {
        continue;
      }
      let (q, ids) = match result {
        Ok(result) => result,
        Err(err) => {
          eprintln!("search task failed: {err}");
          continue;
        }
      };
      let _ = tx.unbounded_send(protocol::search(q, ids, generation));
    }
  });
}

/// Choose one metadata row for a scanned photo, refusing conflicting
/// scanned/canonical claims just as caption search does.
fn photo_occasion_metadata<'a>(
  photo: &library::SearchPhoto,
  metadata: &'a HashMap<PathBuf, OccasionMetadata>,
) -> Option<&'a OccasionMetadata> {
  let scanned = metadata.get(&photo.path);
  let canonical = metadata.get(&photo.canonical_path);
  match (scanned, canonical) {
    (Some(a), Some(b)) if a != b => None,
    (Some(a), _) => Some(a),
    (_, Some(b)) => Some(b),
    _ => None,
  }
}

/// Turn database rows into the compact wire snapshot. Only a real normalized
/// capture timestamp is usable. A label without an occasion id, an id without
/// a label, or a missing/invalid date is not a headed occasion: the photo sorts
/// as an ordinary photo.
fn occasion_entries(
  photos: &[library::SearchPhoto],
  metadata: &HashMap<PathBuf, OccasionMetadata>,
) -> Vec<protocol::OccasionEntry> {
  photos
    .iter()
    .map(|photo| {
      let (taken_at, occasion_id, label) =
        match photo_occasion_metadata(photo, metadata) {
          Some(meta) => {
            let taken_at = match meta.taken_at.clone() {
              Some(value) if crate::db::usable_taken_at(&value) => {
                Some(value)
              }
              _ => None,
            };
            let group = if taken_at.is_some() {
              match (meta.occasion_id.clone(), meta.label.clone()) {
                (Some(id), Some(label))
                  if !id.is_empty() && !label.is_empty() =>
                {
                  (Some(id), Some(label))
                }
                _ => (None, None),
              }
            } else {
              (None, None)
            };
            (taken_at, group.0, group.1)
          }
          None => (None, None, None),
        };
      protocol::OccasionEntry {
        id: photo.id,
        taken_at,
        occasion_id,
        label,
      }
    })
    .collect()
}

/// Load the occasion snapshot off the event loop. The snapshot is pushed after
/// the welcome, so a display never has to request it or wait before showing
/// its slideshow. The shared permit bounds concurrent SQLite reads; each
/// connection still takes its own snapshot.
async fn load_occasions(
  gallery: Arc<Mutex<Gallery>>,
  tx: UnboundedSender<Message>,
  permits: Arc<Semaphore>,
) {
  let configured = { gallery.lock().await.collect_db().is_some() };
  if !configured || tx.is_closed() {
    return;
  }
  let _permit = match permits.acquire_owned().await {
    Ok(permit) => permit,
    Err(_) => return,
  };
  let (photos, path) = {
    let gallery = gallery.lock().await;
    match gallery.collect_db() {
      Some(path) => (gallery.search_photos(), path),
      None => return,
    }
  };
  if tx.is_closed() {
    return;
  }
  let database = path.clone();
  let result = task::spawn_blocking(move || {
    let mut paths = Vec::with_capacity(photos.len() * 2);
    for photo in &photos {
      paths.push(photo.path.as_path());
      if photo.canonical_path != photo.path {
        paths.push(photo.canonical_path.as_path());
      }
    }
    let metadata = crate::db::occasion_metadata(&database, &paths)?;
    Ok::<_, rusqlite::Error>(occasion_entries(&photos, &metadata))
  })
  .await;
  let entries = match result {
    Ok(Ok(entries)) => entries,
    Ok(Err(err)) => {
      eprintln!(
        "could not read occasion database {}: {err}",
        path.display()
      );
      return;
    }
    Err(err) => {
      eprintln!("occasion metadata task failed: {err}");
      return;
    }
  };
  // A snapshot with no capture dates cannot provide a chronological view.
  // Leave the client's occasion option disabled in that case as well.
  if !entries.iter().any(|entry| entry.taken_at.is_some()) {
    return;
  }
  if !tx.is_closed() {
    let _ = tx.unbounded_send(protocol::occasions(entries));
  }
}

fn spawn_occasion_load(
  gallery: Arc<Mutex<Gallery>>,
  tx: UnboundedSender<Message>,
  permits: Arc<Semaphore>,
) {
  task::spawn(async move {
    load_occasions(gallery, tx, permits).await;
  });
}

/// Runs the read/write loops for one connected display.
///
/// Everything a display asks for is answered from here: the server keeps
/// no per-client state beyond the socket itself, so there is no slideshow
/// task to route through and nothing to fall out of step.
///
/// Each want is also passed to `demand`. A photo being asked for is the one
/// thing a display says about where it is, and it costs a subtraction to know.
async fn client_loop(
  ws: WebSocketStream<TcpStream>,
  gallery: Arc<Mutex<Gallery>>,
  thumbs: Option<PathBuf>,
  demand: Arc<Demand>,
  search_permits: Arc<Semaphore>,
) {
  let (write, mut read) = ws.split();
  let (tx, rx) = unbounded::<Message>();
  let permits = Arc::new(Semaphore::new(IN_FLIGHT));

  // Joining hands the gallery our outbound channel and sends the
  // welcome; everything the client receives is written from here.
  gallery.lock().await.join(tx.clone());

  // A watch slot, rather than a queue of tasks, makes a typing burst one
  // pending search. The worker is detached; closing the socket closes the
  // sender and lets it exit after any already-running scan finishes.
  let (search_tx, search_rx) =
    watch::channel::<Option<SearchRequest>>(None);
  // Occasion metadata is a one-time snapshot for this socket. It is pushed
  // after the welcome and never holds up the slideshow or the photo reads.
  spawn_occasion_load(
    gallery.clone(),
    tx.clone(),
    search_permits.clone(),
  );
  spawn_search_worker(
    gallery.clone(),
    tx.clone(),
    search_permits,
    search_rx,
  );

  let inbound = async {
    while let Some(item) = read.next().await {
      let Ok(msg) = item else { break };
      if !msg.is_text() {
        continue;
      }
      match parse_client_msg(msg.to_text().unwrap_or_default()) {
        Some(ClientMsg::Want { id }) => {
          // Where this display is: the photo it is showing, or one of the
          // four it wants ready around it. The small-copy worker is the only
          // reader, and it never blocks anything on the answer.
          demand.look(id);
          want(&tx, &gallery, &permits, id).await;
        }
        Some(ClientMsg::Hide { id }) => {
          let _edit_guard = EDIT_LOCK.lock().await;
          let _photo_guard = PHOTO_LOCK.write().await;
          let mut gallery = gallery.lock().await;
          gallery.hide(id);
          // Keep the name-based thumbnail gate in step with the gallery. Doing
          // this under the same lock preserves hide order across connections.
          let listing = gallery.listing();
          demand.reload(&listing);
        }
        Some(ClientMsg::Rotate { id }) => {
          // Take the edit lock before detaching so rotate/hide ordering stays
          // the order the client sent them in. The task owns the guard and can
          // finish after this display disconnects; a later rotate waits here
          // rather than building an unbounded queue of detached tasks.
          let edit_guard = EDIT_LOCK.lock().await;
          let tx = tx.clone();
          let gallery = gallery.clone();
          let thumbs = thumbs.clone();
          let demand = demand.clone();
          drop(task::spawn(async move {
            rotate(edit_guard, &tx, &gallery, &thumbs, &demand, id)
              .await;
          }));
        }
        Some(ClientMsg::Search { q, generation }) => {
          let _ =
            search_tx.send(Some(SearchRequest { q, generation }));
        }
        None => {}
      }
    }
  };

  let outbound = rx.map(Ok).forward(write);

  pin_mut!(inbound, outbound);
  future::select(inbound, outbound).await;
}

/// Persist one counterclockwise EXIF rotation and refresh every display.
///
/// This runs in its own task, not in the requesting socket's read loop. The
/// edit lock covers the whole operation, including thumbnail generation, so
/// another rotate or hide cannot change the keeper underneath it. The thumbnail
/// write lock covers invalidation, keeper replacement and regeneration; the
/// photo write lock is dropped after replacement so new photo reads can start.
async fn rotate(
  _edit_guard: MutexGuard<'static, ()>,
  tx: &UnboundedSender<Message>,
  gallery: &Arc<Mutex<Gallery>>,
  thumbs: &Option<PathBuf>,
  demand: &Arc<Demand>,
  id: u32,
) {
  let paths = {
    let gallery = gallery.lock().await;
    match (gallery.photo(id), gallery.name(id)) {
      (Some(path), Some(name)) => Some((path, name)),
      _ => None,
    }
  };
  let Some((path, name)) = paths else {
    let _ = tx.unbounded_send(protocol::rotate_error(
      id,
      "photo is no longer in the library".into(),
    ));
    return;
  };

  let write_guard = PHOTO_LOCK.write().await;
  let rotating_path = path.clone();
  let thumb_name = library::thumb_name(&name);
  let result = if let Some(dir) = thumbs {
    let job = thumb::Job {
      id,
      keeper: path.clone(),
      thumb: dir.join(&thumb_name),
    };
    // The serving route also accepts the keeper's original spelling. Remove
    // that alternate copy too, or it can continue winning over the new `.jpg`.
    let alternate = (name != thumb_name).then(|| dir.join(&name));
    task::spawn_blocking(move || {
      let photo_guard = write_guard;
      thumb::edit_and_remake(
        Some(&job),
        alternate.as_deref(),
        move || {
          let orientation = exif_write::rotate_file(&rotating_path)?;
          drop(photo_guard);
          Ok(orientation)
        },
      )
    })
    .await
  } else {
    task::spawn_blocking(move || {
      let photo_guard = write_guard;
      thumb::edit_and_remake(None, None, move || {
        let orientation = exif_write::rotate_file(&rotating_path)?;
        drop(photo_guard);
        Ok(orientation)
      })
    })
    .await
  };

  let edited = match result {
    Ok(Ok(edited)) => edited,
    Ok(Err(message)) => {
      if thumbs.is_some() {
        demand.wake();
      }
      let _ = tx.unbounded_send(protocol::rotate_error(id, message));
      return;
    }
    Err(err) => {
      if thumbs.is_some() {
        demand.wake();
      }
      let _ = tx.unbounded_send(protocol::rotate_error(
        id,
        format!("rotation task failed: {err}"),
      ));
      return;
    }
  };

  let regenerated = match edited.thumbnail {
    Ok(()) => thumbs.is_some(),
    Err(err) => {
      // The keeper edit succeeded, but its old copies were already removed.
      // Wake the worker to rediscover the missing copy from the filesystem.
      if thumbs.is_some() {
        demand.wake();
      }
      eprintln!("could not regenerate small copy for {id}: {err}");
      false
    }
  };

  // Publish only after the thumbnail is new or every old spelling is gone.
  let mut gallery = gallery.lock().await;
  gallery.rotated(id, edited.orientation);
  if regenerated {
    gallery.small_copy(id);
  }
}

/// Sends one photo: its bytes as one frame, with its id and orientation in front.
///
/// The name is not sent alongside it. Every name went out in the welcome's
/// listing, so the picture and its orientation are the only things left worth
/// a round trip, and they arrive together in one frame.
///
/// Reading happens on a blocking thread, because a photo on a spinning
/// disk or an SD card is not something to do inside the async loop. The id
/// and real EXIF orientation are carried in the frame header; oriented bytes
/// are neutralized in memory for the wire copy. A hide or rotation landing
/// while a read is in flight is handled by the client's revision guard.
async fn want(
  tx: &UnboundedSender<Message>,
  gallery: &Arc<Mutex<Gallery>>,
  permits: &Arc<Semaphore>,
  id: u32,
) {
  // The bound is `IN_FLIGHT`'s to explain; here it means this loop stops
  // reading until one read is finished. Wait for the permit before taking
  // the read guard so queued requests do not block a rotation needlessly.
  let Ok(permit) = permits.clone().acquire_owned().await else {
    return;
  };
  let read_guard = PHOTO_LOCK.read().await;
  let Some(path) = gallery.lock().await.photo(id) else {
    return;
  };
  let tx = tx.clone();
  task::spawn_blocking(move || {
    let _guard = read_guard;
    let _permit = permit;
    match std::fs::read(&path) {
      Ok(mut bytes) => {
        let orientation = exif::orientation(&bytes);
        if orientation != 1 {
          if let Err(err) = exif_write::neutralize(&mut bytes) {
            eprintln!(
              "could not neutralize orientation for {}: {err}",
              path.display()
            );
            return;
          }
        }
        // The header carries the real orientation; the bytes carry 1 so a
        // browser cannot apply the transform before the client does.
        let _ =
          tx.unbounded_send(protocol::frame(id, orientation, &bytes));
      }
      // Missing between the lookup and the read, which is what a hide
      // landing mid-swipe looks like from here: the display asked for a
      // photo, the photo went, and the drive is fine. A diagnostic then,
      // not a fault — while any other error deserves a line even though
      // the display sees exactly the same silence.
      Err(err) if err.kind() == ErrorKind::NotFound => {
        debug!("{} is not there to send", path.display());
      }
      Err(err) => {
        eprintln!("could not read {}: {err}", path.display())
      }
    }
  });
}

async fn serve_static(
  stream: &mut TcpStream,
  path: &[u8],
  thumbs: &Option<PathBuf>,
  demand: &Demand,
) -> io::Result<()> {
  // The icon is drawn rather than stored, so there is no file to read
  // for it. It is what iOS puts on the home screen; without one it
  // screenshots the page instead and letterboxes the result.
  if path == b"/icon.png" {
    return write_http_response(
      stream,
      "200 OK",
      "image/png",
      crate::icon::png(),
      ICON_CACHE,
    )
    .await;
  }
  if let Some(relative) = path.strip_prefix(b"/thumbs/") {
    return serve_thumb(stream, relative, thumbs, demand).await;
  }
  let Some((ctype, file)) = static_route(path) else {
    return serve_404(stream).await;
  };
  match fs::read(file).await {
    Ok(body) => {
      write_http_response(stream, "200 OK", ctype, &body, NO_STORE)
        .await
    }
    Err(_) => serve_404(stream).await,
  }
}

/// One small copy of a photo, at the same path relative to the thumbnail
/// folder that the photo has relative to the root, ending `.jpg`. That is how
/// `photo-collect` names them, and it is [`crate::library::thumb_name`] — the
/// same rule the generator writes under, because two places agreeing on a file
/// name is the difference between a wall and a wall of holes. It is also the
/// only mapping that survives a tree with subfolders: the same relative path
/// the hide button already preserves.
///
/// The requested name is tried first and the `.jpg` name second, so a folder
/// that really does hold `beach.png` still answers for itself, and only a
/// photograph with no copy under its own name is looked for under the name the
/// frame would have made.
///
/// The request is never used as a path. It is decoded, split into parts, and
/// any part that is empty or climbs out of the folder is refused; what is
/// left then has to resolve to a file the scan would have called a
/// photograph, inside that folder and nowhere else.
///
/// **A tile is sent only for a photo in `final/`.** What this server scans is `final/`
/// alone, and the names it handed to a display are the ones this route answers for.
/// A small copy sitting in `thumbs/` whose photograph is not in that scan — an
/// exclusion, an orphan a move left behind, a file somebody put there by hand — is a
/// 404. What makes a photo hidden is whether it stands in `final/`, and that decision
/// belongs to the listing rather than to whether a tile exists; the cache is allowed
/// to be complete about a photograph nobody may draw.
///
/// A copy that is not there is a 404 and nothing more — a tile cannot wait for
/// a decode — but it is also noted as demand. That is the only way a wall,
/// which asks for copies by name and never says it is a wall, can tell the
/// generator where to work next.
///
/// Generic over the writer because the route only ever writes a response, and the
/// test for the gate wants an in-memory stream rather than a socket.
async fn serve_thumb<S>(
  stream: &mut S,
  relative: &[u8],
  thumbs: &Option<PathBuf>,
  demand: &Demand,
) -> io::Result<()>
where
  S: AsyncWrite + Unpin,
{
  let Some(dir) = thumbs else {
    return serve_404(stream).await;
  };
  let Some(name) = requested_name(relative) else {
    return serve_404(stream).await;
  };
  // The gate, before any filesystem work: only the keeper's own spelling or the
  // registered `.jpg` spelling is allowed. The map is rebuilt from `final/` after
  // a hide, so a tile whose photograph is no longer listed is never sent.
  if !demand.knows(&name) {
    return serve_404(stream).await;
  }
  // The `.jpg` name the frame would have written this copy under, for a keeper that
  // is not a JPEG; for every JPEG it is the name already tried. This is only a
  // filesystem fallback, never an additional authorization alias.
  let other = crate::library::thumb_name(&name);
  let mut path = thumb_path(dir, &name).await;
  if path.is_none() {
    // Not tried when it is the name already tried, which it is for every JPEG — and a
    // miss is the common case while a library is still being caught up, so the second
    // resolve would be the whole cost of a refusal, paid per tile per rebake.
    if other != name {
      path = thumb_path(dir, &other).await;
    }
  }
  let Some(path) = path else {
    demand.looked_at(&name);
    return serve_404(stream).await;
  };
  match fs::read(&path).await {
    Ok(body) => {
      write_http_response(
        stream,
        "200 OK",
        image_type(&path),
        &body,
        NO_STORE,
      )
      .await
    }
    Err(_) => serve_404(stream).await,
  }
}

/// The file one thumbnail request resolves to, or None when it does not
/// resolve to a picture inside the folder. `root` arrives canonical, which
/// is what makes the comparison below mean *inside*: `main` resolved the
/// folder once, at startup, rather than leaving every tile request to work
/// out the same answer.
///
/// Canonicalizing the target is the check a name cannot make by itself. The
/// textual refusal of `..` stops a request that says it wants to climb, but
/// a symbolic link — one file pointed at a picture elsewhere, or one folder
/// pointed at a whole tree — reaches the same place without ever saying so.
async fn thumb_path(root: &Path, name: &str) -> Option<PathBuf> {
  let path = root.join(name);
  if !crate::library::is_photo(&path) {
    return None;
  }
  let target = fs::canonicalize(&path).await.ok()?;
  if !target.starts_with(root) || !crate::library::is_photo(&target) {
    return None;
  }
  Some(target)
}

/// The requested name, or None when it is not a plain relative path.
///
/// Percent-escapes are decoded first, because that is what a browser sends
/// for a name with a space or an accent in it, and validation has to happen
/// on what the filesystem will see. A decoded `..` is as much a climb as a
/// written one. A backslash is left alone — on this platform it is a legal
/// character in a file name, not a separator.
fn requested_name(relative: &[u8]) -> Option<String> {
  let decoded = percent_decoded(relative);
  let text = std::str::from_utf8(&decoded).ok()?;
  if text.is_empty() || text.contains('\0') {
    return None;
  }
  for part in text.split('/') {
    if part.is_empty() || part == "." || part == ".." {
      return None;
    }
  }
  Some(text.to_string())
}

/// Percent-decoding, one pass. An escape that is not three valid characters
/// stays literal, so a name carrying a real `%` — sent as `%25` — survives,
/// while `%2e%2e` becomes the `..` that the check above then refuses.
fn percent_decoded(input: &[u8]) -> Vec<u8> {
  let mut out = Vec::with_capacity(input.len());
  let mut i = 0;
  while i < input.len() {
    if input[i] == b'%' && i + 2 < input.len() {
      let high = hex_value(input[i + 1]);
      let low = hex_value(input[i + 2]);
      if let (Some(high), Some(low)) = (high, low) {
        out.push(high * 16 + low);
        i += 3;
        continue;
      }
    }
    out.push(input[i]);
    i += 1;
  }
  out
}

fn hex_value(byte: u8) -> Option<u8> {
  match byte {
    b'0'..=b'9' => Some(byte - b'0'),
    b'a'..=b'f' => Some(byte - b'a' + 10),
    b'A'..=b'F' => Some(byte - b'A' + 10),
    _ => None,
  }
}

/// What to call a picture in the `Content-Type`. Only extensions the scan
/// takes can reach here, so this is a closed list.
fn image_type(path: &Path) -> &'static str {
  let ext = path
    .extension()
    .and_then(|ext| ext.to_str())
    .unwrap_or("")
    .to_ascii_lowercase();
  match ext.as_str() {
    "png" => "image/png",
    "gif" => "image/gif",
    // `jpg` and `jpeg`, the only two left standing.
    _ => "image/jpeg",
  }
}

/// The page files, and what to call each one's type.
///
/// An allowlist rather than a read of whatever the request names: the server
/// has no path handling beyond this, so a prefix match on a directory would
/// have it hand out the photo tree, the config, and `Cargo.toml` with the same
/// ease. A new page is a line here and nowhere else.
///
/// Every type spells out a charset, including the two scripts. Neither has a
/// non-ASCII character in its code — the escapes are there for that — but both
/// carry plenty in their comments, and a script served without one is decoded
/// by whichever rule the browser happens to reach for.
fn static_route(path: &[u8]) -> Option<(&'static str, &'static str)> {
  match path {
    b"/" | b"/index.html" => {
      Some(("text/html; charset=utf-8", "client/index.html"))
    }
    b"/selftest.html" => {
      Some(("text/html; charset=utf-8", "client/selftest.html"))
    }
    b"/walltest.html" => {
      Some(("text/html; charset=utf-8", "client/walltest.html"))
    }
    b"/exif.js" => Some((
      "application/javascript; charset=utf-8",
      "client/exif.js",
    )),
    b"/viewer.js" => Some((
      "application/javascript; charset=utf-8",
      "client/viewer.js",
    )),
    _ => None,
  }
}

async fn serve_404<S>(stream: &mut S) -> io::Result<()>
where
  S: AsyncWrite + Unpin,
{
  write_http_response(
    stream,
    "404 Not Found",
    "text/plain",
    b"",
    NO_STORE,
  )
  .await
}

/// One writer for every response.
///
/// The body goes out after the head rather than being copied into a buffer
/// beside it, because a body here is a photograph: assembling the two is a
/// multi-megabyte copy on the way out, and `Connection: close` means there
/// is no pipelined response waiting behind it for the difference to matter.
async fn write_http_response<S>(
  stream: &mut S,
  status: &str,
  ctype: &str,
  body: &[u8],
  cache: &str,
) -> io::Result<()>
where
  S: AsyncWrite + Unpin,
{
  let head = format!(
    "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: {cache}\r\nConnection: close\r\n\r\n",
    body.len(),
  );
  stream.write_all(head.as_bytes()).await?;
  stream.write_all(body).await?;
  stream.flush().await?;
  Ok(())
}

fn request_path(head: &[u8]) -> Option<&[u8]> {
  let mut a = 0;
  while a < head.len() && head[a] != b' ' {
    a += 1;
  }
  if a >= head.len() {
    return None;
  }
  let mut b = a + 1;
  while b < head.len()
    && head[b] != b' '
    && head[b] != b'\r'
    && head[b] != b'\n'
  {
    b += 1;
  }
  let path = &head[a + 1..b];
  // A query string is not part of the path. `/viewer.js?v=2` is the same
  // file, and answering it with a 404 is a blank page that looks exactly
  // like a server that never answered. A fragment is not handled because
  // no client ever sends one: it is stripped by the browser before the
  // request leaves.
  match path.iter().position(|&c| c == b'?') {
    Some(cut) => Some(&path[..cut]),
    None => Some(path),
  }
}

fn find_head_end(head: &[u8]) -> Option<usize> {
  let mut i = 0;
  while i + 3 < head.len() {
    if head[i] == b'\r'
      && head[i + 1] == b'\n'
      && head[i + 2] == b'\r'
      && head[i + 3] == b'\n'
    {
      return Some(i + 4);
    }
    i += 1;
  }
  None
}

fn header_value<'a>(
  head: &'a [u8],
  name: &'a [u8],
) -> Option<&'a [u8]> {
  let mut i = 0;
  // Skip the request line, including its terminator.
  while i < head.len() && head[i] != b'\n' {
    i += 1;
  }
  if i < head.len() {
    i += 1;
  }
  while i < head.len() {
    let mut j = i;
    while j < head.len() && head[j] != b'\r' && head[j] != b'\n' {
      j += 1;
    }
    if j == i {
      break;
    }
    let line = &head[i..j];
    let mut colon = 0;
    while colon < line.len() && line[colon] != b':' {
      colon += 1;
    }
    if colon < line.len() {
      let header = &line[..colon];
      if eq_ignore_case_ascii(header, name) {
        return Some(trim(&line[colon + 1..line.len()]));
      }
    }
    i = j;
    while i < head.len() && (head[i] == b'\r' || head[i] == b'\n') {
      i += 1;
    }
  }
  None
}

fn trim(s: &[u8]) -> &[u8] {
  let mut start = 0;
  let mut end = s.len();
  while start < end && (s[start] == b' ' || s[start] == b'\t') {
    start += 1;
  }
  while end > start && (s[end - 1] == b' ' || s[end - 1] == b'\t') {
    end -= 1;
  }
  &s[start..end]
}

/// Case-insensitive over ASCII, which is the rule for header names and for
/// the host inside an `Origin`. Paths are not folded anywhere:
/// `request_path` hands on exactly what arrived and `static_route` matches
/// it byte for byte, because that is what HTTP says a path is.
fn eq_ignore_case_ascii(a: &[u8], b: &[u8]) -> bool {
  if a.len() != b.len() {
    return false;
  }
  let mut i = 0;
  while i < a.len() {
    if !a[i].eq_ignore_ascii_case(&b[i]) {
      return false;
    }
    i += 1;
  }
  true
}

#[cfg(test)]
mod tests {
  use super::*;

  const WS_REQ: &[u8] = b"GET /ws HTTP/1.1\r\nHost: localhost:8124\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
  const STATIC_REQ: &[u8] =
    b"GET /viewer.js HTTP/1.1\r\nHost: localhost:8124\r\n\r\n";
  const QUERY_REQ: &[u8] =
    b"GET /viewer.js?v=2 HTTP/1.1\r\nHost: localhost:8124\r\n\r\n";
  const WS_QUERY_REQ: &[u8] =
    b"GET /ws?v=2 HTTP/1.1\r\nHost: localhost:8124\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n";
  /// An `Origin` with no `Host` to compare it against, which is a client
  /// that is not a browser rather than one that is hiding.
  const NO_HOST_ORIGIN: &[u8] = b"GET /ws HTTP/1.0\r\nOrigin: http://anywhere\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";

  /// A websocket upgrade naming `Host: localhost:8124` plus whichever
  /// headers a test is asking about, since which headers arrived is the
  /// whole of what the origin tests are.
  fn upgrade(extra: &[(&str, &str)]) -> Vec<u8> {
    let mut head =
      b"GET /ws HTTP/1.1\r\nHost: localhost:8124\r\n".to_vec();
    for (name, value) in extra {
      head.extend(format!("{name}: {value}\r\n").as_bytes());
    }
    head
      .extend(b"Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n");
    head
  }

  /// A browser will open a websocket to any address on the network from any
  /// page it likes, so the `Origin` it is obliged to send is the only thing
  /// between a stranger's laptop on the same wifi and the hide button on
  /// every photo. It costs the displays nothing: a frame's own page names
  /// this host, and a client that is not a browser sends no `Origin` to
  /// refuse at all.
  #[test]
  fn an_upgrade_is_answered_only_to_its_own_page() {
    assert!(
      origin_is_this_host(WS_REQ),
      "no origin means nothing to refuse"
    );
    for here in [
      "http://localhost:8124",
      "http://localhost:8124/",
      "HTTP://LOCALHOST:8124",
      "https://localhost:8124",
    ] {
      assert!(
        origin_is_this_host(&upgrade(&[("Origin", here)])),
        "{here} is this host"
      );
    }
    for elsewhere in [
      "http://evil.example",
      "http://localhost:9999",
      "http://192.0.2.9:8124",
    ] {
      assert!(
        !origin_is_this_host(&upgrade(&[("Origin", elsewhere)])),
        "{elsewhere} is not this host, and a port is part of it"
      );
    }
    assert!(
      !origin_is_this_host(&upgrade(&[(
        "Sec-WebSocket-Origin",
        "http://evil.example",
      )])),
      "the name from the older draft counts too"
    );
    assert!(
      origin_is_this_host(NO_HOST_ORIGIN),
      "with no Host there is nothing to compare against"
    );
  }

  #[test]
  fn parses_ws_request_path() {
    assert_eq!(request_path(WS_REQ), Some(&b"/ws"[..]));
  }

  #[test]
  fn parses_static_request_path() {
    assert_eq!(request_path(STATIC_REQ), Some(&b"/viewer.js"[..]));
  }

  // A page missing from the allowlist is a blank screen, and a page on the
  // list with a name that does not match a file is the same blank screen with
  // a 200 on it. Both are invisible from the display, which is the only place
  // either page is ever opened, so the check lives here where a test run sees
  // it instead.
  #[test]
  fn every_static_route_names_a_file_that_exists() {
    for path in [
      &b"/"[..],
      &b"/index.html"[..],
      &b"/selftest.html"[..],
      &b"/walltest.html"[..],
      &b"/exif.js"[..],
      &b"/viewer.js"[..],
    ] {
      let Some((ctype, file)) = static_route(path) else {
        panic!("{:?} is not routed at all", path);
      };
      assert!(
        ctype.contains("charset=utf-8"),
        "{file} has no charset"
      );
      assert!(
        std::path::Path::new(file).is_file(),
        "{path:?} is routed to {file}, which is not there"
      );
    }
  }

  // The exact two things a prefix match would have let through, and one that
  // only looks like a route.
  #[test]
  fn an_unlisted_path_is_not_a_file() {
    assert_eq!(static_route(b"/../Cargo.toml"), None);
    assert_eq!(static_route(b"/photos/final/keeper.jpg"), None);
    assert_eq!(static_route(b"/selftest.html.bak"), None);
    // Neither half of the thumbnail route is an allowlisted page: the
    // folder is reached only through the `/thumbs/` branch, and `/thumbs`
    // on its own names a directory, which is nothing to serve.
    assert_eq!(static_route(b"/thumbs"), None);
    assert_eq!(static_route(b"/thumbs/trip/beach.jpg"), None);
    // And every route is matched byte for byte, so there is one rule for
    // paths rather than one per branch: folding is reserved for header
    // names. `/WS` used to upgrade while `/Index.html` 404'd.
    assert_eq!(static_route(b"/Index.html"), None);
    assert_eq!(static_route(b"/VIEWER.js"), None);
  }

  /// What `/thumbs/<name>` is willing to turn into a path: a plain
  /// relative name, subfolders and all, and nothing that climbs.
  ///
  /// A climb is refused rather than resolved away — and the name is decoded
  /// before it is checked, because `%2e%2e` is exactly what a browser sends
  /// for a `..` it has just escaped. A real `%` arrives as `%25`, so it
  /// survives one pass of decoding and a stray `%` that is not an escape
  /// stays literal.
  #[test]
  fn a_thumb_request_is_a_name_and_nothing_else() {
    assert_eq!(
      requested_name(b"trip/beach.jpg"),
      Some("trip/beach.jpg".to_string()),
      "subfolders are the normal case, not the exception"
    );
    assert_eq!(
      requested_name(b"20240714-143022_a1b2c3d4.jpg"),
      Some("20240714-143022_a1b2c3d4.jpg".to_string())
    );
    assert_eq!(requested_name(b""), None, "an empty name");
    assert_eq!(requested_name(b"../Cargo.toml"), None);
    assert_eq!(requested_name(b"../../etc/passwd"), None);
    assert_eq!(
      requested_name(b"final/../../etc/passwd"),
      None,
      "a climb is a climb from inside a folder too"
    );
    assert_eq!(requested_name(b"./beach.jpg"), None);
    assert_eq!(requested_name(b"trip//beach.jpg"), None);
    assert_eq!(requested_name(b"bad\xff.jpg"), None, "not UTF-8");
    assert_eq!(
      requested_name(b"bad\0.jpg"),
      None,
      "a nul is not a name"
    );
    // What the client's escaping actually puts on the wire.
    assert_eq!(
      requested_name(b"my%20beach.jpg"),
      Some("my beach.jpg".to_string()),
      "a name with a space is ordinary, not a 404"
    );
    assert_eq!(
      requested_name(b"caf%C3%A9.jpg"),
      Some("café.jpg".to_string()),
      "and so is one with an accent"
    );
    assert_eq!(
      requested_name(b"100%.jpg"),
      Some("100%.jpg".to_string()),
      "a percent that is not an escape stays a percent"
    );
    // A climb that is only a climb once decoded.
    assert_eq!(
      requested_name(b"%2e%2e/Cargo.toml"),
      None,
      "an escaped climb is still a climb"
    );
    assert_eq!(
      requested_name(b"a%2F..%2Fb.jpg"),
      None,
      "an escaped separator makes a separator"
    );
    assert_eq!(
      requested_name(b"%00beach.jpg"),
      None,
      "an escaped nul is still not a name"
    );
  }

  fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
      .join(format!("photo-frame-ws-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
  }

  fn touch(dir: &Path, name: &str) {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
      std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, b"x").unwrap();
  }

  /// The check a name cannot make by itself. `requested_name` turns away a
  /// request that says it wants to climb, but a symbolic link reaches the
  /// same place without saying anything — and a folder of thumbnails is the
  /// one branch the server is willing to read outside its allowlist.
  #[cfg(unix)]
  #[tokio::test(flavor = "current_thread")]
  async fn a_thumb_does_not_follow_a_link_out_of_its_folder() {
    use std::os::unix::fs::symlink;

    let dir = scratch("thumb-link");
    let thumbs = dir.join("thumbs");
    let outside = dir.join("outside");
    std::fs::create_dir_all(&thumbs).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    // Canonical, because that is the spelling `main` hands down and the
    // only one the containment check can mean anything against.
    let root = std::fs::canonicalize(&thumbs).unwrap();
    touch(&root, "trip/keeper.jpg");
    let secret = outside.join("secret.jpg");
    touch(&outside, "secret.jpg");
    symlink(&secret, root.join("link.jpg")).unwrap();
    symlink(&outside, root.join("tree")).unwrap();

    assert!(
      thumb_path(&root, "trip/keeper.jpg").await.is_some(),
      "a picture that really is in the folder is served"
    );
    assert!(
      thumb_path(&root, "link.jpg").await.is_none(),
      "but a link out of it is not"
    );
    assert!(
      thumb_path(&root, "tree/secret.jpg").await.is_none(),
      "nor is a folder of links"
    );
    assert!(
      thumb_path(&root, "trip/keeper.png").await.is_none(),
      "and a name with no file behind it is nothing to serve"
    );

    std::fs::remove_dir_all(&dir).unwrap();
  }

  /// Only extensions the scan takes reach this, so the closed list is the
  /// whole story.
  #[test]
  fn a_thumb_is_served_as_what_it_is() {
    assert_eq!(image_type(Path::new("a.jpg")), "image/jpeg");
    assert_eq!(image_type(Path::new("a.JPEG")), "image/jpeg");
    assert_eq!(image_type(Path::new("trip/a.png")), "image/png");
    assert_eq!(image_type(Path::new("a.gif")), "image/gif");
  }

  #[test]
  fn a_query_string_is_not_part_of_the_path() {
    assert_eq!(request_path(QUERY_REQ), Some(&b"/viewer.js"[..]));
  }

  // The upgrade arm matches on the path, so a query string has to come
  // off before the match or `/ws?v=2` falls through to the static files
  // and answers a display that asked to be upgraded with a 404.
  #[test]
  fn a_query_string_still_reaches_the_websocket() {
    assert_eq!(request_path(WS_QUERY_REQ), Some(&b"/ws"[..]));
  }

  #[test]
  fn finds_websocket_key() {
    assert_eq!(
      header_value(WS_REQ, b"Sec-WebSocket-Key"),
      Some(&b"dGhlIHNhbXBsZSBub25jZQ=="[..])
    );
  }

  #[test]
  fn missing_key_is_none() {
    assert_eq!(header_value(STATIC_REQ, b"Sec-WebSocket-Key"), None);
  }

  #[test]
  fn finds_head_terminator() {
    assert_eq!(find_head_end(STATIC_REQ), Some(STATIC_REQ.len()));
  }

  #[test]
  fn names_the_bytes_of_a_request_that_was_not_one() {
    assert_eq!(first_bytes(b""), "nothing sent");
    // A TLS handshake, which is what https:// looks like here.
    assert_eq!(first_bytes(&[0x16, 0x03, 0x01, 0x02]), "16 03 01 02");
    // Truncated at sixteen bytes: two hex digits and a space each, less
    // the last space, plus the ellipsis.
    let long = [0x41u8; 40];
    assert_eq!(first_bytes(&long).len(), 16 * 3 - 1 + 3);
  }

  /// The gate, over a real socket rather than over a helper: a tile whose photograph
  /// is not in the listing is refused even though the bytes are sitting in `thumbs/`,
  /// and both spellings of a photo that is in it are served.
  #[tokio::test(flavor = "current_thread")]
  async fn a_thumb_is_sent_only_for_a_photo_in_the_listing() {
    /// One request, one response, read back as text. An in-memory pair rather than
    /// a socket: the route writes a response and nothing else, so a duplex proves
    /// the same thing without needing a listener.
    async fn response(
      thumbs: &Option<PathBuf>,
      demand: &Demand,
      name: &str,
    ) -> String {
      let (mut client, mut server) = tokio::io::duplex(4096);
      serve_thumb(&mut server, name.as_bytes(), thumbs, demand)
        .await
        .unwrap();
      drop(server);
      let mut buf = Vec::new();
      client.read_to_end(&mut buf).await.unwrap();
      String::from_utf8(buf).unwrap()
    }

    let dir = scratch("thumb-gate");
    // Canonical, because that is the spelling `main` hands down.
    let thumbs = std::fs::canonicalize(&dir).unwrap();
    touch(&thumbs, "keeper.jpg");
    touch(&thumbs, "excluded.jpg");
    // One photo the scan handed out, under a PNG name: its tile lives at the `.jpg`
    // spelling, and either spelling has to pass the gate.
    let demand = Demand::new(&[(0, "keeper.png".to_string())]);
    let thumbs = Some(thumbs);

    let ok = response(&thumbs, &demand, "keeper.jpg").await;
    assert!(
      ok.starts_with("HTTP/1.1 200 OK"),
      "a photo in `final/` is served: {ok:?}"
    );
    let via_keeper = response(&thumbs, &demand, "keeper.png").await;
    assert!(
      via_keeper.starts_with("HTTP/1.1 200 OK"),
      "the keeper's own spelling reaches the `.jpg` tile: {via_keeper:?}"
    );
    // The bytes exist, so only the gate can be what refuses them.
    assert!(
      thumbs.as_ref().unwrap().join("excluded.jpg").exists(),
      "the fixture has to be a real file, or the test proves nothing"
    );
    let hidden = response(&thumbs, &demand, "excluded.jpg").await;
    assert!(
      hidden.starts_with("HTTP/1.1 404 Not Found"),
      "a tile whose photo is not in `final/` is never sent: {hidden:?}"
    );
    let unknown = response(&thumbs, &demand, "nobody.jpg").await;
    assert!(
      unknown.starts_with("HTTP/1.1 404 Not Found"),
      "an unknown name is refused the same way: {unknown:?}"
    );
    let alias = response(&thumbs, &demand, "keeper.jpeg").await;
    assert!(
      alias.starts_with("HTTP/1.1 404 Not Found"),
      "an unregistered spelling is not an alias: {alias:?}"
    );

    demand.reload(&[]);
    let removed = response(&thumbs, &demand, "keeper.jpg").await;
    assert!(
      removed.starts_with("HTTP/1.1 404 Not Found"),
      "reloading the listing revokes the old tile: {removed:?}"
    );

    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn occasion_wire_entries_drop_unnamed_groups_and_conflicting_paths()
  {
    let named = library::SearchPhoto {
      id: 1,
      path: PathBuf::from("named.jpg"),
      canonical_path: PathBuf::from("named.jpg"),
      name: "named.jpg".into(),
    };
    let unnamed = library::SearchPhoto {
      id: 2,
      path: PathBuf::from("unnamed.jpg"),
      canonical_path: PathBuf::from("unnamed.jpg"),
      name: "unnamed.jpg".into(),
    };
    let conflict = library::SearchPhoto {
      id: 3,
      path: PathBuf::from("link.jpg"),
      canonical_path: PathBuf::from("target.jpg"),
      name: "link.jpg".into(),
    };
    let mut metadata = HashMap::new();
    metadata.insert(
      named.path.clone(),
      OccasionMetadata {
        taken_at: Some("20240101-010000".into()),
        occasion_id: Some("a".into()),
        label: Some("Alpha".into()),
      },
    );
    metadata.insert(
      unnamed.path.clone(),
      OccasionMetadata {
        taken_at: Some("20240102-010000".into()),
        occasion_id: Some("u".into()),
        label: None,
      },
    );
    metadata.insert(
      conflict.path.clone(),
      OccasionMetadata {
        taken_at: Some("20240103-010000".into()),
        occasion_id: Some("x".into()),
        label: Some("scanned".into()),
      },
    );
    metadata.insert(
      conflict.canonical_path.clone(),
      OccasionMetadata {
        taken_at: Some("20240103-010000".into()),
        occasion_id: Some("x".into()),
        label: Some("canonical".into()),
      },
    );

    let entries =
      occasion_entries(&[named, unnamed, conflict], &metadata);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].occasion_id.as_deref(), Some("a"));
    assert_eq!(entries[0].label.as_deref(), Some("Alpha"));
    assert_eq!(
      entries[1].taken_at.as_deref(),
      Some("20240102-010000")
    );
    assert!(
      entries[1].occasion_id.is_none() && entries[1].label.is_none(),
      "an unnamed occasion is an ordinary dated photo on the wire"
    );
    assert!(
      entries[2].taken_at.is_none()
        && entries[2].occasion_id.is_none()
        && entries[2].label.is_none(),
      "conflicting path spellings are not guessed"
    );
  }

  #[test]
  fn occasion_entries_reject_invalid_capture_dates() {
    let photo = library::SearchPhoto {
      id: 1,
      path: PathBuf::from("bad.jpg"),
      canonical_path: PathBuf::from("bad.jpg"),
      name: "bad.jpg".into(),
    };
    let mut metadata = HashMap::new();
    metadata.insert(
      photo.path.clone(),
      OccasionMetadata {
        taken_at: Some("sometime in june".into()),
        occasion_id: Some("a".into()),
        label: Some("Alpha".into()),
      },
    );
    let entries = occasion_entries(&[photo], &metadata);
    assert_eq!(entries.len(), 1);
    assert!(entries[0].taken_at.is_none());
    assert!(entries[0].occasion_id.is_none());
    assert!(entries[0].label.is_none());
  }

  #[tokio::test(flavor = "current_thread")]
  async fn occasion_load_pushes_a_snapshot_after_reading_sqlite() {
    use crate::library::Library;
    use rusqlite::{params, Connection};
    use std::time::Duration;

    let dir =
      std::fs::canonicalize(scratch("occasion-load")).unwrap();
    touch(&dir, "named.jpg");
    let photo = dir.join("named.jpg");
    let database = dir.join("occasions.sqlite3");
    {
      let connection = Connection::open(&database).unwrap();
      connection
        .execute(
          "CREATE TABLE photos (out_path TEXT, taken_at TEXT, occasion_id TEXT)",
          [],
        )
        .unwrap();
      connection
        .execute(
          "CREATE TABLE occasion_names (occasion_id TEXT PRIMARY KEY, name TEXT NOT NULL)",
          [],
        )
        .unwrap();
      connection
        .execute(
          "INSERT INTO photos (out_path, taken_at, occasion_id) VALUES (?1, ?2, ?3)",
          params![photo.to_string_lossy(), "20240101-010000", "a"],
        )
        .unwrap();
      connection
        .execute(
          "INSERT INTO occasion_names (occasion_id, name) VALUES (?1, ?2)",
          params!["a", "Alpha"],
        )
        .unwrap();
    }
    let library = Library::scan(&dir, 1).unwrap();
    let gallery = Arc::new(Mutex::new(Gallery::new(
      library,
      dir.join("exclude"),
      1,
      Duration::from_secs(1),
      Duration::from_secs(1),
      false,
      Some(database),
    )));
    let (tx, mut rx) = unbounded::<Message>();
    let permits = Arc::new(Semaphore::new(1));
    load_occasions(gallery, tx, permits).await;
    let message = rx.try_recv().unwrap();
    let text = message.to_text().unwrap();
    assert!(text.contains("\"type\":\"occasions\""), "{text}");
    assert!(text.contains("\"t\":\"20240101-010000\""), "{text}");
    assert!(text.contains("\"l\":\"Alpha\""), "{text}");
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[tokio::test(flavor = "current_thread")]
  async fn search_worker_uses_configured_database() {
    use crate::library::Library;
    use futures_util::StreamExt;
    use rusqlite::{params, Connection};
    use std::time::Duration;

    let dir = std::fs::canonicalize(scratch("search-db")).unwrap();
    touch(&dir, "first.jpg");
    let photo = dir.join("first.jpg");
    let database = dir.join("captions.sqlite3");
    {
      let connection = Connection::open(&database).unwrap();
      connection
        .execute(
          "CREATE TABLE photos (out_path TEXT, alt TEXT, landmark TEXT)",
          [],
        )
        .unwrap();
      connection
        .execute(
          "INSERT INTO photos (out_path, alt, landmark) VALUES (?1, ?2, ?3)",
          params![photo.to_string_lossy(), "A caption", "Harbour"],
        )
        .unwrap();
    }

    let library = Library::scan(&dir, 1).unwrap();
    let first_id = library
      .listing()
      .into_iter()
      .find(|(_, name)| name == "first.jpg")
      .unwrap()
      .0;
    let gallery = Arc::new(Mutex::new(Gallery::new(
      library,
      dir.join("exclude"),
      1,
      Duration::from_secs(1),
      Duration::from_secs(1),
      false,
      Some(database),
    )));
    let (tx, mut rx) = unbounded::<Message>();
    let (search_tx, search_rx) =
      watch::channel::<Option<SearchRequest>>(None);
    let permits = Arc::new(Semaphore::new(1));
    spawn_search_worker(gallery, tx, permits, search_rx);
    search_tx
      .send(Some(SearchRequest {
        q: "caption".into(),
        generation: 1,
      }))
      .unwrap();

    let message = rx.next().await.unwrap();
    let text = message.to_text().unwrap();
    assert!(text.contains("\"generation\":1"), "{text}");
    assert!(
      text.contains(&format!("\"ids\":[{first_id}]")),
      "{text}"
    );

    drop(search_tx);
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[cfg(unix)]
  #[tokio::test(flavor = "current_thread")]
  async fn search_worker_uses_scanned_path_for_a_symlink() {
    use crate::library::Library;
    use futures_util::StreamExt;
    use rusqlite::{params, Connection};
    use std::os::unix::fs::symlink;
    use std::time::Duration;

    let dir =
      std::fs::canonicalize(scratch("search-db-link")).unwrap();
    let root = dir.join("final");
    let target = dir.join("target");
    touch(&target, "photo.jpg");
    std::fs::create_dir_all(&root).unwrap();
    let linked = root.join("linked.jpg");
    symlink(target.join("photo.jpg"), &linked).unwrap();
    let database = dir.join("captions.sqlite3");
    {
      let connection = Connection::open(&database).unwrap();
      connection
        .execute(
          "CREATE TABLE photos (out_path TEXT, alt TEXT, landmark TEXT)",
          [],
        )
        .unwrap();
      connection
        .execute(
          "INSERT INTO photos (out_path, alt, landmark) VALUES (?1, ?2, ?3)",
          params![
            linked.to_string_lossy(),
            "caption from link",
            None::<String>
          ],
        )
        .unwrap();
    }

    let library = Library::scan(&root, 1).unwrap();
    let first_id = library
      .listing()
      .into_iter()
      .find(|(_, name)| name == "linked.jpg")
      .unwrap()
      .0;
    let gallery = Arc::new(Mutex::new(Gallery::new(
      library,
      dir.join("exclude"),
      1,
      Duration::from_secs(1),
      Duration::from_secs(1),
      false,
      Some(database),
    )));
    let (tx, mut rx) = unbounded::<Message>();
    let (search_tx, search_rx) =
      watch::channel::<Option<SearchRequest>>(None);
    let permits = Arc::new(Semaphore::new(1));
    spawn_search_worker(gallery, tx, permits, search_rx);
    search_tx
      .send(Some(SearchRequest {
        q: "from link".into(),
        generation: 1,
      }))
      .unwrap();

    let message = rx.next().await.unwrap();
    let text = message.to_text().unwrap();
    assert!(
      text.contains(&format!("\"ids\":[{first_id}]")),
      "{text}"
    );

    drop(search_tx);
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[tokio::test(flavor = "current_thread")]
  async fn search_worker_coalesces_and_drops_superseded_requests() {
    use crate::library::Library;
    use futures_util::StreamExt;
    use std::time::Duration;

    let dir = scratch("search-worker");
    touch(&dir, "first.jpg");
    touch(&dir, "second.jpg");
    let library = Library::scan(&dir, 1).unwrap();
    let gallery = Arc::new(Mutex::new(Gallery::new(
      library,
      dir.join("exclude"),
      1,
      Duration::from_secs(1),
      Duration::from_secs(1),
      false,
      None,
    )));
    let (tx, mut rx) = unbounded::<Message>();
    let (search_tx, search_rx) =
      watch::channel::<Option<SearchRequest>>(None);
    let permits = Arc::new(Semaphore::new(1));
    // Hold the only permit until both requests are queued. The worker must
    // coalesce them rather than scan and answer the first one.
    let held = permits.clone().acquire_owned().await.unwrap();
    spawn_search_worker(gallery, tx, permits, search_rx);
    search_tx
      .send(Some(SearchRequest {
        q: "first".into(),
        generation: 1,
      }))
      .unwrap();
    search_tx
      .send(Some(SearchRequest {
        q: "second".into(),
        generation: 2,
      }))
      .unwrap();
    drop(held);

    let message = rx.next().await.unwrap();
    let text = message.to_text().unwrap();
    assert!(text.contains("\"generation\":2"), "{text}");
    assert!(text.contains("\"q\":\"second\""), "{text}");
    assert!(!text.contains("\"q\":\"first\""), "{text}");

    drop(search_tx);
    std::fs::remove_dir_all(&dir).unwrap();
  }
}
