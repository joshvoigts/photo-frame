use crate::gallery::Gallery;
use crate::protocol::{self, parse_client_msg, ClientMsg};
use futures_channel::mpsc::{unbounded, UnboundedSender};
use futures_util::{future, pin_mut, StreamExt};
use std::{io, sync::Arc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, Semaphore};
use tokio::{fs, task};
use tokio_tungstenite::tungstenite::{
  handshake::derive_accept_key,
  protocol::{Message, Role},
};
use tokio_tungstenite::WebSocketStream;

/// Photos one display may have in flight at once.
///
/// A display asks for a window around the photo it is showing — one
/// behind it, itself, and three after it, which is five — and asks for
/// the whole window at once when it lands on a new photo. The read loop
/// awaits a permit before it will read the next message, so a ceiling
/// below the window serialises its tail: the last want sits waiting for
/// one of the first four to finish reading before its own disk read even
/// starts. Six is the window plus one, so a want that arrives while the
/// glass is already moving does not have to wait behind one that is
/// already spent.
///
/// It is still a ceiling rather than an unbounded queue, so a client
/// asking for the whole library queues in its own read loop instead of
/// filling memory with megabytes nobody is going to draw.
const IN_FLIGHT: usize = 6;

/// Routes one accepted connection: serve static files or upgrade to
/// WebSocket. Every connection says who asked for what, so a display that
/// shows nothing can be told apart from a display that never reached us.
pub async fn handle_connection(
  mut stream: TcpStream,
  gallery: Arc<Mutex<Gallery>>,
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
    Some(path) if eq_bytes(path, b"/ws") => {
      println!("{peer} websocket open");
      let _ = handle_ws(stream, &head[..], gallery).await;
      println!("{peer} websocket closed");
    }
    Some(path) => {
      println!("{peer} {}", String::from_utf8_lossy(path));
      let _ = serve_static(&mut stream, path).await;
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

async fn handle_ws(
  mut stream: TcpStream,
  head: &[u8],
  gallery: Arc<Mutex<Gallery>>,
) -> io::Result<()> {
  match header_value(head, b"Sec-WebSocket-Key") {
    None => {
      // Not an upgrade request: answer with a plain 400 and close.
      let mut resp = Vec::new();
      resp.extend(
        b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
      );
      stream.write_all(&resp).await?;
      stream.flush().await?;
      return Ok(());
    }
    Some(key) => {
      let accept = derive_accept_key(key);
      let mut resp = Vec::new();
      resp.extend(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: ");
      resp.extend(accept.as_bytes());
      resp.extend(b"\r\n\r\n");
      stream.write_all(&resp).await?;
      stream.flush().await?;
    }
  }

  let ws =
    WebSocketStream::from_raw_socket(stream, Role::Server, None)
      .await;
  client_loop(ws, gallery).await;
  Ok(())
}

/// Runs the read/write loops for one connected display.
///
/// Everything a display asks for is answered from here: the server keeps
/// no per-client state beyond the socket itself, so there is no slideshow
/// task to route through and nothing to fall out of step.
async fn client_loop(
  ws: WebSocketStream<TcpStream>,
  gallery: Arc<Mutex<Gallery>>,
) {
  let (write, mut read) = ws.split();
  let (tx, rx) = unbounded::<Message>();
  let permits = Arc::new(Semaphore::new(IN_FLIGHT));

  // Joining hands the gallery our outbound channel and sends the
  // welcome; everything the client receives is written from here.
  gallery.lock().await.join(tx.clone());

  let inbound = async {
    while let Some(item) = read.next().await {
      let Ok(msg) = item else { break };
      if !msg.is_text() {
        continue;
      }
      match parse_client_msg(msg.to_text().unwrap_or_default()) {
        Some(ClientMsg::Want { index }) => {
          want(&tx, &gallery, &permits, index).await;
        }
        Some(ClientMsg::Hide { index }) => {
          gallery.lock().await.hide(index);
        }
        None => {}
      }
    }
  };

  let outbound = rx.map(Ok).forward(write);

  pin_mut!(inbound, outbound);
  future::select(inbound, outbound).await;
}

/// Sends one photo: its name as a word, then its bytes as a frame.
///
/// Reading happens on a blocking thread, because a photo on a spinning
/// disk or an SD card is not something to do inside the async loop. The
/// index is carried through untouched, so a hide that lands while the
/// read is in flight simply means the client drops a frame it no longer
/// wants — it clears what it holds on every removal anyway.
async fn want(
  tx: &UnboundedSender<Message>,
  gallery: &Arc<Mutex<Gallery>>,
  permits: &Arc<Semaphore>,
  index: u32,
) {
  let Some((path, name)) = gallery.lock().await.photo(index) else {
    return;
  };
  // Taking the permit here rather than spawning and counting is what
  // makes the bound real: a client asking for more than it can use waits
  // in its own read loop, instead of queueing whole photos in memory.
  let Ok(permit) = permits.clone().acquire_owned().await else {
    return;
  };
  let _ = tx.unbounded_send(protocol::photo(index, &name));
  let tx = tx.clone();
  task::spawn_blocking(move || {
    let _permit = permit;
    match std::fs::read(&path) {
      Ok(bytes) => {
        let _ = tx.unbounded_send(protocol::frame(index, &bytes));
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
) -> io::Result<()> {
  // The icon is drawn rather than stored, so there is no file to read
  // for it. It is what iOS puts on the home screen; without one it
  // screenshots the page instead and letterboxes the result.
  if eq_bytes(path, b"/icon.png") {
    return write_http_response(
      stream,
      "200 OK",
      "image/png",
      crate::icon::png(),
    )
    .await;
  }
  let Some((ctype, file)) = static_route(path) else {
    return serve_404(stream).await;
  };
  match fs::read(file).await {
    Ok(body) => {
      write_http_response(stream, "200 OK", ctype, &body).await
    }
    Err(_) => serve_404(stream).await,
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

async fn serve_404(stream: &mut TcpStream) -> io::Result<()> {
  write_http_response(stream, "404 Not Found", "text/plain", b"")
    .await
}

async fn write_http_response(
  stream: &mut TcpStream,
  status: &str,
  ctype: &str,
  body: &[u8],
) -> io::Result<()> {
  let mut resp = Vec::new();
  resp.extend(
    format!(
      "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
      body.len(),
    )
    .as_bytes(),
  );
  resp.extend(body);
  stream.write_all(&resp).await?;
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

fn eq_bytes(a: &[u8], b: &[u8]) -> bool {
  a.len() == b.len() && eq_ignore_case_ascii(a, b)
}

fn eq_ignore_case_ascii(a: &[u8], b: &[u8]) -> bool {
  if a.len() != b.len() {
    return false;
  }
  let mut i = 0;
  while i < a.len() {
    if lower(a[i]) != lower(b[i]) {
      return false;
    }
    i += 1;
  }
  true
}

fn lower(byte: u8) -> u8 {
  if (65..=90).contains(&byte) {
    byte + 32
  } else {
    byte
  }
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
}
