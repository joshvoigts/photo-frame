use image::{
  imageops::FilterType, DynamicImage, ImageDecoder, ImageReader,
  RgbaImage,
};
use std::{
  io::{self, Error},
  path::Path,
};
use tokio_tungstenite::tungstenite::Bytes;

/// Bytes before the pixels: index, width, height, little endian.
pub const HEADER: usize = 8;

/// Renders one photo into exactly the payload the client draws: a small
/// header, then `width * height` RGBA pixels. The photo is scaled down to
/// fit and centred, so nothing is cropped and the leftover is black.
pub fn render(
  path: &Path,
  index: u32,
  width: u32,
  height: u32,
) -> io::Result<Bytes> {
  let photo = load(path)?;
  let scaled = fit(&photo, width, height);
  let mut pixels = vec![0u8; width as usize * height as usize * 4];
  for pixel in pixels.chunks_exact_mut(4) {
    pixel[3] = 255;
  }
  blit(&scaled, width, height, &mut pixels);
  let mut payload = Vec::with_capacity(HEADER + pixels.len());
  payload.extend_from_slice(&index.to_le_bytes());
  payload.extend_from_slice(&(width as u16).to_le_bytes());
  payload.extend_from_slice(&(height as u16).to_le_bytes());
  payload.extend_from_slice(&pixels);
  Ok(Bytes::from(payload))
}

fn load(path: &Path) -> io::Result<DynamicImage> {
  let reader = ImageReader::open(path)
    .map_err(Error::other)?
    .with_guessed_format()
    .map_err(Error::other)?;
  let mut decoder = reader.into_decoder().map_err(Error::other)?;
  let orientation = decoder.orientation().map_err(Error::other)?;
  let mut photo =
    DynamicImage::from_decoder(decoder).map_err(Error::other)?;
  // Phone photos keep their rotation in EXIF; without this a portrait
  // shot arrives on its side.
  photo.apply_orientation(orientation);
  Ok(photo)
}

/// Scales `photo` to the largest size that fits, keeping its shape.
fn fit(photo: &DynamicImage, width: u32, height: u32) -> RgbaImage {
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
    .to_rgba8()
}

/// Copies `scaled` into the middle of the frame, leaving the margins as
/// they were (black, opaque).
fn blit(
  scaled: &RgbaImage,
  width: u32,
  height: u32,
  pixels: &mut [u8],
) {
  let (scaled_width, scaled_height) = scaled.dimensions();
  let offset_x = (width - scaled_width) / 2;
  let offset_y = (height - scaled_height) / 2;
  let source = scaled.as_raw();
  let stride = scaled_width as usize * 4;
  for row in 0..scaled_height as usize {
    let from = row * stride;
    let to =
      ((offset_y + row as u32) * width + offset_x) as usize * 4;
    pixels[to..to + stride]
      .copy_from_slice(&source[from..from + stride]);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use image::{Rgb, RgbImage};
  use std::fs;

  #[test]
  fn letterboxes_without_cropping() {
    let dir = std::env::temp_dir()
      .join(format!("photo-frame-render-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("wide.png");
    let mut photo = RgbImage::new(4, 2);
    for pixel in photo.pixels_mut() {
      *pixel = Rgb([200, 10, 10]);
    }
    photo.save(&path).unwrap();

    let payload = render(&path, 3, 4, 4).unwrap();
    assert_eq!(payload.len(), HEADER + 4 * 4 * 4);
    assert_eq!(
      u32::from_le_bytes(payload[0..4].try_into().unwrap()),
      3,
      "header carries the photo index"
    );
    assert_eq!(
      u16::from_le_bytes(payload[4..6].try_into().unwrap()),
      4
    );

    let pixel = |x: usize, y: usize| {
      let at = HEADER + (y * 4 + x) * 4;
      [
        payload[at],
        payload[at + 1],
        payload[at + 2],
        payload[at + 3],
      ]
    };
    // A 4x2 photo in a 4x4 frame keeps its full width and gets one black
    // row above and one below.
    assert_eq!(pixel(0, 0), [0, 0, 0, 255]);
    assert_eq!(pixel(3, 3), [0, 0, 0, 255]);
    let middle = pixel(1, 1);
    assert!(middle[0] > 150, "photo pixels survive the scaling");
    assert_eq!(middle[3], 255, "frames are opaque");
    fs::remove_dir_all(&dir).unwrap();
  }
}
