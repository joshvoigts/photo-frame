use image::{
  codecs::jpeg::JpegEncoder, imageops::FilterType,
  metadata::Orientation, DynamicImage, ImageDecoder, ImageFormat,
  ImageReader, RgbImage,
};
use jpeg_decoder::{Decoder, PixelFormat};
use std::{
  borrow::Cow,
  fs,
  io::{self, Cursor, Error},
  path::Path,
};
use tokio_tungstenite::tungstenite::Bytes;

/// Bytes before the encoded photo: its index, little endian.
pub const HEADER: usize = 4;

/// Renders one photo into exactly the payload the client draws: the photo
/// index, then a JPEG of the finished frame. The photo is scaled down to
/// fit and centred, so nothing is cropped and the leftover is black.
///
/// The frame is encoded rather than sent as raw pixels because raw RGBA
/// costs four bytes a pixel — 3 MB for a 1024x768 frame, against roughly
/// 150 KB for the same picture as a JPEG — and every display would have to
/// pull the whole of it. The browser's own decoder then does the rest,
/// which on a small, pre-scaled image is far cheaper than shipping it.
///
/// A file that is already the frame is sent as it stands, so a tree
/// prepared ahead of time at the frame size costs a read per slide and
/// nothing else.
pub fn render(
  path: &Path,
  index: u32,
  width: u32,
  height: u32,
  quality: u8,
) -> io::Result<Bytes> {
  let source = fs::read(path).map_err(Error::other)?;
  let jpeg = encode(&source, width, height, quality)?;
  let mut payload = Vec::with_capacity(HEADER + jpeg.len());
  payload.extend_from_slice(&index.to_le_bytes());
  payload.extend_from_slice(&jpeg);
  Ok(Bytes::from(payload))
}

/// What the file holds: the finished frame, or a photo still to render.
enum Source {
  /// A JPEG that is already the frame, so its bytes go out untouched.
  Frame,
  Photo(DynamicImage),
}

/// The JPEG that goes on the wire: the file's own bytes when it is already
/// the frame, otherwise the photo scaled, letterboxed and encoded.
fn encode<'a>(
  source: &'a [u8],
  width: u32,
  height: u32,
  quality: u8,
) -> io::Result<Cow<'a, [u8]>> {
  let photo = match inspect(source, width, height)? {
    Source::Frame => return Ok(Cow::Borrowed(source)),
    Source::Photo(photo) => photo,
  };
  let mut frame = RgbImage::new(width, height);
  blit(&fit(&photo, width, height), &mut frame);
  let mut jpeg = Vec::new();
  JpegEncoder::new_with_quality(&mut jpeg, quality)
    .encode_image(&frame)
    .map_err(Error::other)?;
  Ok(Cow::Owned(jpeg))
}

/// Reads the file's header, and the whole photo only when it has to be
/// rendered.
///
/// A JPEG the size of the frame, with no rotation waiting in its EXIF, is
/// the frame: `fit` would copy it as it stands and `blit` would centre it
/// with no margins, so decoding and re-encoding it would only add a lossy
/// pass. Sending the file's bytes instead is the same picture for less
/// work. The size is checked against the frame rather than assumed, so a
/// tree prepared at some other size still gets rendered, and nothing has
/// to be invalidated when the frame size changes.
fn inspect(
  source: &[u8],
  width: u32,
  height: u32,
) -> io::Result<Source> {
  let reader = ImageReader::new(Cursor::new(source))
    .with_guessed_format()
    .map_err(Error::other)?;
  let jpeg = reader.format() == Some(ImageFormat::Jpeg);
  let mut decoder = reader.into_decoder().map_err(Error::other)?;
  let orientation = decoder.orientation().map_err(Error::other)?;
  if jpeg
    && matches!(orientation, Orientation::NoTransforms)
    && decoder.dimensions() == (width, height)
  {
    return Ok(Source::Frame);
  }
  // A JPEG is decoded straight to the size of the frame: the
  // full-size pixels are never needed, and on a small board the
  // reduced decode is several times cheaper than shrinking them
  // afterwards.
  let mut photo = if jpeg {
    match decode_jpeg(source, width, height)? {
      Some(photo) => photo,
      // Formats the fast path leaves alone (16-bit grey, CMYK)
      // still decode, just the slow way.
      None => {
        DynamicImage::from_decoder(decoder).map_err(Error::other)?
      }
    }
  } else {
    DynamicImage::from_decoder(decoder).map_err(Error::other)?
  };
  // Phone photos keep their rotation in EXIF; without this a portrait
  // shot arrives on its side.
  photo.apply_orientation(orientation);
  Ok(Source::Photo(photo))
}

