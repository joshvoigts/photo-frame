use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::{protocol::Message, Bytes};

/// Photo id (u32 LE), orientation (u16 LE), then file bytes.
pub const HEADER: usize = 6;

/// A library listing entry.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Entry {
  #[serde(rename = "i")]
  pub id: u32,
  #[serde(rename = "n")]
  pub name: String,
}

/// Capture and occasion metadata for one photo.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct OccasionEntry {
  #[serde(rename = "i")]
  pub id: u32,
  #[serde(rename = "t", skip_serializing_if = "Option::is_none")]
  pub taken_at: Option<String>,
  #[serde(rename = "o", skip_serializing_if = "Option::is_none")]
  pub occasion_id: Option<String>,
  #[serde(rename = "l", skip_serializing_if = "Option::is_none")]
  pub label: Option<String>,
}

/// Initial settings and listing for a display.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Welcome {
  /// Default order seed; reconnects also check listing names.
  pub seed: u64,
  pub interval_ms: u64,
  pub pause_ms: u64,
  pub thumbs: bool,
  pub photos: Vec<Entry>,
}

#[derive(Serialize)]
#[serde(tag = "type")]
pub enum ServerMsg {
  #[serde(rename = "welcome")]
  Welcome(Welcome),
  #[serde(rename = "removed")]
  Removed { id: u32 },
  #[serde(rename = "search")]
  Search {
    q: String,
    ids: Vec<u32>,
    generation: u64,
  },
  #[serde(rename = "occasions")]
  Occasions { photos: Vec<OccasionEntry> },
  #[serde(rename = "thumb")]
  Thumb { id: u32 },
  #[serde(rename = "rotated")]
  Rotated { id: u32, orientation: u16 },
  #[serde(rename = "rotate_error")]
  RotateError { id: u32, message: String },
}

/// A message from a client.
#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum ClientMsg {
  #[serde(rename = "want")]
  Want { id: u32 },
  #[serde(rename = "hide")]
  Hide { id: u32 },
  #[serde(rename = "rotate")]
  Rotate { id: u32 },
  #[serde(rename = "search")]
  Search { q: String, generation: u64 },
}

pub fn encode(msg: &ServerMsg) -> Message {
  Message::text(serde_json::to_string(msg).unwrap())
}

pub fn welcome(state: Welcome) -> Message {
  encode(&ServerMsg::Welcome(state))
}

pub fn removed(id: u32) -> Message {
  encode(&ServerMsg::Removed { id })
}

pub fn search(q: String, ids: Vec<u32>, generation: u64) -> Message {
  encode(&ServerMsg::Search { q, ids, generation })
}

pub fn occasions(photos: Vec<OccasionEntry>) -> Message {
  encode(&ServerMsg::Occasions { photos })
}

pub fn thumb(id: u32) -> Message {
  encode(&ServerMsg::Thumb { id })
}

pub fn rotated(id: u32, orientation: u16) -> Message {
  encode(&ServerMsg::Rotated { id, orientation })
}

pub fn rotate_error(id: u32, message: String) -> Message {
  encode(&ServerMsg::RotateError { id, message })
}

pub fn frame(id: u32, orientation: u16, bytes: &[u8]) -> Message {
  let mut payload = Vec::with_capacity(HEADER + bytes.len());
  payload.extend_from_slice(&id.to_le_bytes());
  payload.extend_from_slice(&orientation.to_le_bytes());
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
      parse_client_msg("{\"type\":\"want\",\"id\":7}"),
      Some(ClientMsg::Want { id: 7 })
    );
  }

  #[test]
  fn parses_a_hide() {
    assert_eq!(
      parse_client_msg("{\"type\":\"hide\",\"id\":2}"),
      Some(ClientMsg::Hide { id: 2 })
    );
  }

  #[test]
  fn parses_a_rotate() {
    assert_eq!(
      parse_client_msg("{\"type\":\"rotate\",\"id\":2}"),
      Some(ClientMsg::Rotate { id: 2 })
    );
  }

  #[test]
  fn parses_a_search_and_echoes_its_request() {
    assert_eq!(
      parse_client_msg(
        "{\"type\":\"search\",\"q\":\"sand dusk\",\"generation\":7}"
      ),
      Some(ClientMsg::Search {
        q: "sand dusk".into(),
        generation: 7
      })
    );
    let text = search("sand dusk".into(), vec![4, 9], 7)
      .to_text()
      .unwrap()
      .to_string();
    assert!(text.contains("\"type\":\"search\""));
    assert!(text.contains("\"q\":\"sand dusk\""));
    assert!(text.contains("\"ids\":[4,9]"));
    assert!(text.contains("\"generation\":7"));
  }

  #[test]
  fn a_position_is_not_an_id() {
    assert_eq!(
      parse_client_msg("{\"type\":\"want\",\"index\":7}"),
      None
    );
    assert_eq!(parse_client_msg("{\"type\":\"hide\"}"), None);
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
      seed: 7,
      interval_ms: 10_000,
      pause_ms: 120_000,
      thumbs: true,
      photos: vec![
        Entry {
          id: 0,
          name: "trip/beach.jpg".into(),
        },
        Entry {
          id: 1,
          name: "party/2019-07-04.jpg".into(),
        },
      ],
    });
    let text = msg.to_text().unwrap().to_string();
    assert!(text.contains("\"type\":\"welcome\""));
    assert!(text.contains("\"seed\":7"));
    assert!(text.contains("\"interval_ms\":10000"));
    assert!(text.contains("\"pause_ms\":120000"));
    assert!(text.contains("\"thumbs\":true"));
    assert!(
      text.contains(
        "\"photos\":[{\"i\":0,\"n\":\"trip/beach.jpg\"},{\"i\":1,\"n\":\
         \"party/2019-07-04.jpg\"}]"
      ),
      "{text}"
    );
  }

  #[test]
  fn an_unnamed_occasion_has_no_group_fields_on_the_wire() {
    let text = occasions(vec![OccasionEntry {
      id: 4,
      taken_at: Some("20240102-010000".into()),
      occasion_id: None,
      label: None,
    }])
    .to_text()
    .unwrap()
    .to_string();
    assert!(text.contains("\"type\":\"occasions\""), "{text}");
    assert!(text.contains("\"i\":4"), "{text}");
    assert!(text.contains("\"t\":\"20240102-010000\""), "{text}");
    assert!(!text.contains("\"o\":"), "{text}");
    assert!(!text.contains("\"l\":"), "{text}");
  }

  #[test]
  fn a_removal_names_the_photo_that_went() {
    let msg = removed(3);
    let text = msg.to_text().unwrap().to_string();
    assert!(text.contains("\"type\":\"removed\""));
    assert!(text.contains("\"id\":3"));
  }

  #[test]
  fn a_frame_puts_its_id_and_orientation_in_front() {
    let msg = frame(300, 6, &[1, 2, 3]);
    let bytes = msg.into_data();
    assert_eq!(
      &bytes[..HEADER],
      &[0x2c, 0x01, 0x00, 0x00, 0x06, 0x00]
    );
    assert_eq!(&bytes[HEADER..], &[1, 2, 3]);
  }

  #[test]
  fn a_rotation_names_the_new_orientation() {
    let msg = rotated(3, 8);
    let text = msg.to_text().unwrap().to_string();
    assert!(text.contains("\"type\":\"rotated\""));
    assert!(text.contains("\"id\":3"));
    assert!(text.contains("\"orientation\":8"));
  }
}
