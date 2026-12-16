use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::{protocol::Message, Bytes};

/// Bytes before a photo's own bytes: its index, little endian. Frames can
/// arrive out of order — a hide lands while one is still being read — so
/// the client reads the index off the front rather than assuming.
pub const HEADER: usize = 4;

/// Everything a client needs before it can run its own slideshow. Which
/// photo is up, and when to move on, is not in here: that belongs to the
/// display, which asks for what it wants and keeps its own clock.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Welcome {
  /// Size of the library, so the client can wrap when paging.
  pub total: u32,
  /// The order this library was scanned in. A restart draws a new seed
  /// and so a new order, which makes every position name a different
  /// file; the client compares this against the one it holds and drops
  /// what it has when they disagree.
  pub seed: u64,
  /// Milliseconds per slide, the house default.
  pub interval_ms: u64,
  /// Milliseconds a swipe holds the slideshow.
  pub pause_ms: u64,
}

#[derive(Serialize)]
#[serde(tag = "type")]
pub enum ServerMsg {
  /// Sent once on connect.
  #[serde(rename = "welcome")]
  Welcome(Welcome),
  /// The name of a photo the client asked for. The pixels follow as a
  /// binary message under the same index, so the pair may arrive in
  /// either order and the client keys both by index.
  #[serde(rename = "photo")]
  Photo { index: u32, name: String },
  /// A photo left the library. Every position at or after `index` now
  /// names a different file, so a client drops what it holds and asks
  /// again.
  #[serde(rename = "removed")]
  Removed { index: u32 },
}

/// A message from a client.
#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum ClientMsg {
  /// Send the photo at `index`. A client asks for the photo it is
  /// showing and for the ones it wants ready next.
  #[serde(rename = "want")]
  Want { index: u32 },
  /// Move the photo at `index` out of the library and into the exclude
  /// folder. The client names the photo it is looking at; the server
  /// decides which file that is.
  #[serde(rename = "hide")]
  Hide { index: u32 },
}

pub fn encode(msg: &ServerMsg) -> Message {
  Message::text(serde_json::to_string(msg).unwrap())
}

pub fn welcome(state: Welcome) -> Message {
  encode(&ServerMsg::Welcome(state))
}

pub fn photo(index: u32, name: &str) -> Message {
  encode(&ServerMsg::Photo {
    index,
    name: name.to_string(),
  })
}

pub fn removed(index: u32) -> Message {
  encode(&ServerMsg::Removed { index })
}

/// A photo's bytes with its index in front, ready to send as one frame.
pub fn frame(index: u32, bytes: &[u8]) -> Message {
  let mut payload = Vec::with_capacity(HEADER + bytes.len());
  payload.extend_from_slice(&index.to_le_bytes());
  payload.extend_from_slice(bytes);
  Message::binary(Bytes::from(payload))
}

pub fn parse_client_msg(text: &str) -> Option<ClientMsg> {
  serde_json::from_str::<ClientMsg>(text).ok()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_a_want() {
    assert_eq!(
      parse_client_msg("{\"type\":\"want\",\"index\":7}"),
      Some(ClientMsg::Want { index: 7 })
    );
  }

  #[test]
  fn parses_a_hide() {
    assert_eq!(
      parse_client_msg("{\"type\":\"hide\",\"index\":2}"),
      Some(ClientMsg::Hide { index: 2 })
    );
  }

  #[test]
  fn ignores_unknown_messages() {
    assert_eq!(parse_client_msg("{\"type\":\"step\"}"), None);
    assert_eq!(parse_client_msg("{\"type\":\"sync\"}"), None);
    assert_eq!(parse_client_msg("not json"), None);
  }

  #[test]
  fn welcome_carries_what_the_client_runs_on() {
    let msg = welcome(Welcome {
      total: 40,
      seed: 7,
      interval_ms: 10_000,
      pause_ms: 120_000,
    });
    let text = msg.to_text().unwrap().to_string();
    assert!(text.contains("\"type\":\"welcome\""));
    assert!(text.contains("\"total\":40"));
    assert!(text.contains("\"seed\":7"));
    assert!(text.contains("\"interval_ms\":10000"));
    assert!(text.contains("\"pause_ms\":120000"));
  }

  #[test]
  fn a_photo_names_its_index() {
    let msg = photo(9, "trip/beach.jpg");
    let text = msg.to_text().unwrap().to_string();
    assert!(text.contains("\"type\":\"photo\""));
    assert!(text.contains("\"index\":9"));
    assert!(text.contains("trip/beach.jpg"));
  }

  #[test]
  fn a_removal_names_the_gap() {
    let msg = removed(3);
    let text = msg.to_text().unwrap().to_string();
    assert!(text.contains("\"type\":\"removed\""));
    assert!(text.contains("\"index\":3"));
  }

  #[test]
  fn a_frame_puts_its_index_in_front() {
    let msg = frame(300, &[1, 2, 3]);
    let bytes = msg.into_data();
    assert_eq!(&bytes[..HEADER], &[0x2c, 0x01, 0x00, 0x00]);
    assert_eq!(&bytes[HEADER..], &[1, 2, 3]);
  }
}