/// Decodes a JPEG at the smallest scale that still covers the frame,
/// so the full-resolution pixels are never built. Returns `None` for
/// pixel formats this path does not handle.
fn decode_jpeg(
  source: &[u8],
  width: u32,
  height: u32,
) -> io::Result<Option<DynamicImage>> {
  let mut decoder = Decoder::new(Cursor::new(source));
  // `scale` picks 1/8, 1/4, 1/2 or 1 and reports the size it settled
  // on.
  decoder
    .scale(width as u16, height as u16)
    .map_err(Error::other)?;
  let pixels = decoder.decode().map_err(Error::other)?;
  let info = decoder
    .info()
    .ok_or_else(|| Error::other("jpeg has no headers"))?;
  let (w, h) = (u32::from(info.width), u32::from(info.height));
  let photo = match info.pixel_format {
    PixelFormat::RGB24 => {
      RgbImage::from_raw(w, h, pixels).map(DynamicImage::ImageRgb8)
    }
    PixelFormat::L8 => {
      let rgb: Vec<u8> =
        pixels.iter().flat_map(|&grey| [grey; 3]).collect();
      RgbImage::from_raw(w, h, rgb).map(DynamicImage::ImageRgb8)
    }
    _ => return Ok(None),
  };
  photo
    .map(Some)
    .ok_or_else(|| Error::other("jpeg size mismatch"))
}

/// Scales `photo` to the largest size that fits, keeping its shape.
fn fit(photo: &DynamicImage, width: u32, height: u32) -> RgbImage {
  let (source_width, source_height) =
    (photo.width().max(1), photo.height().max(1));
  let scale = (f64::from(width) / f64::from(source_width))
    .min(f64::from(height) / f64::from(source_height));
  let scaled_width = (f64::from(source_width) * scale)
    .round()
    .clamp(1.0, f64::from(width));
  let scaled_height = (f64::from(source_height) * scale)
    .round()
    .clamp(1.0, f64::from(height));
  photo
    .resize_exact(
      scaled_width as u32,
      scaled_height as u32,
      FilterType::Triangle,
    )
    .to_rgb8()
}

