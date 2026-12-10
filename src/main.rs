#[macro_use]
mod log;
mod config;
mod frame;
mod library;
mod protocol;
mod slideshow;
mod ws;

use crate::config::Config;
use crate::library::{random_seed, Library};
use crate::slideshow::slideshow_loop;
use crate::ws::handle_connection;
use futures_channel::mpsc::unbounded;
use std::{fs, io};
use tokio::net::TcpListener;

/// One process serves both the page and the photo stream: browsers load
/// `index.html` over plain HTTP, then open `/ws` for pixels.
#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
  let cfg = Config::from_env();
  // Without PHOTO_SEED each run draws its own order, so the slideshow
  // starts on a different photo every time; the seed is printed below so
  // a good one can be pinned.
  let seed = cfg.seed.unwrap_or_else(random_seed);
  // Scan before binding, so a bad photo root fails loudly at startup
  // instead of leaving a server up with nothing to show. The hidden
  // folder is created afterwards: it does not need to exist for the scan
  // to skip it, and creating it first would conjure up a missing root.
  let library = Library::scan(&cfg.root, seed, &cfg.hidden)?;
  fs::create_dir_all(&cfg.hidden)?;
  println!(
    "{} photos from {} (order seed {seed})",
    library.len(),
    cfg.root.display()
  );
  println!(
    "  {}x{} frames, {:?} per slide, {:?} pause after a swipe",
    cfg.width, cfg.height, cfg.interval, cfg.pause
  );
  println!("  hiding photos into {}", cfg.hidden.display());
  let listener = TcpListener::bind(&cfg.addr).await?;
  println!("photo frame on http://{}", cfg.addr);
  let (cmd_tx, cmd_rx) = unbounded();
  tokio::spawn(slideshow_loop(cmd_rx, cmd_tx.clone(), cfg, library));
  while let Ok((stream, _)) = listener.accept().await {
    tokio::spawn(handle_connection(stream, cmd_tx.clone()));
  }
  Ok(())
}
