//! The native document format: a ZIP archive holding `manifest.json`, one
//! raw premultiplied RGBA8 blob per layer, and a flattened `merged.png`
//! preview that other tools can read.

use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;

use dp_core::{Document, Layer, LayerId};
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::{check_buffer, IoError};

pub const DOCUMENT_EXTENSION: &str = "dpaint";

const FORMAT_NAME: &str = "drawpaint";
/// Version 2 added the `alpha_lock` and `clip` layer properties and more
/// blend modes; version 3 added layer folders (`kind` and `parent`) and the
/// thumbnail; version 4 added layer masks (`has_mask`, `mask_enabled` and
/// the `masks` folder). Older files load with those absent.
const FORMAT_VERSION: u32 = 4;
const MANIFEST_PATH: &str = "manifest.json";
const MERGED_PATH: &str = "merged.png";
const THUMBNAIL_PATH: &str = "thumbnail.png";
/// Longest side of the stored thumbnail, in pixels.
const THUMBNAIL_SIDE: u32 = 256;
/// Documents without a thumbnail get one made from their merged image, but
/// only up to this side: decoding a huge image just for a preview is not
/// worth it.
const MAX_MERGED_SIDE_FOR_THUMBNAIL: u32 = 4096;
/// A manifest is a few kilobytes; anything far beyond that is not ours.
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Manifest {
    format: String,
    version: u32,
    width: u32,
    height: u32,
    background: [f32; 3],
    active_layer: LayerId,
    /// Bottom to top.
    layers: Vec<Layer>,
}

/// A document read from disk with each layer's premultiplied RGBA8 pixels,
/// in the document's layer order.
#[derive(Debug)]
pub struct LoadedDocument {
    pub document: Document,
    pub layers: Vec<(LayerId, Vec<u8>)>,
}

/// Where the pixels kept under `id` are in the archive: a layer's own, or
/// its mask's.
fn layer_path(id: LayerId) -> String {
    let folder = if id.is_mask() { "masks" } else { "layers" };
    format!("{folder}/{}.rgba", id.owner().0)
}

/// Saves `document` to `path`.
///
/// `layer_pixels` supplies each layer's premultiplied RGBA8 pixels and
/// `merged` is the opaque flattened image. `timelapse` lists the recorded
/// timelapse frames, in order, to keep with the document. The file is
/// written beside its destination and renamed over it, so a failed save
/// never destroys the previous version.
pub fn save_document(
    path: &Path,
    document: &Document,
    mut layer_pixels: impl FnMut(LayerId) -> Vec<u8>,
    merged: &[u8],
    timelapse: &[std::path::PathBuf],
) -> Result<(), IoError> {
    let (width, height) = (document.width(), document.height());
    check_buffer(width, height, merged)?;

    let mut temp_name = path.file_name().unwrap_or_default().to_os_string();
    temp_name.push(".tmp");
    let temp_path = path.with_file_name(temp_name);

    let mut write = || -> Result<(), IoError> {
        let mut zip = ZipWriter::new(BufWriter::new(File::create(&temp_path)?));
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated =
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).large_file(true);

        let manifest = Manifest {
            format: FORMAT_NAME.to_owned(),
            version: FORMAT_VERSION,
            width,
            height,
            background: document.background,
            active_layer: document.active(),
            layers: document.layers().to_vec(),
        };
        zip.start_file(MANIFEST_PATH, deflated)?;
        serde_json::to_writer_pretty(&mut zip, &manifest)?;

        // Layers that are not folders, and the masks of those that have one.
        for id in document.pixel_ids() {
            let pixels = layer_pixels(id);
            check_buffer(width, height, &pixels)?;
            zip.start_file(layer_path(id), deflated)?;
            zip.write_all(&pixels)?;
        }

        // PNG is already compressed.
        zip.start_file(MERGED_PATH, stored)?;
        let mut png = Vec::new();
        image::write_buffer_with_format(
            &mut std::io::Cursor::new(&mut png),
            merged,
            width,
            height,
            image::ExtendedColorType::Rgba8,
            image::ImageFormat::Png,
        )?;
        zip.write_all(&png)?;

        // A small picture of the document for file lists and galleries.
        zip.start_file(THUMBNAIL_PATH, stored)?;
        let picture = image::RgbaImage::from_raw(width, height, merged.to_vec()).expect("size was checked");
        let (thumb_width, thumb_height) = fit_within(width, height, THUMBNAIL_SIDE);
        let thumbnail = image::imageops::thumbnail(&picture, thumb_width, thumb_height);
        let mut png = Vec::new();
        thumbnail.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
        zip.write_all(&png)?;

        // JPEG frames are already compressed too.
        for (index, frame) in timelapse.iter().enumerate() {
            zip.start_file(
                format!("{}{}", crate::timelapse::ARCHIVE_DIR, crate::timelapse::frame_name(index)),
                stored,
            )?;
            zip.write_all(&std::fs::read(frame)?)?;
        }

        let file = zip.finish()?.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        Ok(())
    };

    match write() {
        Ok(()) => Ok(std::fs::rename(&temp_path, path)?),
        Err(error) => {
            let _ = std::fs::remove_file(&temp_path);
            Err(error)
        }
    }
}

