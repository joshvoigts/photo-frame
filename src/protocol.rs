use futures_channel::mpsc::UnboundedSender;
use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::{protocol::Message, Bytes};

/// Everything a client needs to draw the right photo. It rides on both
/// the welcome and every later update, so a client never has to infer
/// where the slideshow is.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct SlideState {
  /// Position in the deterministic photo order.
  pub index: u32,
  /// Size of the library, so the client can wrap when paging.
  pub total: u32,
  /// Milliseconds per slide.
  pub interval_ms: u64,
  /// True while a manual swipe holds the slideshow.
  pub paused: bool,
  /// Path of the current photo relative to the photo root, for the
  /// on-screen debug overlay. Empty when the library holds nothing.
  pub name: String,
}

#[derive(Serialize)]
#[serde(tag = "type")]
pub enum ServerMsg {
  /// Sent once on connect, carrying the same state as every update.
  #[serde(rename = "welcome")]
  Welcome { state: SlideState },
  #[serde(rename = "state")]
  State { state: SlideState },
}

/// A message from a client.
#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum ClientMsg {
  /// A swipe: move `delta` photos and hold the slideshow.
  #[serde(rename = "step")]
  Step { delta: i32 },
  /// Re-send the current photo, after a reconnect or a dropped frame.
  #[serde(rename = "sync")]
  Sync,
  /// Move the current photo out of the slideshow and into the hidden
  /// folder. The server decides which file that is; the client only knows
  /// the position it is looking at.
  #[serde(rename = "hide")]
  Hide,
}

/// Work flowing from connection tasks into the slideshow task.
pub enum Command {
  Join(UnboundedSender<Message>),
  Step(i32),
  /// Move the photo on screen into the hidden folder.
  Hide,
  /// A client lost its frame; reply on this channel only.
  Sync(UnboundedSender<Message>),
  /// A rendered frame came back from a blocking render task. The epoch is
  /// the library generation it started in, so a frame rendered before a
  /// photo was hidden is dropped rather than cached at a position that
  /// now names a different photo.
  Prepared(u64, usize, Bytes),
  /// A photo could not be decoded and should be skipped.
  Failed(u64, usize),
}

pub fn encode(msg: &ServerMsg) -> Message {
  Message::text(serde_json::to_string(msg).unwrap())
}

pub fn welcome(state: SlideState) -> Message {
  encode(&ServerMsg::Welcome { state })
}

pub fn state(state: SlideState) -> Message {
  encode(&ServerMsg::State { state })
}

pub fn parse_client_msg(text: &str) -> Option<ClientMsg> {
  serde_json::from_str::<ClientMsg>(text).ok()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn parses_a_swipe() {
    assert_eq!(
      parse_client_msg("{\"type\":\"step\",\"delta\":-1}"),
      Some(ClientMsg::Step { delta: -1 })
    );
  }

  #[test]
  fn parses_a_sync_request() {
    assert_eq!(
      parse_client_msg("{\"type\":\"sync\"}"),
      Some(ClientMsg::Sync)
    );
  }

  #[test]
  fn parses_a_hide() {
    assert_eq!(
      parse_client_msg("{\"type\":\"hide\"}"),
      Some(ClientMsg::Hide)
    );
  }

  #[test]
  fn ignores_unknown_messages() {
    assert_eq!(parse_client_msg("{\"type\":\"pause\"}"), None);
    assert_eq!(parse_client_msg("not json"), None);
  }

  #[test]
  fn state_carries_what_the_client_draws() {
    let msg = state(SlideState {
      index: 4,
      total: 40,
      interval_ms: 10_000,
      paused: true,
      name: "trip/beach.jpg".to_string(),
    });
    let text = msg.to_text().unwrap().to_string();
    assert!(text.contains("\"type\":\"state\""));
    assert!(text.contains("\"index\":4"));
    assert!(text.contains("\"total\":40"));
    assert!(text.contains("\"paused\":true"));
    assert!(text.contains("\"name\":\"trip/beach.jpg\""));
  }

  #[test]
  fn welcome_is_its_own_tag() {
    let msg = welcome(SlideState {
      index: 0,
      total: 1,
      interval_ms: 1,
      paused: false,
      name: "a.jpg".to_string(),
    });
    let text = msg.to_text().unwrap().to_string();
    assert!(text.contains("\"type\":\"welcome\""));
  }
}
