# photo-frame

A slideshow photo viewer for a wall-mounted display. A Rust server reads photos from a drive and hands them out; each browser keeps its own slideshow, asking for the photo it is showing and the ones it wants next. The display scales and draws what it is sent, so the server never touches a pixel.

## Run

```
cargo run --release
```

Then open `http://<host>:8124/` on the display and put the browser fullscreen — see [Fullscreen on the display](#fullscreen-on-the-display). Run from the project root: the page files are served out of `client/`.

| variable | default | meaning |
| --- | --- | --- |
| `PHOTO_ADDR` | `127.0.0.1:8124` | `host:port` to listen on; see below |
| `PHOTO_ROOT` | `photos` | root of the photo tree; subfolders are walked recursively |
| `PHOTO_EXCLUDE` | `.hidden` inside `PHOTO_ROOT` | where the hide button moves photos; a relative value is inside the root, and it has to sit on the same filesystem as the root — see below |
| `PHOTO_INTERVAL` | `10` | seconds each photo stays up |
| `PHOTO_PAUSE` | `120` | seconds the slideshow holds after a manual swipe |
| `PHOTO_SEED` | drawn each run | salt for the display order; set it to pin the order |

`PHOTO_INTERVAL` and `PHOTO_PAUSE` are the house defaults a display starts from; they ride on the welcome message and the page keeps its own copy from there.

This folder used to be `PHOTO_HIDDEN`. That name is now ignored, and a server started with it prints a warning naming both, so an old line in a deployed unit shows up in the journal instead of quietly moving photos somewhere else.

Bind `0.0.0.0:8124` to serve other devices on the network — on loopback only the machine itself can open the page. The address can be given two ways: as the first positional argument, or as `PHOTO_ADDR`. The argument wins when both are present.

`PHOTO_ADDR` exists because a service manager usually cannot pass arguments. A systemd unit names an executable and carries no command line, so a deployed server that only read `argv` would sit on loopback and look healthy while nothing could reach it.

## Fullscreen on the display

The page has no fullscreen button because iOS has nothing for one to call: Safari on iOS exposes no Fullscreen API before iOS 12, and from iOS 12 only for `<video>`. An iPad 2 on iOS 9.3 therefore cannot be put fullscreen from the page at all. The route is the home screen:

1. Open `http://<host>:8124/` in Safari.
2. Share ▸ Add to Home Screen.
3. Launch it from that icon. `apple-mobile-web-app-capable` makes it open as a standalone window — no address bar, no toolbars — and it stays that way on every launch.

The tile itself is drawn by the server and served at `/icon.png` (`src/icon.rs`): a framed print on a dark wall. A page that declares no icon of its own is given a screenshot instead — iOS photographs the landscape page, drops it into a square tile and fills what is left with white, which is the white band under a small photo. The colours and the picture are constants at the top of `src/icon.rs`; change them and rebuild. iOS keeps the old tile until the app is removed from the home screen and added again.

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

**The server is a catalog.** It knows the order of the photos and where each file lives, and it answers one question: *send me the bytes at index N*. It decodes nothing, scales nothing and keeps no clock. What goes over the wire is the photo's index and then the file's own bytes, which the browser hands to an `Image` and blits with `drawImage`.

That split is what makes swiping feel instant. Rendering used to be the reason for a central task — one decode at a time, shared by every display — so a fast swiper queued up behind everyone else and hit a wall where photos stopped advancing. Serving a photo is a file read, so there is nothing left to serialize.

**Each display runs its own slideshow.** The page keeps its own place in the order, its own interval and its own cache, and moves itself on when its clock says so. Two displays on the wall can therefore be on different photos, and one being swiped does not drag the other along. The trade is that they no longer stay in step; if that is ever wanted back it is a broadcast, but nothing on the server tracks where anyone is, so it would mean adding that back.

**The order is random once, then fixed.** Each photo's position comes from an FNV-1a hash of its path, salted by a seed, instead of a shuffle. The seed is drawn at startup and printed with the photo count, so every run of the server starts on a different photo; within a run the order never moves, so paging back and forth always lands on the photo that was showing, and a new photo only inserts itself where its hash lands — every other photo keeps its relative place. Set `PHOTO_SEED` to the printed seed to get that order back, or to any other number to reshuffle.

**The display scales the photo.** `drawSlide()` fills the canvas black, then draws a photo at the largest size that fits, centred, and shifted sideways by however far the glass is being pulled. Nothing is letterboxed on the way here, so a portrait shot fills a portrait screen instead of arriving with bars baked in at some other aspect ratio. The browser's own decoder does the decode.

**The scaling happens once, when the bytes land.** A photo is scaled down to the glass into a canvas the size of the display, and that canvas is what is held and blitted. Doing it at arrival rather than at first draw matters because a swipe is the first time the next photo is ever drawn: a full-resolution source has to be decoded and resampled on the main thread at that instant, which is a pause right before the new photo comes into view. It matters again on every frame after, because a swipe blits two photos per frame and a full-resolution source means two resamples of megapixels apiece, sixty times a second. At display size each blit is a copy.

Scaling alone does not deliver any of that, because `drawImage` into a canvas that is not on screen is *queued*, not done. The decode and the resample are still outstanding when the scale returns, and the browser charges them to whichever paint first draws the result — on the glass this was measured on, a hundred and sixty to two hundred milliseconds, landing on the first frame of a swipe with the finger already down. So `scaleFor()` reads one pixel back after scaling, which forces the work to happen there and now. The cost moves from the swipe to the arrival, where the glass is at rest and nothing is waiting.

The cache holds nothing else. A photo is never stored as the `Image` it arrived as and scaled later, however tempting that looks: it leaves a hole where a swipe can pull in something that is not yet a canvas, and the first blit of that decodes on the main thread mid-move. Scaling at arrival costs a frame when a photo happens to land mid-swipe, but it costs it on a photo the glass is not pulling — the window below already holds both neighbours.

The cost is that the file's size is now the transfer cost. Holding a photo costs four bytes a pixel, but at the size it is *shown* rather than the size it arrived: a 12MP original is a few megabytes on the wire, around 48MB decoded, and a few megabytes once it is scaled to the glass. The frame holds seven of them rather than the five it asks for, because `trim` keeps three either side of the photo on the glass and the ones just paged past stay until they are three back. Photos are still sized during ingestion rather than on the way out, since a smaller file is a faster transfer, but the display is no longer the thing that runs out of memory.

**The next photos are ready before they are needed.** A display asks for the photo it is showing, the one before it and the three after it, and re-asks whenever something is missing. The window does not move with the glass: everything in it is held before a swipe starts, so a finger pulls a photo that is already decoded and in memory rather than one still on the wire. Three ahead rather than two because a want costs a disk read, a transfer, a decode and a scale — most of a swipe cycle on its own — and at two the photo two slides ahead is not on the wire until the glass is one slide from it. That is enough margin for a pause and not enough for a fast run. A photo that will not decode is asked for once and then left alone, so a corrupt file cannot turn into a read every half second.

**Swiping pulls the photo, the clock cuts to it.** A drag moves the photo with the finger from the first few pixels, and the glass holds two photos at once while it moves: the one leaving and the one arriving, across a gap two per cent of the screen wide. Let go past a third of the way, or flick fast enough, and the photo eases the rest of the way over in a quarter of a second or so, matched to the speed the finger left off; let go short of that and it springs back to where it came from. The pull hangs off one number — how far the photo on the glass is pulled from where it belongs — which is the finger's travel while a finger is down, an eased travel while a photo is landing, and zero in every moment between. The clock's own advance does not travel: there is no finger to pull from and nothing to hand over to, so it names the next photo and the glass swaps when the bytes are there, holding the photo it already has until then rather than going black.

**Swiping holds this display's slideshow.** A swipe that commits moves the index and sets a hold two minutes out; every further swipe pushes it out again. When it expires the interval restarts from zero, so the photo the viewer stopped on still gets its full time on screen. All timing derives from two instants — when the current photo went up, and when the hold ends — read from a monotonic clock, so there is no countdown to drift and a wall-clock correction cannot stall the slideshow. A device that slept for an hour reads the clock once and lands where the clock says, rather than racing through six hundred slides one at a time.

**Hiding moves a file, not a slide.** The faint × in the top-right corner asks before it does anything. Confirmed, the display names the photo it is looking at, the server renames it into `PHOTO_EXCLUDE`, keeping its path relative to the root so `trip/IMG_0001.jpg` and `party/IMG_0001.jpg` stay apart, and numbering a name that is already there rather than overwriting it. Every display is told which index went, drops what it holds and asks again — positions after the gap now name different files, so nothing held can be trusted. Nothing is deleted: move the file back and restart to see it again. The default folder is a dotfolder inside the root precisely because the scan ignores dotfolders, so a hidden photo cannot walk back in; a custom folder inside the root is skipped by the scan too. A hide that cannot happen — the usual reason is `PHOTO_EXCLUDE` on a different filesystem from the root, since the move is a rename and a rename does not cross a mount point — leaves the photo exactly where it was and prints why to the log, and the display is told nothing, because nothing changed: a × that looks dead is the journal to read. Any display that can reach the port can hide a photo — the frame has no other security than the network it is on.

**With `photo-collect`.** If the frame shows the `final/` folder that `photo-collect` writes, set `PHOTO_EXCLUDE` to that tool's `exclude/` folder — an absolute path, on the same filesystem as `PHOTO_ROOT`, so the rename can reach it. The hide is then the same gesture as dragging a JPEG there, and both tools read it that way: `photo-collect` claims a file by name, and a name no row claims is opened and matched by the `sha=` in its own packet, so a JPEG that arrived in `exclude/` under a numbered name is still read as the human exclusion it documents. The row becomes `excluded` while the model's `keep` decision stays on record, and an excluded row is never placed again — though it is still owed its JPEG, so a later `ingest` writes the file back into `exclude/` if that one goes missing. Left in the default `.hidden` inside `final/`, the move is invisible to that listing, which reads one level and `.jpg` files only, so the row looks instead like a placed output that has gone missing: the next `ingest` re-creates the photo in `final/` and leaves the copy where the frame put it, and `rebuild --dry-run` reports the row as missing. Nothing is lost, but the hide does not stick. Don't hide while an `ingest` is already running: the folders are read once, at the front, and a run that has passed that read can put the JPEG back.

**Idle means idle.** With no display connected nothing is read and nothing is sent. A display that connects starts its own interval from zero, so it gets the full time rather than catching the tail of one that ran while nobody was there.

**A slideshow that stops goes blank.** The display asks for what it needs and notices when the answer never comes: half a minute without the photo on screen and the glass says `No answer…` rather than holding a photo that will never change. The clock keeps turning either way, so a server that comes back is picked up on the next slide. A socket that closes is handled separately — the page reconnects on its own and keeps its place, because the page never reloaded.

**The empty screen says why.** A grey word on black is the only diagnostic a wall display has, so each reason for having nothing to draw gets its own: `Connecting…` when no socket will open (check the network, and that the server is running), `No photos` when the library scanned empty (check `PHOTO_ROOT`), and `No answer…` when the socket stayed open but the photos stopped coming — that one is the server itself being stuck.

**A swipe or a key brings up the plate.** Swipe up on the photo, or press `I` with a keyboard attached, and a plate in the bottom-left corner names the file on the glass — its path relative to `PHOTO_ROOT` — along with its position in the order and whether a swipe or a stall is holding it, and below that what the file says about itself: a caption when it carries one, then everything about how it was taken. Swipe down puts it away, and the plate also takes itself down after a minute, so a stray swipe cannot leave it on the wall. Paging is the primary activity and the gestures are weighted towards it: a drag locks to whichever axis leads first, and the horizontal one pulls the photo with the finger, while a vertical drag has to clear 60px *and* out-lead the horizontal by 1.5× before it means anything. A swipe that drifts upwards still pages, and one that is genuinely ambiguous does nothing rather than guessing. The name rides beside each photo rather than inside it, so the frame stays a bare index and a JPEG. The plate is real HTML rather than canvas text, so the name can be dragged across and copied with a mouse. The overlay is off by default, so the frame shows nothing but the photo.

**The EXIF is read on the glass.** The server sends a photo's own bytes and looks at none of them, which leaves the only copy of its EXIF block in the display's hands — so `client/exif.js` reads it out of the same bytes the decoder is handed, and nothing is asked of the server twice. It walks the JPEG's APP1 segment, the TIFF header behind it, and the three IFDs in there: the image, the camera's own settings, and the GPS. What it shows is a description first when the file carries one, then make and model, lens, the moment the photo was taken, orientation, pixel size, shutter, aperture, focal length and its 35 mm equivalent, ISO, exposure compensation, program, flash, metering, light source, exposure and white balance modes, position and altitude, and software, artist and copyright. Only tags the file actually carries are shown, so a phone photo is a handful of lines and a DSLR original is most of them. Every offset is read straight off the file, so the reader is bounds-checked throughout and cannot throw: a malformed block costs the plate its extra lines rather than the photo on the glass. JPEG only — the other three formats carry no EXIF. Text tags are decoded as UTF-8 with a Latin-1 fallback, because EXIF names a type ASCII and means whichever charset the writer had: a caption with an accent otherwise reads as `cafÃ©`, and a firmware that really did write Windows-1252 into `Make` needs the fallback rather than a repair.

**A `photo-collect` packet is read too.** A stamped JPEG carries its provenance in `UserComment`: Exif's eight-byte charset prefix — UTF-8 or UTF-16LE, which is why both are decoded — and then `key=value` lines. Three of them earn a place on the plate. `alt` is the caption, labelled **Caption** rather than a second **Description**: `photo-collect` writes the same sentence into `ImageDescription` for every other tool's sake, so the two are one line, and become two only when a file's tags and its own packet disagree — which is a finding, not a duplicate. `ans`, the model's probabilities, becomes **Categories**: every question at or above 0.5, strongest first, with `blur` and `sensitive` left out because they say why a photo is weak rather than what it is of. That 0.5 is `photo-collect`'s own `[model] category_min` default, and a viewer that never sees the config can do no better — move the setting and the plate is a little more or a little less generous than `photo-collect stats`. Nothing else about the categories is looked up in a table, so a question added to `photo-collect` next month shows up here without this file changing. `fmt`, `w` and `h` become **Source**, the format and the pixels *before* any resize, deliberately a different pair from the **Pixels** line above it on a resized keeper. `src` becomes **From**, and appears only when `[output] identity` is `plain` — a library that was told not to carry paths shows nothing. The rest stays unread on purpose: `sha`, `phash`, `size` and `mtime` exist so an ingest can key its cache and a `rebuild` can re-create a database from folders, and a wall cannot read hex. A `pc=` the reader does not know is refused rather than parsed over, because guessing at a payload whose keys may have moved is how a perceptual hash ends up printed under the label "Caption".

**The plate's reader is tested where it runs.** `client/selftest.html` asserts on `readExif` over fixtures assembled byte by byte in the page — IFD0, an Exif sub-IFD reached through `0x8769`, and a `UserComment` with its charset prefix in front — and it is a page rather than a test file because `exif.js` runs in exactly one place. The browser that matters is an iPad 2 on iOS 9.3 with no module loader, no npm and no `TextDecoder`; assertions that pass in a desktop browser prove nothing about how an old WebKit reads a charset or walks a multi-kilobyte value. Open it on the display as well as on a laptop: `http://<host>:8124/selftest.html`.

## Layout

- `src/main.rs` — config, scan, bind, accept loop
- `src/config.rs` — environment settings
- `src/library.rs` — recursive scan and the hashed display order
- `src/gallery.rs` — the catalog, the hide, and the sockets to tell
- `src/protocol.rs` — wire messages
- `src/ws.rs` — HTTP + websocket plumbing, static files, and answering a want
- `src/icon.rs` — the home-screen icon, drawn and encoded as PNG
- `client/` — the canvas page: its own clock, its own cache, black first and then the photo
- `client/exif.js` — the EXIF block, read off the bytes a photo arrived as
- `client/selftest.html` — that reader's tests, run in the browser that loads it
- `example/photo-frame.service` — example systemd user unit

## Notes

- The tree is scanned once at startup; restart to pick up new photos.
- Dotfiles and dotfolders are ignored (thumbnails, resource forks, sync metadata).
- Supported: jpg, jpeg, png, webp, gif — whatever the browser can decode, since the server no longer looks at the bytes.
- Photos are sent as they are. Size and quality are decided during ingestion, not here.
- `client/` is plain ES5 with no build step and no dependencies: what the server serves is what is in the repo, so a change is on the glass after a reload. ES5 is not nostalgia — the display is an iPad 2 on iOS 9.3.
- After changing `client/exif.js`, open `http://<host>:8124/selftest.html` on the display and on a laptop. It is the only test that reader has, and the only one that runs on the browser it is written for.
- A page is served only if `static_route` in `src/ws.rs` names it, so a new file in `client/` is a 404 until it does. A test asserts every route names a file that exists, so the reverse mistake fails in `cargo test` instead of on the wall.
