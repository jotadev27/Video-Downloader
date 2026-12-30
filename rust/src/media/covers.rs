//! Load one small public image without keeping it on disk.

use std::fs;
use std::io::Cursor;
use std::ops::ControlFlow;
use std::path::Path;
use std::time::Duration;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use tokio_util::sync::CancellationToken;

use crate::net::{Headers, WebClient};
use crate::process;
use crate::runtime::{find_tool, hidden_command, network, temporary_folder};

const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_SIDE: u32 = 1024;

/// Decode a bounded still image. The content decides the format.
pub fn decode_image(data: &[u8]) -> Option<RgbaImage> {
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format().ok()?;
    if !matches!(reader.format()?, ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_000);
    limits.max_image_height = Some(16_000);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > 16_000_000 {
        return None;
    }
    let orientation = decoder.orientation().ok();
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(orientation) = orientation {
        image.apply_orientation(orientation);
    }
    if image.width() > MAX_SIDE || image.height() > MAX_SIDE {
        image = image.thumbnail(MAX_SIDE, MAX_SIDE);
    }
    Some(image.into_rgba8())
}

/// Return the first usable cover, or None when the source provides none.
pub fn load_cover(client: &WebClient, links: &[String], referrer: &str) -> Option<RgbaImage> {
    let headers: Headers = vec![
        ("Accept".into(), "image/webp,image/png,image/jpeg;q=0.9".into()),
        ("Referer".into(), referrer.into()),
    ];
    links.iter().find_map(|link| {
        let request = client.read(0, link, &headers, MAX_IMAGE_BYTES);
        let body = network().block_on(async { tokio::time::timeout(Duration::from_secs(8), request).await });
        decode_image(&body.ok()?.ok()?.bytes)
    })
}

/// Use a frame of a finished local video when its page offered no cover.
pub fn frame_from_file(path: &Path) -> Option<RgbaImage> {
    let ffmpeg = find_tool("ffmpeg")?;
    let folder = temporary_folder("videodownloader-frame-").ok()?;
    let output = folder.path().join("frame.jpg");
    // Openings are often black, so try later frames before the first one.
    ["60", "10", "0"].iter().find_map(|position| {
        let mut command = hidden_command(&ffmpeg);
        command.args(["-v", "error", "-y", "-protocol_whitelist", "file,pipe", "-ss", position, "-i"]).arg(path)
            .args(["-frames:v", "1", "-vf", "scale=960:-2"]).arg(&output);
        let finished = process::run(command, "", Some(Duration::from_secs(15)), &CancellationToken::new(),
            |_| ControlFlow::Continue(()));
        finished.ok().filter(|success| *success)?;
        decode_image(&fs::read(&output).ok()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut data = Cursor::new(Vec::new());
        RgbaImage::from_pixel(width, height, image::Rgba([0, 0, 255, 255])).write_to(&mut data, ImageFormat::Png).unwrap();
        data.into_inner()
    }

    #[test]
    fn large_covers_are_reduced() {
        let image = decode_image(&png(1920, 1080)).unwrap();
        assert_eq!(image.dimensions(), (1024, 576));
    }

    #[test]
    fn other_content_is_refused() {
        for data in [&b""[..], b"<html>Blocked</html>", b"<svg xmlns='http://www.w3.org/2000/svg'/>", b"GIF89a...."] {
            assert!(decode_image(data).is_none());
        }
    }
}
