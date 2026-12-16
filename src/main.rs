#[macro_use]
mod log;
mod config;
mod gallery;
mod icon;
mod library;
mod protocol;
mod ws;

use crate::config::Config;
use crate::gallery::{Gallery, HEARTBEAT};
use crate::library::{random_seed, Library};
use crate::ws::handle_connection;
use std::{fs, io, sync::Arc};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::time::{interval, MissedTickBehavior};

/// One process serves both the page and the photos: browsers load
/// `index.html` over plain HTTP, then open `/ws` and ask for what they
/// want to draw.
#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
  let cfg = Config::from_env();
  // Without PHOTO_SEED each run draws its own order, so the slideshow
  // starts on a different photo every time; the seed is printed below so
  // a good one can be pinned.
  let seed = cfg.seed.unwrap_or_else(random_seed);
  // Scan before binding, so a bad photo root fails loudly at startup
  // instead of leaving a server up with nothing to show. The exclude
  // folder is created afterwards: it does not need to exist for the scan
  // to skip it, and creating it first would conjure up a missing root.
  let library = Library::scan(&cfg.root, seed, &cfg.exclude)?;
  fs::create_dir_all(&cfg.exclude)?;
  println!(
    "{} photos from {} (order seed {seed})",
    library.len(),
    cfg.root.display()
  );
  println!(
    "  {:?} per slide, {:?} pause after a swipe",
    cfg.interval, cfg.pause
  );
  println!("  hiding photos into {}", cfg.exclude.display());
  let listener = TcpListener::bind(&cfg.addr).await?;
  println!("photo frame on http://{}", cfg.addr);

  // The gallery is shared by every connection and mutated by hide, so it
  // sits behind a lock. Nothing is held across an await: the only slow
  // work — reading a photo — happens on a blocking thread that was handed
  // a path, not the gallery.
  let gallery = Arc::new(Mutex::new(Gallery::new(
    library,
    cfg.exclude.clone(),
    seed,
    cfg.interval,
    cfg.pause,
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

  while let Ok((stream, _)) = listener.accept().await {
    tokio::spawn(handle_connection(stream, gallery.clone()));
  }
  Ok(())
}
