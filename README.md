# photo-frame

A slideshow photo viewer for a wall-mounted display. A Rust server reads photos from a drive, renders each one into raw pixels, and pushes the finished frame over a websocket. The browser only ever draws what it is sent into a canvas, so the display device never downloads, decodes or stores the photo library.

## Run

```
cargo run --release
```

Then open `http://<host>:8124/` on the display and put the browser fullscreen — see [Fullscreen on the display](#fullscreen-on-the-display). Run from the project root: the page files are served out of `client/`.

| variable | default | meaning |
| --- | --- | --- |
| `PHOTO_ADDR` | `127.0.0.1:8124` | `host:port` to listen on; see below |
| `PHOTO_ROOT` | `photos` | root of the photo tree; subfolders are walked recursively |
| `PHOTO_HIDDEN` | `.hidden` inside `PHOTO_ROOT` | where the hide button moves photos; a relative value is inside the root |
| `PHOTO_WIDTH` / `PHOTO_HEIGHT` | `1024` / `768` | size every photo is rendered at |
| `PHOTO_QUALITY` | `92` | JPEG quality of the frame, 1-100 |
| `PHOTO_INTERVAL` | `10` | seconds each photo stays up |
| `PHOTO_PAUSE` | `120` | seconds the slideshow holds after a manual swipe |
| `PHOTO_SEED` | drawn each run | salt for the display order; set it to pin the order |

Bind `0.0.0.0:8124` to serve other devices on the network — on loopback only the machine itself can open the page. The address can be given two ways: as the first positional argument, or as `PHOTO_ADDR`. The argument wins when both are present.

`PHOTO_ADDR` exists because a service manager usually cannot pass arguments. A systemd unit names an executable and carries no command line, so a deployed server that only read `argv` would sit on loopback and look healthy while nothing could reach it.

## Fullscreen on the display

The page has no fullscreen button because iOS has nothing for one to call: Safari on iOS exposes no Fullscreen API before iOS 12, and from iOS 12 only for `<video>`. An iPad 2 on iOS 9.3 therefore cannot be put fullscreen from the page at all. The route is the home screen:

1. Open `http://<host>:8124/` in Safari.
2. Share ▸ Add to Home Screen.
3. Launch it from that icon. `apple-mobile-web-app-capable` makes it open as a standalone window — no address bar, no toolbars — and it stays that way on every launch.

The status bar is the only chrome left. `apple-mobile-web-app-status-bar-style` is `black` in `index.html`: an opaque 20px bar with a white clock, which reads as part of the frame. `black-translucent` instead runs the photo underneath a transparent bar — true full bleed, at the cost of a clock over a bright sky.

Two more things belong to the setup, not the page. Settings ▸ Display & Brightness ▸ Auto-Lock ▸ Never, or the display sleeps mid-slide (`navigator.wakeLock` is iOS 16.4 and later). And Settings ▸ Accessibility ▸ Guided Access pins the iPad to the page once it is up: triple-click the Home button to lock it, again to leave. That is what stops a wall display wandering off into another app.

On a desktop or a Linux kiosk none of this applies: launch the browser with `--kiosk` (Chromium) or `--start-fullscreen` (Firefox) and it never draws chrome in the first place.

## As a service

`example/photo-frame.service` is an example systemd *user* unit. Build a release binary, then:

```
mkdir -p ~/.config/systemd/user
cp example/photo-frame.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now photo-frame
loginctl enable-linger "$USER"
```

The unit sets `WorkingDirectory` to the checkout root, because the page files are read from `client/` relative to the working directory — run the binary from somewhere else and it serves 404s. `PHOTO_ROOT` defaults to `photos` inside that directory; set it in the unit to point at the real drive. `loginctl enable-linger` is what keeps a user service running with nobody logged in, which is the normal state for a wall display. Logs go to the journal: `journalctl --user -u photo-frame -f`.

### Deploying with rcargo

`rcargo.toml` in the repo root deploys the same service from your own machine: `rcargo deploy` syncs the checkout to the display's host, builds it there, installs the binary to `~/.cargo/bin`, writes and starts the unit, and enables linger. `[release.env]` in that file becomes the unit's `Environment=` lines, which is where `PHOTO_ADDR` and `PHOTO_ROOT` belong. Set `host` in both profiles to whatever you type after `ssh`.

Two differences from the example unit are worth knowing. `ExecStart` points at `~/.cargo/bin/photo-frame` rather than `target/release/`, and it carries no arguments, which is why `PHOTO_ADDR` has to say `0.0.0.0:8124` — without it the deployed server binds loopback. The generated unit also overwrites `~/.config/systemd/user/photo-frame.service`, so pick one of the two routes rather than alternating.

Stick to a port at or above 1024. A user service runs as your ordinary account, and Linux refuses an unprivileged bind below 1024, so `0.0.0.0:81` fails at startup with `Permission denied`.

## How it works

**Photos render on the server.** The server decodes the photo, applies EXIF orientation, scales it to fit the frame, centres it on black, and encodes the result as a JPEG. What goes over the wire is the photo's index and then that JPEG, which the browser hands to an `Image` and blits with `drawImage` — the page never touches pixels itself. Raw pixels would be four bytes each, 3 MB a slide at 1024x768; the same frame as a JPEG is roughly 100-200 KB for a typical photo, which is why a retina display can afford `PHOTO_WIDTH=2048 PHOTO_HEIGHT=1536` too.

**A photo that is already the frame is sent as it stands.** If a file is a JPEG at exactly the frame size with no EXIF rotation left in it, there is nothing to do: scaling it would be a copy, the letterbox would be empty, and re-encoding it would only lose detail. The server reads the header, sees the size already matches, and sends the file's bytes untouched — no decode, no encode, one read per slide. So the tree can be prepared ahead of time with any tool at `PHOTO_WIDTH` x `PHOTO_HEIGHT`, black bars baked in, and the server then does no image work at all. Prepared at any other size it renders as usual: the check is against the current frame size, so there is no cache to go stale when `PHOTO_WIDTH` changes.

**Why JPEG and not gzip.** The frame is photographic, so deflate finds almost nothing to remove — a few percent on raw pixels, and it would also need a decompressor the display may not have. JPEG drops the high-frequency detail the eye cannot see and gets 15-30x smaller, and the browser decodes it natively, off the main thread, on an image a twentieth of the size. The cost is a second lossy pass on an already-scaled frame, which at quality 92 is invisible at normal viewing distance.

**The order is random once, then fixed.** Each photo's position comes from an FNV-1a hash of its path, salted by a seed, instead of a shuffle. The seed is drawn at startup and printed with the photo count, so every run of the server starts on a different photo; within a run the order never moves, so paging back and forth always lands on the photo that was showing, and a new photo only inserts itself where its hash lands — every other photo keeps its relative place. Set `PHOTO_SEED` to the printed seed to get that order back, or to any other number to reshuffle.

**The next frame is ready before it is needed.** After every change the server renders the current photo, then the next, then the previous, one render at a time on a blocking thread. A rendered frame is cached, so the interval expiring is just a pointer move: the pixels are already on the client. The cache holds the photos either side of the current one.

**Swiping holds the slideshow.** A swipe sends `step`, which moves the index and sets a resume time two minutes out. Every further swipe pushes it out again. When it expires the server restarts the interval from zero, so the photo the viewer stopped on still gets its full time on screen. All timing derives from two instants — when the current photo went up, and when the pause ends — so there is no per-client state to keep in sync, and multiple displays stay on the same photo.

**Hiding moves a file, not a slide.** The faint × in the top-right corner asks before it does anything. Confirmed, the server renames the photo into `PHOTO_HIDDEN`, keeping its path relative to the root so `trip/IMG_0001.jpg` and `party/IMG_0001.jpg` stay apart, and numbering a name that is already there rather than overwriting it. The photo leaves the in-memory order, the slideshow carries on with the one after it, and every display drops its frame cache, because positions after the gap now name different files. Nothing is deleted: move the file back and restart to see it again. The default folder is a dotfolder inside the root precisely because the scan ignores dotfolders, so a hidden photo cannot walk back in; a custom folder inside the root is skipped by the scan too. Any display that can reach the port can hide a photo — the frame has no other security than the network it is on.

**With `photo-collect`.** If the frame shows the `final/` folder that `photo-collect` writes, set `PHOTO_HIDDEN` (as an absolute path) to that tool's `exclude/` folder. `photo-collect` reconciles by file name across `final`, `review` and `exclude`, so a JPEG in `exclude/` is read as the human exclusion it already documents: the row becomes `excluded` while the model's `keep` decision stays on record, and an excluded row is never placed again. Left in the default `.hidden` inside `final/`, the move looks instead like a placed output that has gone missing, so the next `ingest` re-creates the photo in `final/` and `photo-collect check` exits non-zero — nothing is lost, but the hide does not stick. Don't hide while an `ingest` is already running: a run that has passed its audit can put the JPEG back.

**Idle means idle.** With no display connected the slideshow holds its photo: no ticking, no decoding, no encoding, and the first frame is not even rendered until someone joins. A display that connects starts a fresh interval on the photo that was already showing, so it gets the full time rather than catching the tail of an interval that ran while nobody was there.

**Failures are skipped.** A photo that will not decode is logged and skipped rather than retried on every tick; if the current one is broken the slideshow moves past it.

**A slideshow that stops goes blank.** The display tells a live server from a dead one by the fact that it keeps talking: a state message arrives at least once every interval. If a whole interval plus ten minutes (`BLACKOUT` in `client/viewer.js`) pass without one — server gone, wifi down, slideshow task wedged — the screen goes blank instead of holding the last photo, because a photo that never changes looks exactly like a slideshow that is still running. Recovery is automatic: the reconnect loop never stops trying, and the first message back lifts the blank. The hold after a swipe is exempt, since that is the one time the server goes quiet on purpose and blanking it would hide the photo somebody asked to look at — which also means a server that dies mid-hold is not noticed until the hold would have ended.

**The empty screen says why.** A grey word on black is the only diagnostic a wall display has, so each reason for having nothing to draw gets its own: `Connecting…` when no socket will open (check the network, and that the server is running), `No photos` when the library scanned empty (check `PHOTO_ROOT`), and `No answer…` when the socket stayed open but nothing came through it — that one is the slideshow itself being stuck.

**A key or a triple tap brings up the filename.** Press `I` with a keyboard attached, or triple-tap the photo on a touch-only display, and a plate in the bottom-left corner names the file on the glass — its path relative to `PHOTO_ROOT` — along with its position in the order and whether a swipe or a blackout is holding it. The same gesture puts it away, and the plate also takes itself down after a minute, so an accidental triple tap cannot leave it on the wall. Taps page nothing, so the triple tap costs no other interaction; the taps must land within 700ms of each other. The name rides on every `state` message, so it is the server's answer rather than the page's guess, and it is the quickest way to tell a photo that looks wrong from a photo that is the wrong one. The plate is real HTML rather than canvas text, so the name can be dragged across and copied with a mouse. The overlay is off by default, so the frame shows nothing but the photo.

## Layout

- `src/main.rs` — config, scan, bind, accept loop
- `src/config.rs` — environment settings
- `src/library.rs` — recursive scan and the hashed display order
- `src/frame.rs` — decode, scale, letterbox, encode a frame
- `src/protocol.rs` — wire messages and the internal command enum
- `src/slideshow.rs` — the single shared slideshow clock
- `src/ws.rs` — HTTP + websocket plumbing and static files
- `client/` — the canvas page: black, then the photo, then `drawOverlays()` for anything else you want on top
- `example/photo-frame.service` — example systemd user unit

## Notes

- The tree is scanned once at startup; restart to pick up new photos.
- Dotfiles and dotfolders are ignored (thumbnails, resource forks, sync metadata).
- Supported: jpg, jpeg, png, webp, gif.
- `PHOTO_QUALITY` only applies to photos the server has to encode. A JPEG already at the frame size is sent untouched, so prepare those at whatever quality you are happy to have on the wire.
