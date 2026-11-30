//! OpenRaster (`.ora`), the layered format shared by Krita, MyPaint, GIMP
//! and others: a ZIP with a PNG per layer and a `stack.xml` that orders
//! them.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

use dp_core::{BlendMode, Document, LayerId, LayerProps};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::interchange::{
    blank, build, paper_pixel, place, straight, walk, Item, Step, BLEND_NAMES, PAPER_LAYER_NAME,
};
use crate::{check_buffer, IoError, LoadedDocument};

pub const ORA_EXTENSION: &str = "ora";
const MIMETYPE: &str = "image/openraster";
/// Largest `stack.xml` read. Real ones are a few kilobytes.
const MAX_STACK_BYTES: u64 = 4 * 1024 * 1024;
/// Largest side of the thumbnail, which the format fixes at 256.
const THUMBNAIL_SIDE: u32 = 256;

fn png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, IoError> {
    let mut bytes = Vec::new();
    image::write_buffer_with_format(
        &mut std::io::Cursor::new(&mut bytes),
        rgba,
        width,
        height,
        image::ExtendedColorType::Rgba8,
        image::ImageFormat::Png,
    )?;
    Ok(bytes)
}

fn escaped(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '&' => "&amp;".to_owned(),
            '<' => "&lt;".to_owned(),
            '>' => "&gt;".to_owned(),
            '"' => "&quot;".to_owned(),
            other => other.to_string(),
        })
        .collect()
}

/// The attributes every entry of the stack has.
fn attributes(props: &LayerProps) -> String {
    let composite =
        BLEND_NAMES.iter().find(|(mode, ..)| *mode == props.blend).map_or("svg:src-over", |n| n.1);
    format!(
        r#"name="{}" visibility="{}" opacity="{:.4}" composite-op="{composite}""#,
        escaped(&props.name),
        if props.visible { "visible" } else { "hidden" },
        props.opacity.clamp(0.0, 1.0),
    )
}

/// Writes `document` as an OpenRaster file. `layer_pixels` supplies each
/// layer's premultiplied RGBA8 pixels and `merged` is the opaque flattened
/// image. The paper becomes a layer of its colour at the bottom. Clipping
/// and alpha lock have no place in the format and are not written.
pub fn export_ora(
    path: &Path,
    document: &Document,
    mut layer_pixels: impl FnMut(LayerId) -> Vec<u8>,
    merged: &[u8],
) -> Result<(), IoError> {
    let (width, height) = (document.width(), document.height());
    check_buffer(width, height, merged)?;
    let mut zip = ZipWriter::new(BufWriter::new(File::create(path)?));
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    // The format wants this first and uncompressed, so it can be recognised.
    zip.start_file("mimetype", stored)?;
    zip.write_all(MIMETYPE.as_bytes())?;

    // The stack lists the top layer first; the walk goes from the bottom,
    // so each entry is put in front of the ones before it.
    let mut entries: Vec<Vec<String>> = vec![Vec::new()];
    let paper = paper_pixel(document).repeat(width as usize * height as usize);
    zip.start_file("data/paper.png", stored)?;
    zip.write_all(&png(width, height, &paper)?)?;
    entries[0].push(format!(
        r#"<layer {} src="data/paper.png" x="0" y="0"/>"#,
        attributes(&LayerProps::new(PAPER_LAYER_NAME))
    ));
    walk(document, &mut |step| {
        match step {
            Step::Layer(layer) => {
                let pixels = layer_pixels(layer.id);
                check_buffer(width, height, &pixels)?;
                let source = format!("data/layer{}.png", layer.id.0);
                zip.start_file(&source, stored)?;
                zip.write_all(&png(width, height, &straight(&pixels))?)?;
                let entry = format!(r#"<layer {} src="{source}" x="0" y="0"/>"#, attributes(&layer.props));
                entries.last_mut().expect("the root is always open").push(entry);
            }
            Step::EnterFolder => entries.push(Vec::new()),
            Step::LeaveFolder(folder) => {
                let mut contents = entries.pop().expect("the folder was entered");
                contents.reverse();
                let entry = format!(
                    r#"<stack {} isolation="isolate">{}</stack>"#,
                    attributes(&folder.props),
                    contents.concat()
                );
                entries.last_mut().expect("the root is always open").push(entry);
            }
        }
        Ok(())
    })?;
    let mut root = entries.pop().expect("the root is always open");
    root.reverse();
    let stack = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <image version=\"0.0.3\" w=\"{width}\" h=\"{height}\" xres=\"72\" yres=\"72\"><stack>{}</stack></image>\n",
        root.concat()
    );
    let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("stack.xml", deflated)?;
    zip.write_all(stack.as_bytes())?;

    zip.start_file("mergedimage.png", stored)?;
    zip.write_all(&png(width, height, merged)?)?;
    let flat = image::RgbaImage::from_raw(width, height, merged.to_vec()).expect("checked above");
    let small = image::imageops::thumbnail(
        &flat,
        (width * THUMBNAIL_SIDE / width.max(height)).max(1),
        (height * THUMBNAIL_SIDE / width.max(height)).max(1),
    );
    zip.start_file("Thumbnails/thumbnail.png", stored)?;
    zip.write_all(&png(small.width(), small.height(), small.as_raw())?)?;
    zip.finish()?.flush()?;
    Ok(())
}

