//! Timelapse frames: small snapshots of the picture taken while it is
//! painted, stored as JPEG files and replayed as an animation.

use std::fs::File;
use std::io::{BufWriter, Read};
use std::path::{Path, PathBuf};

use image::codecs::gif::{GifEncoder, Repeat};
use image::imageops::FilterType;
use image::{Delay, Frame, RgbaImage};
use zip::ZipArchive;

use crate::{check_buffer, IoError};

/// Folder inside a document archive that holds its timelapse frames.
pub(crate) const ARCHIVE_DIR: &str = "timelapse/";
const FRAME_EXTENSION: &str = "jpg";
/// Upper bound for one stored frame; real ones are a few hundred kilobytes.
const MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;
const MAX_FRAMES: usize = 100_000;

/// File name of the frame at `index`, zero-padded so names sort in order.
pub fn frame_name(index: usize) -> String {
    format!("{index:06}.{FRAME_EXTENSION}")
}

/// The frames in `dir`, in recording order.
pub fn frames_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut frames: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == FRAME_EXTENSION))
        .collect();
    frames.sort();
    frames
}

/// Scales an opaque RGBA8 image down so its longer side is at most
/// `max_side` and writes it as a JPEG.
pub fn write_frame(path: &Path, width: u32, height: u32, rgba: &[u8], max_side: u32) -> Result<(), IoError> {
    check_buffer(width, height, rgba)?;
    let image = RgbaImage::from_raw(width, height, rgba.to_vec()).expect("buffer size was checked");
    let image = fit(image, max_side);
    image::DynamicImage::ImageRgba8(image).into_rgb8().save(path)?;
    Ok(())
}

fn fit(image: RgbaImage, max_side: u32) -> RgbaImage {
    let (width, height) = image.dimensions();
    let longest = width.max(height);
    if longest <= max_side || max_side == 0 {
        return image;
    }
    let scale = |side: u32| (u64::from(side) * u64::from(max_side) / u64::from(longest)).max(1) as u32;
    image::imageops::resize(&image, scale(width), scale(height), FilterType::Triangle)
}

/// Writes `frames` as a looping GIF.
///
/// At most `max_frames` are used, picked evenly from start to end, each
/// scaled to at most `max_side` and shown for `frame_ms` milliseconds; the
/// last one is held longer so the finished picture can be seen.
pub fn export_gif(
    frames: &[PathBuf],
    output: &Path,
    max_side: u32,
    max_frames: usize,
    frame_ms: u32,
) -> Result<(), IoError> {
    if frames.is_empty() || max_frames == 0 {
        return Err(IoError::Corrupt("there are no timelapse frames to export".to_owned()));
    }
    let count = frames.len().min(max_frames);
    // Evenly spaced, always ending on the final frame.
    let picked =
        (0..count).map(|i| if count == 1 { frames.len() - 1 } else { i * (frames.len() - 1) / (count - 1) });

    let mut encoder = GifEncoder::new_with_speed(BufWriter::new(File::create(output)?), 10);
    encoder.set_repeat(Repeat::Infinite)?;
    for (position, index) in picked.enumerate() {
        let image = fit(image::open(&frames[index])?.into_rgba8(), max_side);
        let hold = if position + 1 == count { frame_ms.saturating_mul(15) } else { frame_ms };
        encoder.encode_frame(Frame::from_parts(image, 0, 0, Delay::from_numer_denom_ms(hold, 1)))?;
    }
    Ok(())
}