/// Copies `scaled` into the middle of `frame`, leaving the margins black.
fn blit(scaled: &RgbImage, frame: &mut RgbImage) {
  let (width, height) = frame.dimensions();
  let (scaled_width, scaled_height) = scaled.dimensions();
  let offset_x = (width - scaled_width) / 2;
  let offset_y = (height - scaled_height) / 2;
  let source = scaled.as_raw();
  let target = frame.as_mut();
  let stride = scaled_width as usize * 3;
  for row in 0..scaled_height as usize {
    let from = row * stride;
    let to =
      ((offset_y + row as u32) * width + offset_x) as usize * 3;
    target[to..to + stride]
      .copy_from_slice(&source[from..from + stride]);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use image::{Rgb, RgbImage};
  use std::path::PathBuf;

  /// A fresh scratch directory, named after the test so parallel tests
  /// cannot collide.
  fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
      "photo-frame-render-{}-{name}",
      std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
  }

  /// A solid photo of the given size, saved under `name`.
  fn photo(
    dir: &Path,
    name: &str,
    width: u32,
    height: u32,
  ) -> PathBuf {
    let mut photo = RgbImage::new(width, height);
    for pixel in photo.pixels_mut() {
      *pixel = Rgb([200, 10, 10]);
    }
    let path = dir.join(name);
    photo.save(&path).unwrap();
    path
  }

  #[test]
  fn encodes_a_letterboxed_frame() {
    let dir = scratch("letterbox");
    let path = photo(&dir, "wide.png", 4, 2);

    let payload = render(&path, 3, 64, 64, 90).unwrap();
    assert_eq!(
      u32::from_le_bytes(payload[0..4].try_into().unwrap()),
      3,
      "header carries the photo index"
    );

    let jpeg = &payload[HEADER..];
    let raw = 64 * 64 * 3;
    assert!(
      jpeg.len() < raw / 4,
      "encoded, not raw pixels: {} vs {raw}",
      jpeg.len()
    );

    // A 4x2 photo in a 64x64 frame keeps its full width and gets black
    // bars above and below.
    let frame = image::load_from_memory(jpeg).unwrap().to_rgb8();
    assert_eq!(frame.dimensions(), (64, 64));
    for y in [0, 63] {
      let bar = frame.get_pixel(32, y).0;
      assert!(
        bar.iter().all(|c| *c < 24),
        "letterbox is black: {bar:?}"
      );
    }
    let middle = frame.get_pixel(32, 32).0;
    assert!(
      middle[0] > 150 && middle[1] < 60 && middle[2] < 60,
      "photo pixels survive: {middle:?}"
    );
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_photo_already_the_frame_is_not_re_encoded() {
    let dir = scratch("asis");
    let path = photo(&dir, "frame.jpg", 32, 32);
    let source = fs::read(&path).unwrap();

    let payload = render(&path, 7, 32, 32, 90).unwrap();
    assert_eq!(
      u32::from_le_bytes(payload[0..4].try_into().unwrap()),
      7
    );
    assert_eq!(
      &payload[HEADER..],
      &source[..],
      "the file's own bytes, decoded and encoded by nobody"
    );

    // The same photo at any other frame size still has work to do.
    let scaled = render(&path, 7, 16, 16, 90).unwrap();
    assert_ne!(&scaled[HEADER..], &source[..]);
    let frame = image::load_from_memory(&scaled[HEADER..]).unwrap();
    assert_eq!((frame.width(), frame.height()), (16, 16));
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn scales_a_large_jpeg_to_the_frame() {
    let dir = scratch("downscale");
    let path = photo(&dir, "big.jpg", 400, 200);

    let payload = render(&path, 5, 64, 64, 90).unwrap();
    assert_eq!(
      u32::from_le_bytes(payload[0..4].try_into().unwrap()),
      5
    );

    // A 400x200 photo fills the 64px width and is letterboxed above
    // and below, so the reduced decode still lands it in the frame.
    let frame = image::load_from_memory(&payload[HEADER..])
      .unwrap()
      .to_rgb8();
    assert_eq!(frame.dimensions(), (64, 64));
    let middle = frame.get_pixel(32, 32).0;
    assert!(
      middle[0] > 150 && middle[1] < 60 && middle[2] < 60,
      "photo pixels survive: {middle:?}"
    );
    fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn only_jpegs_pass_through() {
    let dir = scratch("formats");
    let path = photo(&dir, "frame.png", 32, 32);
    let source = fs::read(&path).unwrap();

    // A PNG at the frame size still has to become a JPEG: the client
    // draws every frame as one.
    let payload = render(&path, 0, 32, 32, 90).unwrap();
    assert_ne!(&payload[HEADER..], &source[..]);
    assert_eq!(&payload[HEADER..HEADER + 2], &[0xff, 0xd8]);
    fs::remove_dir_all(&dir).unwrap();
  }
}
