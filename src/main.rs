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
  // Small copies are only worth a display asking for when the folder is
  // really there: a wall opens with six requests at once, and six 404s is a
  // wall that stays black with nothing on the glass to say why. The other
  // direction gets a line too, because it has a look of its own — a wall
  // whose tiles are full photos opens slower and says nothing about it.
  // Canonical, so that the containment check behind `/thumbs/` compares
  // against the spelling the filesystem itself resolves to, and works it
  // out once rather than per small copy: a wall opening is six requests,
  // and each would otherwise resolve the folder and then itself.
  let wanted = cfg.thumbs();
  let thumbs = match fs::canonicalize(&wanted) {
    Ok(there) if there.is_dir() => {
      println!("  thumbnails from {}", there.display());
      Some(there)
    }
    _ => {
      println!(
        "  no thumbnails at {} — tiles draw the photos",
        wanted.display()
      );
      None
    }
  };
  let listener = TcpListener::bind(&cfg.addr).await?;
  println!("photo frame on http://{}", cfg.addr);

  // The gallery is shared by every connection and mutated by hide, so it
  // sits behind a lock. Nothing is held across an await: the only slow
  // work — reading a photo — happens on a blocking thread that was handed
  // a path, not the gallery.
  let gallery = Arc::new(Mutex::new(Gallery::new(
    library,
    exclude,
    seed,
    cfg.interval,
    cfg.pause,
    thumbs.is_some(),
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
    tokio::spawn(handle_connection(
      stream,
      gallery.clone(),
      thumbs.clone(),
    ));
  }
  Ok(())
}
