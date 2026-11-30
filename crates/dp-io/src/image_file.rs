use std::path::Path;

use crate::{check_buffer, IoError};

/// A decoded image, ready to become a layer.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportedImage {
    pub width: u32,
    pub height: u32,
    /// RGBA8 with premultiplied alpha.
    pub pixels: Vec<u8>,
}

/// Writes straight-alpha RGBA8 pixels (row-major, top to bottom) as a PNG.
pub fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), IoError> {
    check_buffer(width, height, rgba)?;
    image::save_buffer(path, rgba, width, height, image::ExtendedColorType::Rgba8)?;
    Ok(())
}

/// Writes an opaque flattened image as PNG or JPEG, chosen by extension.
pub fn export_image(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), IoError> {
    check_buffer(width, height, rgba)?;
    let extension = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("png") => write_png(path, width, height, rgba),
        Some("jpg" | "jpeg") => {
            // JPEG has no alpha channel.
            let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
            image::save_buffer(path, &rgb, width, height, image::ExtendedColorType::Rgb8)?;
            Ok(())
        }
        _ => Err(IoError::UnsupportedExtension { supported: ".png, .jpg" }),
    }
}

/// Decodes a PNG or JPEG. Images with a side above `max_side` are refused
/// before their pixels are decoded.
pub fn import_image(path: &Path, max_side: u32) -> Result<ImportedImage, IoError> {
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let (width, height) = reader.into_dimensions()?;
    if width == 0 || height == 0 || width > max_side || height > max_side {
        return Err(IoError::TooLarge { width, height, max: max_side });
    }
    let mut pixels = image::ImageReader::open(path)?.with_guessed_format()?.decode()?.into_rgba8().into_raw();
    premultiply(&mut pixels);
    Ok(ImportedImage { width, height, pixels })
}

/// Largest side of an image accepted as a brush texture.
const MAX_TEXTURE_SOURCE_SIDE: u32 = 8192;

/// What an image is turned into a brush texture for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrayUse {
    /// The shape of a brush tip: the image is fitted whole, keeping its
    /// proportions, and what is drawn in it becomes what paints. In an image
    /// with transparency that is whatever is opaque; otherwise, whatever is
    /// dark, as with ink on white paper.
    Tip,
    /// A repeating paper pattern: the image is stretched to a square and
    /// its light parts are where paint takes.
    Paper,
}

/// Reads an image as a `side` × `side` greyscale brush texture.
pub fn import_gray(path: &Path, side: u32, used_as: GrayUse) -> Result<Vec<u8>, IoError> {
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let (width, height) = reader.into_dimensions()?;
    let max = MAX_TEXTURE_SOURCE_SIDE;
    if width == 0 || height == 0 || width > max || height > max {
        return Err(IoError::TooLarge { width, height, max });
    }
    let rgba = image::ImageReader::open(path)?.with_guessed_format()?.decode()?.into_rgba8();
    let luma = |p: &image::Rgba<u8>| {
        ((u32::from(p[0]) * 299 + u32::from(p[1]) * 587 + u32::from(p[2]) * 114 + 500) / 1000) as u8
    };
    let has_alpha = rgba.pixels().any(|p| p[3] < 255);
    let gray = image::GrayImage::from_fn(width, height, |x, y| {
        let p = rgba.get_pixel(x, y);
        image::Luma([match used_as {
            GrayUse::Tip if has_alpha => p[3],
            GrayUse::Tip => 255 - luma(p),
            GrayUse::Paper => luma(p),
        }])
    });
    let filter = image::imageops::FilterType::CatmullRom;
    match used_as {
        GrayUse::Paper => Ok(image::imageops::resize(&gray, side, side, filter).into_raw()),
        GrayUse::Tip => {
            // Fitted inside the square, centred, with nothing around it.
            let scale = f64::from(side) / f64::from(width.max(height));
            let fit = |length: u32| ((f64::from(length) * scale).round() as u32).clamp(1, side);
            let (w, h) = (fit(width), fit(height));
            let small = image::imageops::resize(&gray, w, h, filter);
            let mut square = image::GrayImage::new(side, side);
            image::imageops::replace(
                &mut square,
                &small,
                i64::from((side - w) / 2),
                i64::from((side - h) / 2),
            );
            Ok(square.into_raw())
        }
    }
}