/// Loads a document. Files are untrusted: every size is checked against the
/// manifest before memory is allocated for it, and canvases with a side
/// above `max_side` are refused.
pub fn load_document(path: &Path, max_side: u32) -> Result<LoadedDocument, IoError> {
    let mut zip = ZipArchive::new(File::open(path)?)
        .map_err(|error| IoError::NotADocument(format!("it is not a ZIP archive ({error})")))?;

    let manifest: Manifest = {
        let entry =
            zip.by_name(MANIFEST_PATH).map_err(|_| IoError::NotADocument("it has no manifest".to_owned()))?;
        let mut json = String::new();
        entry.take(MAX_MANIFEST_BYTES).read_to_string(&mut json)?;
        serde_json::from_str(&json)
            .map_err(|error| IoError::NotADocument(format!("its manifest is invalid ({error})")))?
    };
    if manifest.format != FORMAT_NAME {
        return Err(IoError::NotADocument(format!("its format is \"{}\"", manifest.format)));
    }
    if manifest.version > FORMAT_VERSION {
        return Err(IoError::NewerFormat { found: manifest.version, supported: FORMAT_VERSION });
    }
    let (width, height) = (manifest.width, manifest.height);
    if width > max_side || height > max_side {
        return Err(IoError::TooLarge { width, height, max: max_side });
    }

    let mut layers = manifest.layers;
    for layer in &mut layers {
        let opacity = layer.props.opacity;
        layer.props.opacity = if opacity.is_finite() { opacity.clamp(0.0, 1.0) } else { 1.0 };
    }
    let background = manifest.background.map(|c| if c.is_finite() { c.clamp(0.0, 1.0) } else { 1.0 });
    let document = Document::from_parts(width, height, background, layers, manifest.active_layer)?;

    let expected = width as usize * height as usize * 4;
    let mut pixels = Vec::with_capacity(document.layers().len());
    for id in document.pixel_ids() {
        let name = layer_path(id);
        let entry =
            zip.by_name(&name).map_err(|_| IoError::Corrupt(format!("layer data {name} is missing")))?;
        let mut data = Vec::new();
        // Read one byte past the expected size to detect oversized entries
        // without ever holding more than that in memory.
        entry.take(expected as u64 + 1).read_to_end(&mut data)?;
        if data.len() != expected {
            return Err(IoError::Corrupt(format!("layer data {name} has the wrong size")));
        }
        pixels.push((id, data));
    }
    Ok(LoadedDocument { document, layers: pixels })
}

/// The size of a `width` x `height` picture scaled down, keeping its shape,
/// so that neither side exceeds `max_side`. Small pictures are not enlarged.
fn fit_within(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    let longest = width.max(height).max(1);
    if longest <= max_side {
        return (width.max(1), height.max(1));
    }
    let scale = |side: u32| (u64::from(side) * u64::from(max_side) / u64::from(longest)).max(1) as u32;
    (scale(width), scale(height))
}

/// A small picture of a saved document.
#[derive(Debug, Clone, PartialEq)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    /// Opaque RGBA8.
    pub pixels: Vec<u8>,
}

