use serde::{Deserialize, Serialize};
use tokio_tungstenite::tungstenite::{protocol::Message, Bytes};

/// Bytes before a photo's own bytes: its id and EXIF orientation, both
/// little endian. The orientation lets the client render correctly even on
/// a browser whose canvas ignores the tag. Frames can arrive out of order,
/// so the client reads both values off the front rather than assuming.
pub const HEADER: usize = 6;

/// One photo in the welcome's listing: its number and its name.
///
/// The keys are one letter because this list is as long as the library and
/// every connection is handed it: `{i, n}` instead of `{id, name}` is a
/// third less to send and to parse on an old browser, and each field has
/// exactly one meaning, so nothing is lost by the shorthand.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Entry {
  #[serde(rename = "i")]
  pub id: u32,
  #[serde(rename = "n")]
  pub name: String,
}

/// One photo's capture and occasion metadata for the occasion wall.
///
/// The short keys keep this snapshot small when a library has thousands of
/// photos. `occasion_id` and `label` are both present only for a named
/// occasion with a usable capture date; other photos arrive as ordinary photos.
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

/// Everything a client needs before it can run its own slideshow. Which
/// photo is up, and when to move on, is not in here: that belongs to the
/// display, which asks for what it wants and keeps its own clock.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct Welcome {
  /// The order this library was scanned in. A restart draws a new seed
  /// and so a new order, which makes every number name a different file;
  /// a display compares this against the one it holds and drops what it
  /// has when they disagree.
  ///
  /// It is not the whole tell, and this comment used to claim it was.
  /// Numbers are handed out by position at scan, so a tree that gained a
  /// photo renumbers every number after the insertion while a pinned
  /// `PHOTO_SEED` leaves the seed identical — same seed, different photos.
  /// The listing's names are the second tell: a display checks that every
  /// number it already knows still names the file it knew. That check has
  /// to be per number rather than one hash over the listing, because a
  /// hide changes the listing too, and a reconnect after a hide somewhere
  /// else is worth keeping the held bitmaps for.
  pub seed: u64,
  /// Milliseconds per slide, the house default.
  pub interval_ms: u64,
  /// Milliseconds a manual swipe holds the slideshow.
  pub pause_ms: u64,
  /// Whether `/thumbs/<path>` will answer, so a display only asks for the
  /// small copies when there are small copies to ask for. A wall scrolled
  /// into a library with no `thumbs/` beside it has nothing to draw, and 404s
  /// on an old browser are a wall that stays black and a console nobody reads.
  pub thumbs: bool,
  /// The whole library, numbered and named, in display order. Its length
  /// is the size of the library — there is no separate count to keep in
  /// step with it.
  ///
  /// Sent once per connection: the alternative is a display learning names
  /// one photo at a time, which is fine for a plate that names the photo on
  /// the glass and useless for a wall of the library or a sort by name. It is
  /// also what lets each display keep its own order — the server offers one
  /// and every reader arranges it, so rearranging a wall on a phone does not
  /// move the photo on the wall in the hallway.
  pub photos: Vec<Entry>,
}

#[derive(Serialize)]
#[serde(tag = "type")]
pub enum ServerMsg {
  /// Sent once on connect.
  #[serde(rename = "welcome")]
  Welcome(Welcome),
  /// A photo left the library. Every *position* at or after the gap now
  /// names a different file, which is exactly why this names the photo and
  /// not the hole: a display holding its own order looks the number up in
  /// its own list and drops that one entry.
  #[serde(rename = "removed")]
  Removed { id: u32 },
  /// The complete answer to a tile-view keyword search. `q` and `generation`
  /// identify the request so a slower response cannot replace a newer one.
  #[serde(rename = "search")]
  Search {
    q: String,
    ids: Vec<u32>,
    generation: u64,
  },
  /// A read-only snapshot for the occasion-aware wall. It is sent after the
  /// welcome when `PHOTO_COLLECT_DB` is configured; without it the client
  /// keeps occasion sorting unavailable.
  #[serde(rename = "occasions")]
  Occasions { photos: Vec<OccasionEntry> },
  /// A small copy now exists that did not a moment ago.
  ///
  /// Only the frame's own generator sends this, and it is the reason that
  /// generator can work at its own pace. A tile that asked for a copy and got
  /// a 404 has already written that off — asking again on every repaint is a
  /// display hammering a server for a file it has been told does not exist —
  /// so without this a wall opened over a library that is still being
  /// thumbnails would stay half empty until the page was reloaded. One id per
  /// copy lets the display forget its refusal and ask once more, which turns a
  /// backlog into the thing filling in underneath you as you look at it.
  #[serde(rename = "thumb")]
  Thumb { id: u32 },
  /// A persistent EXIF rotation completed. Every display must refresh this
  /// photo's full-size bitmap and small copy.
  #[serde(rename = "rotated")]
  Rotated { id: u32, orientation: u16 },
  /// A rotate request could not be completed. This goes only to the display
  /// that asked; the final photo was not changed.
  #[serde(rename = "rotate_error")]
  RotateError { id: u32, message: String },
}

/// A message from a client.
#[derive(Deserialize, Debug, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum ClientMsg {
  /// Send the photo with this id. A client asks for the photo it is
  /// showing and for the ones it wants ready next.
  #[serde(rename = "want")]
  Want { id: u32 },
  /// Move the photo with this id out of the library and into the exclude
  /// folder. The client names the photo it is looking at; the server
  /// decides which file that is.
  #[serde(rename = "hide")]
  Hide { id: u32 },
  /// Rotate the displayed photo 90 degrees counterclockwise by composing a new
  /// EXIF orientation. Pixels are not decoded or re-encoded.
  #[serde(rename = "rotate")]
  Rotate { id: u32 },
  /// Find photos whose names or database captions contain every word in
  /// `q`. The client supplies a generation to order concurrent requests.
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

/// A completed keyword search, tagged with the request that produced it.
pub fn search(q: String, ids: Vec<u32>, generation: u64) -> Message {
  encode(&ServerMsg::Search { q, ids, generation })
}

/// A capture/occasion snapshot for a newly connected display.
pub fn occasions(photos: Vec<OccasionEntry>) -> Message {
  encode(&ServerMsg::Occasions { photos })
}

/// A small copy landed. See [`ServerMsg::Thumb`].
pub fn thumb(id: u32) -> Message {
  encode(&ServerMsg::Thumb { id })
}

/// Tell every display that a persistent rotation completed.
pub fn rotated(id: u32, orientation: u16) -> Message {
  encode(&ServerMsg::Rotated { id, orientation })
}

/// Tell the requesting display why a rotation was refused.
pub fn rotate_error(id: u32, message: String) -> Message {
  encode(&ServerMsg::RotateError { id, message })
}

/// A photo's bytes with its id and EXIF orientation in front, ready to send
/// as one frame.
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

  /// The wire speaks ids, and an old page still saying `index` must be
  /// refused rather than answered with whichever photo happens to sit at
  /// that number — a missing field is None here, so the message is dropped.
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
    // The listing is the count, so there is no second number to drift.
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
