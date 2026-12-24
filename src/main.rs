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

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
  let cfg = Config::from_env()?;
  let seed = cfg.seed.unwrap_or_else(random_seed);
  let root = cfg.root();
  // Use the same canonical root spelling as photo-collect for metadata lookups.
  let root = fs::canonicalize(&root).map_err(|err| {
    Error::new(err.kind(), format!("{}: {err}", root.display()))
  })?;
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
  // Canonicalize once for the thumbnail route's containment check.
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
  let listing = library.listing();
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

  // Slow file work happens on blocking tasks, outside this lock.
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

  if let Some(dir) = thumbs.clone() {
    thumb::sweep_temp(&dir);
    let gallery = gallery.clone();
    let demand = demand.clone();
    let jobs = Arc::new(thumb::jobs(&listing, &root, &dir));
    tokio::spawn(async move {
      let mut maker = Maker::new(jobs.clone(), demand.clone());
      loop {
        // Filesystem stats must stay off the single-threaded event loop.
        let scanned = jobs.clone();
        match task::spawn_blocking(move || Maker::missing(&scanned))
          .await
        {
          Ok(found) => {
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
        while let Some(job) = maker.next() {
          if let Some(id) = Maker::make(job).await {
            gallery.lock().await.small_copy(id);
          }
        }
        // Demand or a failed rotation triggers an earlier resweep.
        tokio::select! {
          _ = tokio::time::sleep(thumb::RESWEEP) => {}
          _ = demand.notified() => {}
        }
      }
    });
  }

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