/// Reads the thumbnail of the document at `path` without loading the
/// document. Older files without one get it from their merged image.
/// `None` if the file has no usable preview.
pub fn read_thumbnail(path: &Path) -> Result<Option<Thumbnail>, IoError> {
    let mut zip = ZipArchive::new(File::open(path)?)?;
    let mut read = |name: &str, limit: u64| -> Result<Option<Vec<u8>>, IoError> {
        let Ok(entry) = zip.by_name(name) else { return Ok(None) };
        let mut data = Vec::new();
        entry.take(limit).read_to_end(&mut data)?;
        Ok(Some(data))
    };
    let picture = if let Some(png) = read(THUMBNAIL_PATH, MAX_MANIFEST_BYTES)? {
        image::load_from_memory_with_format(&png, image::ImageFormat::Png)?.into_rgba8()
    } else if let Some(png) = read(MERGED_PATH, 256 * 1024 * 1024)? {
        let reader = image::ImageReader::with_format(std::io::Cursor::new(&png), image::ImageFormat::Png);
        let (width, height) = reader.into_dimensions()?;
        if width.max(height) > MAX_MERGED_SIDE_FOR_THUMBNAIL {
            return Ok(None);
        }
        image::load_from_memory_with_format(&png, image::ImageFormat::Png)?.into_rgba8()
    } else {
        return Ok(None);
    };
    // Whatever the file says, never hand back more than a thumbnail.
    let (width, height) = fit_within(picture.width(), picture.height(), THUMBNAIL_SIDE);
    let picture = if (width, height) == picture.dimensions() {
        picture
    } else {
        image::imageops::thumbnail(&picture, width, height)
    };
    Ok(Some(Thumbnail { width: picture.width(), height: picture.height(), pixels: picture.into_raw() }))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use dp_core::{BlendMode, Edit, History, LayerProps, PixelStore, Rect};

    use super::*;

    const W: u32 = 5;
    const H: u32 = 3;
    const BYTES: usize = (W * H * 4) as usize;

    struct NullStore;
    impl PixelStore for NullStore {
        fn read_rect(&mut self, _: LayerId, rect: Rect) -> Vec<u8> {
            vec![0; rect.byte_len()]
        }
        fn write_rect(&mut self, _: LayerId, _: Rect, _: &[u8]) {}
        fn create_layer(&mut self, _: LayerId) {}
        fn delete_layer(&mut self, _: LayerId) {}
    }

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("dp-io-{}-{name}.dpaint", std::process::id()))
    }

    /// A two-layer document with distinctive properties and pixels.
    fn sample() -> (Document, HashMap<LayerId, Vec<u8>>) {
        let mut document = Document::new(W, H).unwrap();
        let mut history = History::new(usize::MAX);
        let bottom = document.active();
        let top = document.new_layer();
        let top_id = top.id;
        history.perform(
            Edit::InsertLayer { index: 1, layer: top, pixels: None },
            &mut document,
            &mut NullStore,
        );
        let props = LayerProps {
            name: "Sombras ñ".to_owned(),
            visible: false,
            opacity: 0.25,
            blend: BlendMode::SoftLight,
            alpha_lock: true,
            clip: true,
            mask_enabled: true,
        };
        history.perform_props(top_id, props, &mut document);
        document.set_active(bottom);
        document.background = [0.5, 0.25, 1.0];
        let pixels = HashMap::from([
            (bottom, (0..BYTES).map(|i| i as u8).collect()),
            (top_id, (0..BYTES).map(|i| (i * 3) as u8).collect()),
        ]);
        (document, pixels)
    }

    fn save(path: &Path, document: &Document, pixels: &HashMap<LayerId, Vec<u8>>) -> Result<(), IoError> {
        save_document(path, document, |id| pixels[&id].clone(), &[255; BYTES], &[])
    }

    #[test]
    fn round_trip_preserves_everything() {
        let path = temp("round");
        let (document, pixels) = sample();
        save(&path, &document, &pixels).unwrap();
        let loaded = load_document(&path, 4096).unwrap();
        std::fs::remove_file(&path).unwrap();

        assert_eq!(loaded.document, document);
        assert_eq!(loaded.layers.len(), 2);
        for (id, data) in &loaded.layers {
            assert_eq!(data, &pixels[id]);
        }
        // Layer pixels come back in document order.
        let order: Vec<LayerId> = loaded.layers.iter().map(|(id, _)| *id).collect();
        assert_eq!(order, document.layers().iter().map(|l| l.id).collect::<Vec<_>>());
    }

    #[test]
    fn merged_preview_is_a_readable_png() {
        let path = temp("merged");
        let (document, pixels) = sample();
        save(&path, &document, &pixels).unwrap();
        let mut zip = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        let mut png = Vec::new();
        zip.by_name(MERGED_PATH).unwrap().read_to_end(&mut png).unwrap();
        std::fs::remove_file(&path).unwrap();
        let image = image::load_from_memory(&png).unwrap();
        assert_eq!((image.width(), image.height()), (W, H));
    }

    #[test]
    fn failed_save_keeps_the_previous_file() {
        let path = temp("keep");
        let (document, pixels) = sample();
        save(&path, &document, &pixels).unwrap();
        let original = std::fs::read(&path).unwrap();

        // A layer callback returning the wrong amount of data fails the save.
        let result = save_document(&path, &document, |_| vec![0; 3], &[255; BYTES], &[]);
        assert!(matches!(result, Err(IoError::BufferSize { .. })));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let mut temp_name = path.file_name().unwrap().to_os_string();
        temp_name.push(".tmp");
        assert!(!path.with_file_name(temp_name).exists(), "temporary file was left behind");
        std::fs::remove_file(&path).unwrap();
    }

    /// Writes a ZIP with the given entries, for malformed-file tests.
    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        for (name, data) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    fn manifest_json(version: u32, width: u32) -> String {
        format!(
            r#"{{"format":"drawpaint","version":{version},"width":{width},"height":{H},
                "background":[1,1,1],"active_layer":1,
                "layers":[{{"id":1,"name":"a","visible":true,"opacity":7.5,"blend":"normal"}}]}}"#
        )
    }

    #[test]
    fn rejects_files_that_are_not_documents() {
        let path = temp("garbage");
        std::fs::write(&path, b"this is not a zip").unwrap();
        assert!(matches!(load_document(&path, 4096), Err(IoError::NotADocument(_))));

        write_zip(&path, &[("hello.txt", b"hi")]);
        assert!(matches!(load_document(&path, 4096), Err(IoError::NotADocument(_))));

        write_zip(&path, &[(MANIFEST_PATH, br#"{"format":"other"}"#)]);
        assert!(matches!(load_document(&path, 4096), Err(IoError::NotADocument(_))));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn rejects_newer_versions_and_oversized_canvases() {
        let path = temp("limits");
        write_zip(&path, &[(MANIFEST_PATH, manifest_json(99, W).as_bytes())]);
        assert!(matches!(load_document(&path, 4096), Err(IoError::NewerFormat { found: 99, .. })));

        write_zip(&path, &[(MANIFEST_PATH, manifest_json(1, 10_000).as_bytes())]);
        assert!(matches!(load_document(&path, 4096), Err(IoError::TooLarge { width: 10_000, .. })));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn rejects_missing_or_missized_layer_data() {
        let path = temp("layers");
        let manifest = manifest_json(1, W);
        write_zip(&path, &[(MANIFEST_PATH, manifest.as_bytes())]);
        assert!(matches!(load_document(&path, 4096), Err(IoError::Corrupt(_))));

        for wrong in [BYTES - 1, BYTES + 1] {
            write_zip(&path, &[(MANIFEST_PATH, manifest.as_bytes()), ("layers/1.rgba", &vec![0; wrong])]);
            assert!(matches!(load_document(&path, 4096), Err(IoError::Corrupt(_))), "size {wrong}");
        }

        // The right size loads, and the out-of-range opacity is clamped.
        write_zip(&path, &[(MANIFEST_PATH, manifest.as_bytes()), ("layers/1.rgba", &[0; BYTES])]);
        let loaded = load_document(&path, 4096).unwrap();
        let props = &loaded.document.active_layer().props;
        assert_eq!(props.opacity, 1.0);
        // Properties a version 1 file does not have default to off.
        assert!(!props.alpha_lock && !props.clip);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn timelapse_frames_travel_with_the_document() {
        let dir = std::env::temp_dir().join(format!("dp-io-doc-timelapse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("in")).unwrap();
        let frames: Vec<std::path::PathBuf> = (0..3)
            .map(|index| {
                let frame = dir.join("in").join(crate::timelapse::frame_name(index));
                let pixels = [index as u8 * 100, 0, 0, 255].repeat(16);
                crate::timelapse::write_frame(&frame, 4, 4, &pixels, 64).unwrap();
                frame
            })
            .collect();

        let path = dir.join("with-timelapse.dpaint");
        let (document, pixels) = sample();
        save_document(&path, &document, |id| pixels[&id].clone(), &[255; BYTES], &frames).unwrap();
        // The document itself loads as before.
        assert_eq!(load_document(&path, 4096).unwrap().document, document);

        let out = dir.join("out");
        assert_eq!(crate::timelapse::extract_timelapse(&path, &out).unwrap(), 3);
        let extracted = crate::timelapse::frames_in(&out);
        assert_eq!(extracted.len(), 3);
        for (original, copy) in frames.iter().zip(&extracted) {
            assert_eq!(std::fs::read(original).unwrap(), std::fs::read(copy).unwrap());
        }

        // A document without frames extracts none and creates nothing.
        save(&path, &document, &pixels).unwrap();
        let empty = dir.join("empty");
        assert_eq!(crate::timelapse::extract_timelapse(&path, &empty).unwrap(), 0);
        assert!(!empty.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn folders_round_trip_without_pixel_data() {
        let path = temp("folders");
        let mut document = Document::new(W, H).unwrap();
        let mut history = History::new(usize::MAX);
        let layer = document.active();
        let folder = document.new_folder();
        let folder_id = folder.id;
        history.perform(
            Edit::InsertLayer { index: 1, layer: folder, pixels: None },
            &mut document,
            &mut NullStore,
        );
        history.perform(
            Edit::MoveLayer { id: layer, to: 0, parent: Some(folder_id) },
            &mut document,
            &mut NullStore,
        );
        document.set_active(layer);

        let mut asked = Vec::new();
        save_document(
            &path,
            &document,
            |id| {
                asked.push(id);
                vec![7; BYTES]
            },
            &[255; BYTES],
            &[],
        )
        .unwrap();
        assert_eq!(asked, vec![layer], "no pixels are asked for a folder");

        let loaded = load_document(&path, 4096).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.document, document);
        assert_eq!(loaded.layers.len(), 1);
        assert_eq!(loaded.document.layer(layer).unwrap().parent, Some(folder_id));
    }

    #[test]
    fn broken_folder_structure_is_rejected() {
        let path = temp("bad-folders");
        // Layer 1 claims a folder that does not exist.
        let manifest = format!(
            r#"{{"format":"drawpaint","version":3,"width":{W},"height":{H},
                "background":[1,1,1],"active_layer":1,
                "layers":[{{"id":1,"name":"a","visible":true,"opacity":1,"blend":"normal","parent":9}}]}}"#
        );
        write_zip(&path, &[(MANIFEST_PATH, manifest.as_bytes()), ("layers/1.rgba", &[0; BYTES])]);
        let error = load_document(&path, 4096).unwrap_err();
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(error, IoError::Document(dp_core::DocumentError::BadLayerTree(_))), "{error}");
    }

    #[test]
    fn thumbnails_are_small_and_older_files_still_have_one() {
        let path = temp("thumbnail");
        // A wide document: 600 x 150, left half red, right half blue.
        let (width, height) = (600u32, 150u32);
        let document = Document::new(width, height).unwrap();
        let merged: Vec<u8> = (0..height)
            .flat_map(|_| {
                (0..width).flat_map(|x| if x < width / 2 { [255, 0, 0, 255] } else { [0, 0, 255, 255] })
            })
            .collect();
        let bytes = (width * height * 4) as usize;
        save_document(&path, &document, |_| vec![0; bytes], &merged, &[]).unwrap();

        let thumbnail = read_thumbnail(&path).unwrap().unwrap();
        assert_eq!((thumbnail.width, thumbnail.height), (256, 64));
        assert_eq!(thumbnail.pixels[..4], [255, 0, 0, 255]);
        assert_eq!(thumbnail.pixels[(255 * 4)..(256 * 4)], [0, 0, 255, 255]);

        // A file from before thumbnails existed: only the merged image.
        let mut png = Vec::new();
        image::write_buffer_with_format(
            &mut std::io::Cursor::new(&mut png),
            &merged,
            width,
            height,
            image::ExtendedColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .unwrap();
        write_zip(&path, &[(MERGED_PATH, &png)]);
        let fallback = read_thumbnail(&path).unwrap().unwrap();
        assert_eq!((fallback.width, fallback.height), (256, 64));

        // Nothing to show.
        write_zip(&path, &[("other.txt", b"x")]);
        assert_eq!(read_thumbnail(&path).unwrap(), None);
        std::fs::remove_file(&path).unwrap();
    }
}
