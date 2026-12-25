# photo-frame

![photo-frame slideshow viewer](docs/photo-frame.jpeg)

`photo-frame` is a slideshow viewer for a wall-mounted display. A Rust server scans a photo library and serves a browser-based viewer over HTTP and WebSocket. Each browser keeps its own slideshow, photo cache, and tile view; the client has no build step or JavaScript dependencies.

## Quick start

```sh
mkdir -p library/final
# Add JPEG, PNG, or GIF photos to library/final.
cargo run --release
```

Open `http://127.0.0.1:8124/` on the display. The `final/` directory must exist before the server starts. The browser client is embedded in the binary at build time, so a built or installed binary can run from any directory; only the photo library path is relative to the working directory when `PHOTO_LIBRARY` is unset.

To install the binary from a checkout:

```sh
cargo install --path .
```

To use an existing library:

```sh
PHOTO_LIBRARY=/path/to/library cargo run --release
```

To serve other devices on a trusted network:

```sh
PHOTO_ADDR=0.0.0.0:8124 cargo run --release
```

You can also pass the address as the first argument, for example `cargo run --release -- 0.0.0.0:8124`; the argument takes precedence over `PHOTO_ADDR`. The server uses plain HTTP without authentication, so do not expose it to an untrusted network.

## Add to an iPad home screen

Open the frame's address in Safari on the iPad. When connecting over the network, use the host computer's local IP address; `127.0.0.1` refers to the iPad itself.

1. Tap **Share** in Safari.
2. Choose **Add to Home Screen**.
3. Confirm the name **Photo Frame**, or enter another name, and tap **Add**.

The home-screen icon comes from the server's generated `/icon.png`. Opening it launches the viewer full screen without Safari's browser controls.

## Configuration

Settings are read at startup.

| Variable | Default | Meaning |
| --- | --- | --- |
| `PHOTO_ADDR` | `127.0.0.1:8124` | Address to listen on. |
| `PHOTO_LIBRARY` | `library` | Parent directory containing `final/`, `exclude/`, and `thumbs/`. |
| `PHOTO_INTERVAL` | `10` | Seconds each photo stays up; values below 1 are clamped to 1. |
| `PHOTO_PAUSE` | `120` | Seconds the slideshow pauses after a manual swipe. |
| `PHOTO_SEED` | Random each run | Salt for the default display order; set it to reproduce an order. |
| `PHOTO_COLLECT_DB` | Unset | Optional [photo-collect](https://github.com/joshvoigts/photo-collect) SQLite manifest, opened read-only for captions and occasion metadata. |
| `PHOTO_DEBUG` | Unset | Print frequent diagnostic messages when set to a non-empty value other than `0`. |

The retired variables `PHOTO_ROOT`, `PHOTO_EXCLUDE`, `PHOTO_THUMBS`, and `PHOTO_HIDDEN` cause startup to fail rather than being silently ignored.

## Library layout

```text
library/
  final/    photos shown by the frame; subfolders are scanned recursively
  exclude/  destination for photos hidden from the display
  thumbs/   optional small JPEG cache for the tile view
```

Supported input extensions are `.jpg`, `.jpeg`, `.png`, and `.gif`. Dotfiles and dotfolders are skipped. The library is scanned once at startup, so restart after adding or moving photos externally.

The server creates `exclude/` and tries to create `thumbs/`; missing thumbnails are generated in the background when possible. [`photo-collect`](https://github.com/joshvoigts/photo-collect) can generate the same cache. The `/thumbs/` route only serves thumbnails for photos currently in `final/`.

Tapping a photo reveals rotate and hide controls. Hide moves the photo into `exclude/` and removes it from the display. Rotate changes EXIF orientation without re-encoding the keeper’s pixels; rotation supports JPEG and PNG, but not GIF.

The arrow keys page through photos, `R` rotates, `I` shows photo details, and `Esc` opens or closes the tile view. A pinch also opens the tile view on touch displays. The tile view supports filename search, sorting, and—when `PHOTO_COLLECT_DB` is configured—caption search and occasion sorting.

## Use with [photo-collect](https://github.com/joshvoigts/photo-collect)

Set [`photo-collect`](https://github.com/joshvoigts/photo-collect)’s `[paths].library` and this project’s `PHOTO_LIBRARY` to the same directory. Their default `final/`, `exclude/`, and `thumbs/` folders then agree: a hide in the frame is reconciled by the next `photo-collect ingest`.

For caption search and occasion sorting, set `PHOTO_COLLECT_DB` to [photo-collect](https://github.com/joshvoigts/photo-collect)’s manifest path, normally `$XDG_STATE_HOME/photo-collect/db.sqlite3`.

## Service

`example/photo-frame.service` is an example systemd user unit. Edit its checkout and library paths before installing it. The unit's working directory only matters for a relative `PHOTO_LIBRARY` default; the client files are embedded in the binary.

## Design notes

[Architecture](docs/architecture.md) covers server state, library edits, thumbnails, and metadata. [The wire protocol](docs/protocol.md) describes ids, messages, and photo frames. [The browser client](docs/client.md) covers compatibility, display-owned state, rendering, and EXIF handling.

## Tests

```sh
cargo test
pnpm test
```

`cargo test` covers the Rust server. `pnpm test` runs the browser page tests headlessly in Node; the pages themselves need no dependencies or build step. Browser test pages are also available at `/selftest.html` and `/walltest.html` while the server is running.
