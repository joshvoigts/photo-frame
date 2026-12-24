#[macro_use]
mod log;
mod config;
mod db;
mod exif;
mod exif_write;
mod gallery;
mod icon;
mod library;
mod protocol;
mod search;
mod thumb;
mod ws;

use crate::config::Config;
use crate::gallery::{Gallery, HEARTBEAT};
use crate::library::{random_seed, Library};
use crate::thumb::{Demand, Maker};
use crate::ws::handle_connection;
use std::io::Error;
use std::{fs, io, sync::Arc};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Semaphore};
use tokio::task;
use tokio::time::{interval, MissedTickBehavior};

/// One process serves both the page and the photos: browsers load
/// `index.html` over plain HTTP, then open `/ws` and ask for what they
/// want to draw.
#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
  let cfg = Config::from_env()?;
  // Without PHOTO_SEED each run draws its own order, so the slideshow
  // starts on a different photo every time; the seed is printed below so
  // a good one can be pinned.
  let seed = cfg.seed.unwrap_or_else(random_seed);
  // Scan before binding, so a library that is not there fails at startup
  // instead of leaving a server up with nothing to show. Only the keepers
  // are walked, and nothing else is reachable from inside them: `exclude/`
  // and `thumbs/` are siblings, so the walk never has to recognise a folder
  // of small copies and decide what it is. The exclude folder is made after
  // the scan, so a mistyped PHOTO_LIBRARY is reported before the frame
  // starts creating folders it was never asked for.
  let root = cfg.root();
  // photo-collect canonicalizes its output directory. Use the same root
  // spelling for the scan; search also tries each file's scanned and canonical
  // spellings so symlinked entries can join either kind of row.
  let root = fs::canonicalize(&root).map_err(|err| {
    Error::new(err.kind(), format!("{}: {err}", root.display()))
  })?;
  // `scan` is the check that the library exists, and its error already names
  // the folder it could not read. The mistake worth translating — a unit still
  // written against the three separate settings, aimed one folder too low — is
  // caught by name in `Config::parse`, so there is nothing to add here.
  let library = Library::scan(&root, seed)?;
  let exclude = cfg.exclude();
  fs::create_dir_all(&exclude)?;
  println!(
    "{} photos from {} (order seed {seed})",
    library.len(),
    root.display()
  );
  println!(
    "  {:?} per slide, {:?} pause after a swipe",
    cfg.interval, cfg.pause
  );
  println!("  hiding photos into {}", exclude.display());
  // Small copies are what make a wall of the whole library worth opening, and
  // there are two ways the folder gets filled: `photo-collect` writes it, or
  // this frame does, on a background thread, at its own pace. So the folder is
  // made if it is not there — the frame now writes in it, and a library with no
  // cache beside it gets one rather than a wall with holes in it.
  //
  // A folder that cannot be created is a folder the frame will not write in,
  // and that is what the absence below already means: displays are told there
  // are no small copies and stop asking, which is quieter and truer than a
  // screenful of 404s on a read-only mount.
  //
  // Canonical, so that the containment check behind `/thumbs/` compares against
  // the spelling the filesystem itself resolves to, and works it out once rather
  // than per small copy: a wall opening is a dozen requests, and each would
  // otherwise resolve the folder and then itself.
  let wanted = cfg.thumbs();
  if !wanted.is_dir() {
    if let Err(err) = fs::create_dir_all(&wanted) {
      println!(
        "  no small copies: could not create {} — {err}",
        wanted.display()
      );
    }
  }
  let thumbs = match fs::canonicalize(&wanted) {
    Ok(there) if there.is_dir() => Some(there),
    _ => None,
  };
  // The listing is taken before the library moves into the gallery. It is the
  // same list a display is handed on connect, which is what lets the frame make
  // a copy of a photograph under the only name anybody will ever ask for it by.
  let listing = library.listing();
  // Where the displays are looking, as far as the server can tell. Shared by
  // every socket and by the worker; see `thumb::Demand`.
  let demand = Demand::new(&listing);
  match &thumbs {
    Some(dir) => println!("  small copies in {}", dir.display()),
    None => println!(
      "  no small copies, and nowhere to write them — the wall fills only \
       the photos a display is already holding"
    ),
  }
  let listener = TcpListener::bind(&cfg.addr).await?;
  println!("photo frame on http://{}", cfg.addr);
  if let Some(path) = &cfg.collect_db {
    println!(
      "  photo-collect database {} (read-only)",
      path.display()
    );
  }

  // The gallery is shared by every connection and mutated by hide and rotate,
  // so it sits behind a lock. Slow file work happens on blocking threads; the
  // gallery lock itself is not held while a photo is read or decoded.
  let gallery = Arc::new(Mutex::new(Gallery::new(
    library,
    exclude,
    seed,
    cfg.interval,
    cfg.pause,
    thumbs.is_some(),
    cfg.collect_db.clone(),
  )));
  {
    let gallery = gallery.clone();
    tokio::spawn(async move {
      let mut ticker = interval(HEARTBEAT);
      ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
      loop {
        ticker.tick().await;
        gallery.lock().await.heartbeat();
      }
    });
  }

  // The small-copy worker, if there is anywhere to write. See `src/thumb.rs`
  // for why this exists and why it holds no queue.
  if let Some(dir) = thumbs.clone() {
    // A killed run leaves its temporary name behind for ever, because nothing looks
    // for it and nothing else sweeps it. The frame's `.tmp` namespace is swept
    // recursively at startup; a `.part` beside this folder belongs to another
    // program and is not ours to clear.
    thumb::sweep_temp(&dir);
    let gallery = gallery.clone();
    let demand = demand.clone();
    // Indexed by id, so the jobs can live behind an `Arc` and a sweep can be
    // handed to a blocking thread for the price of a reference count — forty
    // thousand cloned paths once an hour would be silly.
    let jobs = Arc::new(thumb::jobs(&listing, &root, &dir));
    tokio::spawn(async move {
      let mut maker = Maker::new(jobs.clone(), demand.clone());
      loop {
        // Which photographs still lack a copy. Off the event loop: this server
        // runs its whole loop on one thread, and a stat per photograph inside
        // it would stall every socket for the duration.
        let scanned = jobs.clone();
        match task::spawn_blocking(move || Maker::missing(&scanned))
          .await
        {
          Ok(found) => {
            // Silent once the folder is full: an hourly line saying zero is a journal
            // that never says anything, and the heartbeat already says the server is
            // alive. A hole that appears later is said when it is found.
            if !found.is_empty() {
              println!(
                "  {} photo(s) without a small copy",
                found.len()
              );
            }
            maker.reload(found);
          }
          Err(err) => {
            eprintln!("could not check for small copies: {err}")
          }
        }
        // `next` re-derives what is nearest on every call, so a wall that
        // travels while this loop runs is followed without any further work.
        while let Some(job) = maker.next() {
          if let Some(id) = Maker::make(job).await {
            // Only worth announcing once the bytes are on disk: the display's
            // one reaction is to ask for the file again.
            gallery.lock().await.small_copy(id);
          }
        }
        // Normally rest for an hour. A failed rotation wakes us immediately;
        // either way the next pass derives missing copies from the folder.
        tokio::select! {
          _ = tokio::time::sleep(thumb::RESWEEP) => {}
          _ = demand.notified() => {}
        }
      }
    });
  }

  // Caption scans are explicit and coalesced per display. One shared permit
  // keeps a room full of displays from multiplying the same disk I/O.
  let search_permits = Arc::new(Semaphore::new(1));
  while let Ok((stream, _)) = listener.accept().await {
    tokio::spawn(handle_connection(
      stream,
      gallery.clone(),
      thumbs.clone(),
      demand.clone(),
      search_permits.clone(),
    ));
  }
  Ok(())
}
