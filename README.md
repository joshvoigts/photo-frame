# photo-frame

A slideshow photo viewer for a wall-mounted display. A Rust server reads photos from a drive, renders each one into raw pixels, and pushes the finished frame over a websocket. The browser only ever draws what it is sent into a canvas, so the display device never downloads, decodes or stores the photo library.

## Run

```
cargo run --release -- 0.0.0.0:8124
```

Then open `http://<host>:8124/` on the display and put the browser fullscreen (on iOS, "Add to Home Screen" plus `apple-mobile-web-app-capable` gets you a chrome-free window). Run from the project root: the page files are served out of `client/`.

| variable | default | meaning |
| --- | --- | --- |
| `PHOTO_ROOT` | `photos` | root of the photo tree; subfolders are walked recursively |
| `PHOTO_WIDTH` / `PHOTO_HEIGHT` | `1024` / `768` | size every photo is rendered at |
| `PHOTO_INTERVAL` | `10` | seconds each photo stays up |
| `PHOTO_PAUSE` | `120` | seconds the slideshow holds after a manual swipe |
| `PHOTO_SEED` | `0` | salt for the display order |

The first positional argument is the listen address (default `0.0.0.0:8124`).

## How it works

**Photos render on the server.** The server decodes the photo, applies EXIF orientation, scales it to fit the frame and centres it on black. What goes over the wire is a small header (index, width, height) and then `width * height` RGBA pixels, which the browser drops straight into an `ImageData` and blits. A 1024x768 frame is about 3 MB per slide — fine over wifi, and the reason the frame size is configurable. A retina display wants `PHOTO_WIDTH=2048 PHOTO_HEIGHT=1536`, at four times the traffic.

**The order is deterministic but random.** Each photo's position comes from an FNV-1a hash of its path, salted by `PHOTO_SEED`, instead of a shuffle. The same tree always produces the same order, so paging back and forth always lands on the photo that was showing, and a new photo only inserts itself where its hash lands — every other photo keeps its relative place. Changing the seed reshuffles everything.

**The next frame is ready before it is needed.** After every change the server renders the current photo, then the next, then the previous, one render at a time on a blocking thread. A rendered frame is cached, so the interval expiring is just a pointer move: the pixels are already on the client. The cache holds the photos either side of the current one.

**Swiping holds the slideshow.** A swipe sends `step`, which moves the index and sets a resume time two minutes out. Every further swipe pushes it out again. When it expires the server restarts the interval from zero, so the photo the viewer stopped on still gets its full time on screen. All timing derives from two instants — when the current photo went up, and when the pause ends — so there is no per-client state to keep in sync, and multiple displays stay on the same photo.

**Failures are skipped.** A photo that will not decode is logged and skipped rather than retried on every tick; if the current one is broken the slideshow moves past it.

## Layout

- `src/main.rs` — config, scan, bind, accept loop
- `src/config.rs` — environment settings
- `src/library.rs` — recursive scan and the deterministic order
- `src/frame.rs` — decode, scale, letterbox, serialise a frame
- `src/protocol.rs` — wire messages and the internal command enum
- `src/slideshow.rs` — the single shared slideshow clock
- `src/ws.rs` — HTTP + websocket plumbing and static files
- `client/` — the canvas page

## Notes

- The tree is scanned once at startup; restart to pick up new photos.
- Dotfiles and dotfolders are ignored (thumbnails, resource forks, sync metadata).
- Supported: jpg, jpeg, png, webp, gif.