/// Reads one layer's image from the archive and places it on a canvas.
fn read_layer<R: Read + std::io::Seek>(
    zip: &mut ZipArchive<R>,
    source: &str,
    canvas: (u32, u32),
    at: (i64, i64),
    max_side: u32,
) -> Result<Vec<u8>, IoError> {
    let mut bytes = Vec::new();
    zip.by_name(source)?.read_to_end(&mut bytes)?;
    let reader = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format()?;
    let (width, height) = reader.into_dimensions()?;
    // Checked before decoding: a small file can claim an enormous image.
    if width > max_side || height > max_side {
        return Err(IoError::TooLarge { width, height, max: max_side });
    }
    let image = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format()?.decode()?;
    let mut pixels = blank(canvas.0, canvas.1);
    place(&mut pixels, canvas, image.into_rgba8().as_raw(), (width, height), at);
    Ok(pixels)
}

/// Opens an OpenRaster file. Layers larger than the canvas are cropped to
/// it; anything the document model has no place for (masks, filters, other
/// programs' extensions) is left out.
pub fn import_ora(path: &Path, max_side: u32) -> Result<LoadedDocument, IoError> {
    let mut zip = ZipArchive::new(BufReader::new(File::open(path)?))?;
    let mut xml = String::new();
    {
        let stack = zip.by_name("stack.xml")?;
        if stack.size() > MAX_STACK_BYTES {
            return Err(IoError::Corrupt("the layer list of the file is implausibly large".to_owned()));
        }
        stack.take(MAX_STACK_BYTES).read_to_string(&mut xml)?;
    }
    let tree = roxmltree::Document::parse(&xml).map_err(|error| IoError::Corrupt(error.to_string()))?;
    let image = tree.root_element();
    let side = |name: &str| image.attribute(name).and_then(|value| value.parse::<u32>().ok());
    let (Some(width), Some(height)) = (side("w"), side("h")) else {
        return Err(IoError::Corrupt("the file does not say how large its image is".to_owned()));
    };
    if width == 0 || height == 0 || width > max_side || height > max_side {
        return Err(IoError::TooLarge { width, height, max: max_side });
    }

    let props_of = |node: roxmltree::Node<'_, '_>, fallback: &str| {
        let composite = node.attribute("composite-op").unwrap_or("svg:src-over");
        let blend =
            BLEND_NAMES.iter().find(|(_, name, _)| *name == composite).map_or(BlendMode::Normal, |n| n.0);
        let opacity = node.attribute("opacity").and_then(|value| value.parse::<f32>().ok());
        LayerProps {
            name: node
                .attribute("name")
                .filter(|name| !name.is_empty())
                .unwrap_or(fallback)
                .chars()
                .take(64)
                .collect(),
            visible: node.attribute("visibility") != Some("hidden"),
            opacity: opacity.filter(|value| value.is_finite()).map_or(1.0, |value| value.clamp(0.0, 1.0)),
            blend,
            alpha_lock: false,
            clip: false,
            mask_enabled: true,
        }
    };

    // Entries are listed top first; the document wants them bottom first,
    // each folder right above its contents. `pending` is read last one
    // first, so pushing a stack's entries in file order reads the bottom
    // one first, and a folder pushed before its contents closes after them.
    enum Pending<'a, 'input> {
        Read(roxmltree::Node<'a, 'input>, Option<u64>),
        CloseFolder(roxmltree::Node<'a, 'input>, u64, Option<u64>),
    }
    let mut items: Vec<Item> = Vec::new();
    let mut next_id = 1u64;
    let mut pending: Vec<Pending<'_, '_>> = Vec::new();
    fn entries_of<'a, 'input>(
        stack: roxmltree::Node<'a, 'input>,
    ) -> impl Iterator<Item = roxmltree::Node<'a, 'input>> {
        stack.children().filter(|node| node.is_element())
    }
    if let Some(root) = image.children().find(|node| node.has_tag_name("stack")) {
        pending.extend(entries_of(root).map(|entry| Pending::Read(entry, None)));
    }
    while let Some(entry) = pending.pop() {
        if items.len() + pending.len() > Document::MAX_LAYERS * 4 {
            return Err(IoError::Corrupt("the file has far too many layers".to_owned()));
        }
        match entry {
            Pending::Read(node, parent) if node.has_tag_name("layer") => {
                let offset = |name: &str| {
                    node.attribute(name).and_then(|value| value.parse::<i64>().ok()).unwrap_or(0)
                };
                let at = (offset("x"), offset("y"));
                let pixels = match node.attribute("src") {
                    Some(source) => read_layer(&mut zip, source, (width, height), at, max_side)?,
                    None => blank(width, height),
                };
                items.push(Item { id: next_id, parent, props: props_of(node, "Capa"), pixels: Some(pixels) });
                next_id += 1;
            }
            Pending::Read(node, parent) if node.has_tag_name("stack") => {
                let id = next_id;
                next_id += 1;
                pending.push(Pending::CloseFolder(node, id, parent));
                pending.extend(entries_of(node).map(|entry| Pending::Read(entry, Some(id))));
            }
            // Something this program does not know: skipped.
            Pending::Read(..) => {}
            Pending::CloseFolder(node, id, parent) => {
                items.push(Item { id, parent, props: props_of(node, "Carpeta"), pixels: None });
            }
        }
    }
    build(width, height, items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::psd::tests::{check_round_trip, sample};

    fn temp_file(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("drawpaint-{}-{name}", std::process::id()))
    }

    #[test]
    fn documents_survive_a_trip_through_openraster() {
        let (document, pixels) = sample();
        let path = temp_file("roundtrip.ora");
        let merged = [10u8, 20, 30, 255].repeat(16 * 16);
        export_ora(&path, &document, |id| pixels[&id].clone(), &merged).unwrap();
        let loaded = import_ora(&path, 4096).unwrap();
        // The format has no place for alpha lock.
        check_round_trip(&loaded, &document, &pixels, false);

        // What other programs look for is there.
        let mut zip = ZipArchive::new(File::open(&path).unwrap()).unwrap();
        assert_eq!(zip.by_index(0).unwrap().name(), "mimetype");
        for name in ["stack.xml", "mergedimage.png", "Thumbnails/thumbnail.png"] {
            assert!(zip.by_name(name).is_ok(), "{name}");
        }
        assert!(matches!(import_ora(&path, 8), Err(IoError::TooLarge { .. })));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn foreign_stacks_are_read_leniently() {
        // As another program might write it: offsets, a layer bigger than
        // the canvas, an unknown blend mode, an unknown element, no names.
        let path = temp_file("foreign.ora");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        let options = SimpleFileOptions::default();
        zip.start_file("mimetype", options).unwrap();
        zip.write_all(MIMETYPE.as_bytes()).unwrap();
        zip.start_file("stack.xml", options).unwrap();
        let xml = r#"<?xml version='1.0'?><image w="4" h="4"><stack>
            <filter kind="blur"/>
            <stack name="G &amp; H" opacity="2.5">
              <layer src="data/big.png" x="-1" y="2" composite-op="krita:weird"/>
            </stack>
            <layer name="vacía"/>
        </stack></image>"#;
        zip.write_all(xml.as_bytes()).unwrap();
        zip.start_file("data/big.png", options).unwrap();
        zip.write_all(&png(6, 1, &[9, 9, 9, 255].repeat(6)).unwrap()).unwrap();
        zip.finish().unwrap();

        let loaded = import_ora(&path, 4096).unwrap();
        let layers = loaded.document.layers();
        let names: Vec<&str> = layers.iter().map(|layer| layer.props.name.as_str()).collect();
        assert_eq!(names, ["vacía", "Capa", "G & H"]);
        assert!(layers[2].is_folder() && layers[1].parent == Some(layers[2].id));
        assert_eq!((layers[2].props.opacity, layers[1].props.blend), (1.0, BlendMode::Normal));
        // Moved one to the left and two down, cropped to the canvas.
        let pixels = &loaded.layers.iter().find(|(id, _)| *id == layers[1].id).unwrap().1;
        assert_eq!(&pixels[(2 * 4) * 4..][..4], &[9, 9, 9, 255]);
        assert_eq!(&pixels[(2 * 4 + 3) * 4..][..4], &[9, 9, 9, 255]);
        assert_eq!(&pixels[4 * 4..][..4], &[0, 0, 0, 0]);

        // Not an OpenRaster file at all.
        std::fs::write(&path, b"not a zip").unwrap();
        assert!(import_ora(&path, 4096).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
