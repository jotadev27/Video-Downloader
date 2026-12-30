//! Prepare covers for the screen.

use image::imageops::{self, FilterType};
use image::RgbaImage;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

/// Corner radius of the frames, in logical pixels.
const RADIUS: f32 = 10.0;

/// Fill a frame without stretching and round its corners.
///
/// The corners are part of the picture because not every renderer can clip.
pub fn fit(cover: &RgbaImage, width: f32, height: f32, scale: f32) -> Image {
    let (width, height) = ((width * scale).round() as u32, (height * scale).round() as u32);
    let (source_width, source_height) = cover.dimensions();
    let factor = (width as f32 / source_width as f32).max(height as f32 / source_height as f32);
    // Enlarging a tiny cover only blurs it. Center it on the frame instead.
    let resized = if factor <= 2.0 {
        let size = |length: u32| ((length as f32 * factor).round() as u32).max(1);
        imageops::resize(cover, size(source_width), size(source_height), FilterType::Triangle)
    } else {
        cover.clone()
    };
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let radius = RADIUS * scale;
    let left = (i64::from(resized.width()) - i64::from(width)) / 2;
    let top = (i64::from(resized.height()) - i64::from(height)) / 2;
    for (index, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (index as u32 % width, index as u32 / width);
        let (Ok(from_x), Ok(from_y)) = (u32::try_from(i64::from(x) + left), u32::try_from(i64::from(y) + top)) else {
            continue;
        };
        let Some(color) = resized.get_pixel_checked(from_x, from_y) else { continue };
        let coverage = corner_coverage(x as f32 + 0.5, y as f32 + 0.5, width as f32, height as f32, radius);
        let [r, g, b, a] = color.0;
        *pixel = Rgba8Pixel { r, g, b, a: (f32::from(a) * coverage).round() as u8 };
    }
    Image::from_rgba8(buffer)
}

/// How much of a pixel lies inside a rounded rectangle, from 0 to 1.
fn corner_coverage(x: f32, y: f32, width: f32, height: f32, radius: f32) -> f32 {
    let dx = (radius - x).max(x - (width - radius)).max(0.0);
    let dy = (radius - y).max(y - (height - radius)).max(0.0);
    if dx == 0.0 || dy == 0.0 { 1.0 } else { (radius - dx.hypot(dy) + 0.5).clamp(0.0, 1.0) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn covers_fill_the_frame_with_round_corners() {
        let cover = RgbaImage::from_pixel(1000, 1000, Rgba([10, 20, 30, 255]));
        let image = fit(&cover, 256.0, 144.0, 1.5);
        assert_eq!((image.size().width, image.size().height), (384, 216));
        let pixels = image.to_rgba8().unwrap();
        assert_eq!(pixels.as_slice()[0].a, 0);
        assert_eq!(pixels.as_slice()[384 * 100 + 190], Rgba8Pixel { r: 10, g: 20, b: 30, a: 255 });
    }

    #[test]
    fn tiny_covers_are_centered() {
        let cover = RgbaImage::from_pixel(20, 20, Rgba([1, 2, 3, 255]));
        let pixels = fit(&cover, 256.0, 144.0, 1.0).to_rgba8().unwrap();
        assert_eq!(pixels.as_slice().iter().filter(|pixel| pixel.a == 255).count(), 400);
        assert_eq!(pixels.as_slice()[256 * 72 + 128].a, 255);
    }
}
