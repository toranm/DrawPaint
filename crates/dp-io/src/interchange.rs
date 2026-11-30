//! What the layered formats of other programs (OpenRaster, PSD) have in
//! common: turning a list of layers read from a file into a document, and
//! walking a document's layers to write them out.

use dp_core::{BlendMode, Document, Layer, LayerId, LayerKind, LayerProps};

use crate::{IoError, LoadedDocument};

/// Name given to the layer that stands for the paper when exporting: these
/// formats have no paper colour of their own.
pub(crate) const PAPER_LAYER_NAME: &str = "Fondo";

/// A layer read from a foreign file, on its way to becoming a [`Layer`].
pub(crate) struct Item {
    pub id: u64,
    /// The folder it is in, by that folder's `id`.
    pub parent: Option<u64>,
    pub props: LayerProps,
    /// `None` for a folder; otherwise canvas-sized premultiplied RGBA8.
    pub pixels: Option<Vec<u8>>,
}

/// A transparent canvas-sized layer.
pub(crate) fn blank(width: u32, height: u32) -> Vec<u8> {
    vec![0; width as usize * height as usize * 4]
}

/// Draws straight-alpha RGBA8 `source`, `size` pixels large, into the
/// premultiplied `canvas` with its top-left corner at `at`. Parts that fall
/// outside the canvas are dropped.
pub(crate) fn place(
    canvas: &mut [u8],
    (width, height): (u32, u32),
    source: &[u8],
    size: (u32, u32),
    at: (i64, i64),
) {
    let (width, height) = (i64::from(width), i64::from(height));
    for row in 0..i64::from(size.1) {
        let y = at.1 + row;
        if y < 0 || y >= height {
            continue;
        }
        let first = (-at.0).clamp(0, i64::from(size.0));
        let last = (width - at.0).clamp(0, i64::from(size.0));
        for column in first..last {
            let from = ((row * i64::from(size.0) + column) * 4) as usize;
            let to = ((y * width + at.0 + column) * 4) as usize;
            let alpha = u32::from(source[from + 3]);
            for channel in 0..3 {
                canvas[to + channel] = ((u32::from(source[from + channel]) * alpha + 127) / 255) as u8;
            }
            canvas[to + 3] = alpha as u8;
        }
    }
}