/// Copies the timelapse frames stored in the document at `document` into
/// `dir`, returning how many there were. The document is untrusted: only
/// plainly named, reasonably sized frames are taken.
pub fn extract_timelapse(document: &Path, dir: &Path) -> Result<usize, IoError> {
    let mut zip = ZipArchive::new(File::open(document)?)?;
    let mut names: Vec<String> =
        zip.file_names().filter(|name| is_frame_entry(name)).map(str::to_owned).collect();
    names.sort();
    names.truncate(MAX_FRAMES);
    if names.is_empty() {
        return Ok(0);
    }
    std::fs::create_dir_all(dir)?;
    for (index, name) in names.iter().enumerate() {
        let mut data = Vec::new();
        zip.by_name(name)?.take(MAX_FRAME_BYTES).read_to_end(&mut data)?;
        // Renumbered on the way out, so the names on disk are always ours.
        std::fs::write(dir.join(frame_name(index)), data)?;
    }
    Ok(names.len())
}

/// Whether an archive entry is `timelapse/<digits>.jpg`, with nothing that
/// could point outside the folder.
fn is_frame_entry(name: &str) -> bool {
    name.strip_prefix(ARCHIVE_DIR)
        .and_then(|file| file.strip_suffix(".jpg"))
        .is_some_and(|stem| !stem.is_empty() && stem.len() <= 12 && stem.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dp-io-timelapse-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn solid(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        color.repeat((width * height) as usize)
    }

    #[test]
    fn frames_are_scaled_down_and_listed_in_order() {
        let dir = temp("frames");
        for index in [2, 0, 1] {
            let pixels = solid(400, 200, [index as u8 * 100, 0, 0, 255]);
            write_frame(&dir.join(frame_name(index)), 400, 200, &pixels, 100).unwrap();
        }
        std::fs::write(dir.join("notes.txt"), "not a frame").unwrap();
        let frames = frames_in(&dir);
        assert_eq!(frames.len(), 3);
        assert!(frames[0].ends_with("000000.jpg") && frames[2].ends_with("000002.jpg"));
        let image = image::open(&frames[2]).unwrap().into_rgb8();
        assert_eq!(image.dimensions(), (100, 50));
        assert!(image.get_pixel(50, 25)[0].abs_diff(200) <= 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn small_frames_are_not_enlarged() {
        let dir = temp("small");
        let path = dir.join(frame_name(0));
        write_frame(&path, 20, 10, &solid(20, 10, [0, 0, 0, 255]), 100).unwrap();
        assert_eq!(image::open(&path).unwrap().into_rgb8().dimensions(), (20, 10));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn gif_picks_evenly_and_ends_on_the_last_frame() {
        let dir = temp("gif");
        // Ten frames going from black to almost white.
        for index in 0..10 {
            let value = index as u8 * 25;
            write_frame(&dir.join(frame_name(index)), 40, 20, &solid(40, 20, [value, value, value, 255]), 40)
                .unwrap();
        }
        let output = dir.join("out.gif");
        export_gif(&frames_in(&dir), &output, 20, 4, 50).unwrap();

        use image::AnimationDecoder;
        let decoder =
            image::codecs::gif::GifDecoder::new(std::io::BufReader::new(File::open(&output).unwrap()));
        let frames = decoder.unwrap().into_frames().collect_frames().unwrap();
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0].buffer().dimensions(), (20, 10));
        assert!(frames[0].buffer().get_pixel(5, 5)[0] < 10, "starts on the first frame");
        assert!(frames[3].buffer().get_pixel(5, 5)[0] > 215, "ends on the last frame");
        // The final frame is held longer than the others.
        let (first, _) = frames[0].delay().numer_denom_ms();
        let (last, _) = frames[3].delay().numer_denom_ms();
        assert!(last > first * 5, "{first} ms then {last} ms");

        assert!(export_gif(&[], &output, 20, 4, 50).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_plain_frame_entries_are_recognized() {
        assert!(is_frame_entry("timelapse/000001.jpg"));
        for name in [
            "timelapse/../evil.jpg",
            "timelapse/a/000001.jpg",
            "timelapse/.jpg",
            "timelapse/000001.png",
            "other/000001.jpg",
            "timelapse/0000000000001.jpg",
        ] {
            assert!(!is_frame_entry(name), "{name}");
        }
    }
}
