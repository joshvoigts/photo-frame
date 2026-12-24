# Browser client

## Compatibility and delivery

The client has no build step and no JavaScript dependencies. `index.html` contains its stylesheet and loads `exif.js` and `viewer.js` as classic scripts. The code intentionally uses ES5 syntax for older devices such as an iPad 2 running iOS 9.3; newer syntax can prevent the entire file from parsing and leave a blank display.

The scripts share global scope, so `exif.js` is wrapped in an IIFE and exports only `readExif` and `orientationName`. Repository files are served with `no-store`; the generated icon is cached for one hour.

## Display-owned state

The server supplies the listing and settings. The browser keeps the current position, local ordering, slideshow timestamps, full-size image cache, thumbnail cache, and gesture state. Sorting or rearranging one display does not change another display.

The clock uses `performance.now()` when available. Slideshow advance times are derived from `changedAt`, `interval_ms`, and `pausedUntil`, rather than counted down, so sleeping or waking does not cause a burst of missed slides.

Painting is scheduled through `requestAnimationFrame` with a timer fallback. Touch and timer handlers update state and request a paint instead of drawing directly. A single animation value represents the transition between a photo and the wall; browsing, drawing, hit testing, and prefetching derive their state from it.

## Images and gestures

Full-size photos are decoded and scaled to the glass when they arrive, including EXIF orientation and device-pixel ratio. A one-pixel read forces offscreen scaling to finish before the first swipe draw. The cache keeps a small neighborhood around the current photo; the wall keeps visible and nearby thumbnail cells instead.

Prefetch requests the current photo, two behind, and three ahead. Both neighbours are requested regardless of drag direction. The wall uses a separate thumbnail cache and does not decode a full slideshow neighborhood while it is open.

Horizontal drags page photos. Vertical drags show or hide the info plate. A pinch opens or closes the wall, and one finger scrolls or selects a tile. The wall geometry, visible cells, scroll limits, and year navigation are derived from the current listing, query, ordering, and dimensions rather than stored as independent trackers.

## EXIF and metadata

The server supplies orientation-neutral bytes and puts the real orientation in the frame header. `exif.js` reads the remaining metadata from the same bytes without decoding pixels. It bounds-checks offsets and limits IFD walking so malformed metadata removes only the info-plate lines, not the photo.

Text decoding tries strict UTF-8 and falls back to Latin-1. The info plate also understands photo-collect's versioned `UserComment` provenance packet. It shows caption, categories, source, and origin fields; unrelated packet fields remain available in the parsed tag map but are not displayed.

Tile search uses the server's filename and optional database results. EXIF metadata is for the info plate, not tile search.

## Tests

`pnpm test` runs `selftest.html` and `walltest.html` in a headless DOM/canvas harness. The harness executes the actual page scripts, not copies of their rules. Node checks arithmetic and state; the iPad 2 display remains necessary to check old WebKit parsing and rendering behavior. Open `/selftest.html` and `/walltest.html` on the display after changing the covered code.