/// Premultiplied RGBA8 as straight alpha, which is what files hold.
pub(crate) fn straight(premultiplied: &[u8]) -> Vec<u8> {
    let mut pixels = premultiplied.to_vec();
    for pixel in pixels.chunks_exact_mut(4) {
        let alpha = u32::from(pixel[3]);
        if alpha > 0 && alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    pixels
}

/// Builds a document from `items`, listed bottom to top with every folder
/// directly above its contents. What the document model cannot hold is
/// adapted rather than refused: folders nested too deep are opened up, and
/// a file without any pixel layer gets an empty one.
pub(crate) fn build(width: u32, height: u32, mut items: Vec<Item>) -> Result<LoadedDocument, IoError> {
    // Nesting level of each folder: one for a folder at the top.
    let level = |items: &[Item], mut id: u64| {
        let mut level = 1;
        while let Some(parent) = items.iter().find(|item| item.id == id).and_then(|item| item.parent) {
            level += 1;
            id = parent;
            if level > items.len() {
                break;
            }
        }
        level
    };
    let too_deep: Vec<(u64, Option<u64>)> = items
        .iter()
        .filter(|item| item.pixels.is_none() && level(&items, item.id) > Document::MAX_FOLDER_DEPTH)
        .map(|item| (item.id, item.parent))
        .collect();
    // Deepest last in file order is fine: each child moves to the nearest
    // folder that stays.
    for (folder, _) in &too_deep {
        let mut target = items.iter().find(|item| item.id == *folder).and_then(|item| item.parent);
        while let Some(candidate) = target.filter(|id| too_deep.iter().any(|(deep, _)| deep == id)) {
            target = items.iter().find(|item| item.id == candidate).and_then(|item| item.parent);
        }
        for item in items.iter_mut().filter(|item| item.parent == Some(*folder)) {
            item.parent = target;
        }
    }
    items.retain(|item| !too_deep.iter().any(|(deep, _)| *deep == item.id));

    if !items.iter().any(|item| item.pixels.is_some()) {
        let id = items.iter().map(|item| item.id).max().map_or(1, |id| id + 1);
        let layer =
            Item { id, parent: None, props: LayerProps::new("Capa 1"), pixels: Some(blank(width, height)) };
        items.insert(0, layer);
    }
    if items.len() > Document::MAX_LAYERS {
        return Err(IoError::Corrupt(format!(
            "the file has {} layers; the most a drawing can have is {}",
            items.len(),
            Document::MAX_LAYERS
        )));
    }

    let layers: Vec<Layer> = items
        .iter()
        .map(|item| Layer {
            id: LayerId(item.id),
            props: item.props.clone(),
            kind: if item.pixels.is_some() { LayerKind::Raster } else { LayerKind::Folder },
            parent: item.parent.map(LayerId),
            has_mask: false,
        })
        .collect();
    let active = layers.iter().rev().find(|layer| !layer.is_folder()).map(|layer| layer.id);
    let active = active.expect("there is at least one pixel layer");
    let document = Document::from_parts(width, height, [1.0; 3], layers, active)?;
    let layers = items.into_iter().filter_map(|item| Some((LayerId(item.id), item.pixels?))).collect();
    Ok(LoadedDocument { document, layers })
}

/// One step of walking a document's layers from the bottom up.
pub(crate) enum Step<'a> {
    /// A folder is about to be walked: its contents follow.
    EnterFolder,
    /// All the contents of the folder have been walked.
    LeaveFolder(&'a Layer),
    Layer(&'a Layer),
}

/// Walks the layers of `document` from the bottom up, folders around their
/// contents.
pub(crate) fn walk<'a>(
    document: &'a Document,
    visit: &mut impl FnMut(Step<'a>) -> Result<(), IoError>,
) -> Result<(), IoError> {
    fn inside<'a>(
        document: &'a Document,
        parent: Option<LayerId>,
        visit: &mut impl FnMut(Step<'a>) -> Result<(), IoError>,
    ) -> Result<(), IoError> {
        for layer in document.children(parent) {
            if layer.is_folder() {
                visit(Step::EnterFolder)?;
                inside(document, Some(layer.id), visit)?;
                visit(Step::LeaveFolder(layer))?;
            } else {
                visit(Step::Layer(layer))?;
            }
        }
        Ok(())
    }
    inside(document, None, visit)
}

/// The paper colour as an opaque pixel.
pub(crate) fn paper_pixel(document: &Document) -> [u8; 4] {
    let [r, g, b] = document.background.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
    [r, g, b, 255]
}

/// Every blend mode with the name each format gives it: OpenRaster's
/// composite operation and PSD's four-letter key.
pub(crate) const BLEND_NAMES: [(BlendMode, &str, &[u8; 4]); 17] = [
    (BlendMode::Normal, "svg:src-over", b"norm"),
    (BlendMode::Multiply, "svg:multiply", b"mul "),
    (BlendMode::Screen, "svg:screen", b"scrn"),
    (BlendMode::Overlay, "svg:overlay", b"over"),
    (BlendMode::Add, "svg:plus", b"lddg"),
    (BlendMode::Darken, "svg:darken", b"dark"),
    (BlendMode::Lighten, "svg:lighten", b"lite"),
    (BlendMode::ColorDodge, "svg:color-dodge", b"div "),
    (BlendMode::ColorBurn, "svg:color-burn", b"idiv"),
    (BlendMode::HardLight, "svg:hard-light", b"hLit"),
    (BlendMode::SoftLight, "svg:soft-light", b"sLit"),
    (BlendMode::Difference, "svg:difference", b"diff"),
    (BlendMode::Exclusion, "svg:exclusion", b"smud"),
    (BlendMode::Hue, "svg:hue", b"hue "),
    (BlendMode::Saturation, "svg:saturation", b"sat "),
    (BlendMode::Color, "svg:color", b"colr"),
    (BlendMode::Luminosity, "svg:luminosity", b"lum "),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u64, parent: Option<u64>, folder: bool) -> Item {
        let pixels = (!folder).then(|| blank(2, 2));
        Item { id, parent, props: LayerProps::new(format!("l{id}")), pixels }
    }

    #[test]
    fn every_blend_mode_has_its_names() {
        for mode in BlendMode::ALL {
            assert_eq!(BLEND_NAMES.iter().filter(|(known, ..)| *known == mode).count(), 1, "{mode:?}");
        }
    }

    #[test]
    fn pixels_are_placed_clipped_and_premultiplied() {
        let mut canvas = blank(3, 2);
        // Two pixels: opaque red, half-transparent white; hanging off the right edge.
        let source = [255, 0, 0, 255, 255, 255, 255, 128];
        place(&mut canvas, (3, 2), &source, (2, 1), (2, 1));
        assert_eq!(&canvas[(3 + 2) * 4..], &[255, 0, 0, 255]);
        place(&mut canvas, (3, 2), &source, (2, 1), (-1, 0));
        assert_eq!(&canvas[..4], &[128, 128, 128, 128]);
        assert_eq!(straight(&canvas[..4]), vec![255, 255, 255, 128]);
        // Wholly outside: nothing happens.
        place(&mut canvas, (3, 2), &source, (2, 1), (9, 9));
        place(&mut canvas, (3, 2), &source, (2, 1), (0, -5));
    }

    #[test]
    fn folders_too_deep_are_opened_up_and_empty_files_get_a_layer() {
        // Five folders inside one another, a layer in the innermost.
        let mut items = vec![item(10, Some(5), false)];
        for id in (1..=5).rev() {
            items.push(item(id, (id > 1).then(|| id - 1), true));
        }
        let loaded = build(2, 2, items).unwrap();
        let document = loaded.document;
        assert_eq!(document.layers().len(), 5);
        assert_eq!(document.layer(LayerId(10)).unwrap().parent, Some(LayerId(4)));
        assert_eq!(document.active(), LayerId(10));

        let only_folder = build(2, 2, vec![item(1, None, true)]).unwrap();
        assert_eq!(only_folder.layers.len(), 1);
        assert!(build(2, 2, Vec::new()).unwrap().document.layers().len() == 1);
    }
}
