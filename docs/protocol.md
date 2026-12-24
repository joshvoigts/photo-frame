# Wire protocol

The WebSocket endpoint is `/ws`. Text messages are JSON objects with a `type` field. Binary messages contain one photo response.

## Photo responses

A binary photo response starts with a six-byte header:

| Offset | Type | Meaning |
| --- | --- | --- |
| 0 | `u32`, little endian | Photo id |
| 4 | `u16`, little endian | EXIF orientation, 1 through 8 |
| 6 | bytes | Orientation-neutral JPEG, PNG, or GIF data |

The header lets the browser render consistently even when its canvas implementation ignores EXIF. The server changes the in-band orientation tag to 1 on the wire copy; it does not change the keeper on disk.

## Server messages

| Type | Payload | Purpose |
| --- | --- | --- |
| `welcome` | `seed`, `interval_ms`, `pause_ms`, `thumbs`, `photos` | Initial settings and the complete id/name listing |
| `occasions` | `photos` | Optional capture and occasion metadata snapshot |
| `removed` | `id` | A photo left the library |
| `thumb` | `id` | A missing thumbnail now exists |
| `rotated` | `id`, `orientation` | A persistent rotation completed |
| `rotate_error` | `id`, `message` | The requesting display's rotation failed |
| `search` | `q`, `ids`, `generation` | Complete result for a search request |

Listing entries use short keys: `i` for id and `n` for name. Occasion entries use `i`, `t`, `o`, and `l` for id, capture timestamp, occasion id, and label. Optional occasion fields are omitted when unavailable.

## Client messages

| Type | Payload | Purpose |
| --- | --- | --- |
| `want` | `id` | Request a full-size photo |
| `hide` | `id` | Move the photo out of the display library |
| `rotate` | `id` | Apply a counterclockwise EXIF quarter-turn |
| `search` | `q`, `generation` | Search names and optional captions |

Ids, not positions, identify photos on the wire. A hide changes later positions but does not change the ids of surviving photos. Each display may keep its own order.

The seed identifies the scan's default order, but it is not a complete library version: adding a photo can renumber later ids even with a pinned seed. On reconnect the browser also checks that known ids still have the same names. It keeps the current photo's place when the library identity is unchanged, but clears the full-size, metadata, and thumbnail caches and re-asks for photos because edits may have happened offline.

Search generations let the browser discard late answers. A thumbnail announcement clears a previous missing-copy retry latch; it does not itself fetch the image.