fn premultiply(rgba: &mut [u8]) {
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        if alpha < 255 {
            for channel in &mut pixel[..3] {
                // Rounded division by 255.
                *channel = ((u32::from(*channel) * alpha + 127) / 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("dp-io-{}-{name}", std::process::id()))
    }

    #[test]
    fn png_round_trip_premultiplies() {
        let path = temp("round.png");
        let straight = [255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 200, 100, 50, 51];
        write_png(&path, 2, 2, &straight).unwrap();
        let image = import_image(&path, 4096).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!((image.width, image.height), (2, 2));
        assert_eq!(image.pixels, [255, 0, 0, 255, 0, 128, 0, 128, 0, 0, 0, 0, 40, 20, 10, 51]);
    }

    #[test]
    fn jpeg_export_is_readable() {
        let path = temp("flat.jpg");
        let gray = [128u8, 128, 128, 255].repeat(16 * 16);
        export_image(&path, 16, 16, &gray).unwrap();
        let image = import_image(&path, 4096).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!((image.width, image.height), (16, 16));
        assert!(image.pixels.chunks_exact(4).all(|p| p[0].abs_diff(128) <= 2 && p[3] == 255));
    }

    #[test]
    fn rejects_wrong_buffer_size_and_extension() {
        let err = write_png(Path::new("unused.png"), 2, 2, &[0; 15]).unwrap_err();
        assert!(matches!(err, IoError::BufferSize { expected: 16, actual: 15, .. }));
        let err = export_image(Path::new("unused.bmp"), 1, 1, &[0; 4]).unwrap_err();
        assert!(matches!(err, IoError::UnsupportedExtension { .. }));
    }

    #[test]
    fn oversized_images_are_refused() {
        let path = temp("big.png");
        write_png(&path, 8, 2, &[0; 64]).unwrap();
        let err = import_image(&path, 4).unwrap_err();
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(err, IoError::TooLarge { width: 8, height: 2, max: 4 }));
    }
    #[test]
    fn images_become_brush_textures() {
        let dir = std::env::temp_dir().join(format!("drawpaint-gray-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Ink on white paper, twice as wide as tall: a black left half.
        let ink = dir.join("ink.png");
        let pixels: Vec<u8> = (0..40 * 20)
            .flat_map(|i| if i % 40 < 20 { [0, 0, 0, 255] } else { [255, 255, 255, 255] })
            .collect();
        write_png(&ink, 40, 20, &pixels).unwrap();
        let tip = import_gray(&ink, 64, GrayUse::Tip).unwrap();
        assert_eq!(tip.len(), 64 * 64);
        let at = |image: &[u8], x: usize, y: usize| image[y * 64 + x];
        // Fitted to the width, so it fills the middle rows only.
        assert_eq!((at(&tip, 10, 32), at(&tip, 54, 32), at(&tip, 10, 5), at(&tip, 10, 60)), (255, 0, 0, 0));
        // As paper it is stretched, and light is where paint takes.
        let paper = import_gray(&ink, 64, GrayUse::Paper).unwrap();
        assert_eq!((at(&paper, 10, 5), at(&paper, 54, 60)), (0, 255));

        // With transparency, what is opaque paints, whatever its colour.
        let cutout = dir.join("cutout.png");
        let pixels: Vec<u8> = (0..20 * 20)
            .flat_map(|i| if i % 20 < 10 { [255, 255, 255, 255] } else { [0, 0, 0, 0] })
            .collect();
        write_png(&cutout, 20, 20, &pixels).unwrap();
        let tip = import_gray(&cutout, 64, GrayUse::Tip).unwrap();
        assert_eq!((at(&tip, 10, 32), at(&tip, 54, 32)), (255, 0));

        assert!(import_gray(&dir.join("missing.png"), 64, GrayUse::Tip).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
