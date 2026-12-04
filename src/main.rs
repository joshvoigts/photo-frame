mod config;
mod frame;
mod library;
mod protocol;
mod slideshow;
mod ws;

use crate::config::Config;
use crate::library::Library;
use crate::slideshow::slideshow_loop;
use crate::ws::handle_connection;
use futures_channel::mpsc::unbounded;
use std::io;
use tokio::net::TcpListener;

/// One process serves both the page and the photo stream: browsers load
/// `index.html` over plain HTTP, then open `/ws` for pixels.
#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
  let cfg = Config::from_env();
  // Scan before binding, so a bad photo root fails loudly at startup
  // instead of leaving a server up with nothing to show.
  let library = Library::scan(&cfg.root, cfg.seed)?;
  println!("{} photos from {}", library.len(), cfg.root.display());
  println!(
    "  {}x{} frames, {:?} per slide, {:?} pause after a swipe",
    cfg.width, cfg.height, cfg.interval, cfg.pause
  );
  let listener =
    TcpListener::bind((cfg.host.as_str(), cfg.port)).await?;
  println!("photo frame on http://{}", listener.local_addr()?);
  let (cmd_tx, cmd_rx) = unbounded();
  tokio::spawn(slideshow_loop(cmd_rx, cmd_tx.clone(), cfg, library));
  while let Ok((stream, _)) = listener.accept().await {
    tokio::spawn(handle_connection(stream, cmd_tx.clone()));
  }
  Ok(())
}
