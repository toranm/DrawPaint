use std::sync::Arc;

use glam::Vec2;
use serde::{Deserialize, Serialize};

use crate::{Mask, Rect};

/// Stable identity of a layer within one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LayerId(pub u64);

impl LayerId {
    /// Set in the id under which a layer's mask keeps its pixels.
    const MASK_BIT: u64 = 1 << 63;

    /// The id the pixels of this layer's mask are stored under. A mask is
    /// kept like a layer of its own, whose transparency is what the mask
    /// hides.
    pub fn mask(self) -> LayerId {
        LayerId(self.0 | Self::MASK_BIT)
    }

    /// Whether this is the id of a mask's pixels rather than of a layer.
    pub fn is_mask(self) -> bool {
        self.0 & Self::MASK_BIT != 0
    }

    /// The layer these pixels belong to: itself, or the layer whose mask
    /// this is.
    pub fn owner(self) -> LayerId {
        LayerId(self.0 & !Self::MASK_BIT)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Add,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
}

impl BlendMode {
    /// Every mode, in the order menus list them.
    pub const ALL: [BlendMode; 17] = [
        BlendMode::Normal,
        BlendMode::Multiply,
        BlendMode::Darken,
        BlendMode::ColorBurn,
        BlendMode::Screen,
        BlendMode::Lighten,
        BlendMode::ColorDodge,
        BlendMode::Add,
        BlendMode::Overlay,
        BlendMode::SoftLight,
        BlendMode::HardLight,
        BlendMode::Difference,
        BlendMode::Exclusion,
        BlendMode::Hue,
        BlendMode::Saturation,
        BlendMode::Color,
        BlendMode::Luminosity,
    ];
}

/// The user-editable properties of a layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayerProps {
    pub name: String,
    pub visible: bool,
    /// 0..=1.
    pub opacity: f32,
    pub blend: BlendMode,
    /// Painting changes colour but never the layer's transparency.
    #[serde(default)]
    pub alpha_lock: bool,
    /// The layer only shows where the nearest unclipped layer below it has
    /// paint.
    #[serde(default)]
    pub clip: bool,
    /// Whether the layer's mask, if it has one, is hiding anything.
    #[serde(default = "enabled")]
    pub mask_enabled: bool,
}

fn enabled() -> bool {
    true
}

impl LayerProps {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            visible: true,
            opacity: 1.0,
            blend: BlendMode::Normal,
            alpha_lock: false,
            clip: false,
            mask_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerKind {
    /// A layer of pixels.
    #[default]
    Raster,
    /// A folder: it has no pixels of its own and shows the layers inside it
    /// as one, with its own opacity, blend mode and visibility.
    Folder,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub id: LayerId,
    #[serde(flatten)]
    pub props: LayerProps,
    #[serde(default)]
    pub kind: LayerKind,
    /// The folder this layer is in, if any.
    #[serde(default)]
    pub parent: Option<LayerId>,
    /// The layer has a mask: a second image whose transparent parts hide
    /// the layer.
    #[serde(default)]
    pub has_mask: bool,
}

impl Layer {
    pub fn is_folder(&self) -> bool {
        self.kind == LayerKind::Folder
    }

    /// Whether a mask is hiding part of the layer right now.
    pub fn is_masked(&self) -> bool {
        self.has_mask && self.props.mask_enabled
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DocumentError {
    /// Width or height is zero or above [`Document::MAX_SIDE`].
    InvalidSize {
        width: u32,
        height: u32,
    },
    NoLayers,
    TooManyLayers(usize),
    DuplicateLayerId(LayerId),
    UnknownActiveLayer(LayerId),
    /// Folders and their contents are inconsistent.
    BadLayerTree(String),
}

impl std::fmt::Display for DocumentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSize { width, height } => write!(f, "invalid canvas size {width}x{height}"),
            Self::NoLayers => write!(f, "document has no layers"),
            Self::TooManyLayers(count) => write!(f, "document has {count} layers"),
            Self::DuplicateLayerId(id) => write!(f, "layer id {} appears twice", id.0),
            Self::UnknownActiveLayer(id) => write!(f, "active layer {} does not exist", id.0),
            Self::BadLayerTree(problem) => write!(f, "invalid layer folders: {problem}"),
        }
    }
}

impl std::error::Error for DocumentError {}

/// A painting document: canvas size and the layer stack. Pixels live in a
/// [`crate::PixelStore`], keyed by [`LayerId`].
///
/// A document always has at least one pixel layer, and its active layer
/// always exists.
///
/// Layers are kept in one list, bottom to top. A folder comes directly
/// after (above) its contents, so a folder and everything inside it are
/// always one contiguous run that ends with the folder itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    width: u32,
    height: u32,
    /// Opaque paper colour under all layers, sRGB-encoded.
    pub background: [f32; 3],
    /// Bottom to top.
    layers: Vec<Layer>,
    active: LayerId,
    next_id: u64,
    /// The selected area, or `None` when everything is editable. Not saved
    /// with the document.
    selection: Option<Arc<Mask>>,
}

impl Document {
    pub const MAX_SIDE: u32 = 16384;
    pub const MAX_LAYERS: usize = 256;
    /// How deep folders may be nested.
    pub const MAX_FOLDER_DEPTH: usize = 4;

    /// Creates a document with a single empty layer.
    pub fn new(width: u32, height: u32) -> Result<Self, DocumentError> {
        Self::check_size(width, height)?;
        let mut doc = Self {
            width,
            height,
            background: [1.0; 3],
            layers: Vec::new(),
            active: LayerId(0),
            next_id: 1,
            selection: None,
        };
        let layer = doc.new_layer();
        doc.active = layer.id;
        doc.layers.push(layer);
        Ok(doc)
    }

    /// Rebuilds a document from stored parts, validating its invariants.
    pub fn from_parts(
        width: u32,
        height: u32,
        background: [f32; 3],
        layers: Vec<Layer>,
        active: LayerId,
    ) -> Result<Self, DocumentError> {
        Self::check_size(width, height)?;
        if layers.is_empty() {
            return Err(DocumentError::NoLayers);
        }
        if layers.len() > Self::MAX_LAYERS {
            return Err(DocumentError::TooManyLayers(layers.len()));
        }
        let mut ids: Vec<LayerId> = layers.iter().map(|l| l.id).collect();
        ids.sort();
        if let Some(pair) = ids.windows(2).find(|pair| pair[0] == pair[1]) {
            return Err(DocumentError::DuplicateLayerId(pair[0]));
        }
        if ids.iter().any(|id| id.is_mask()) {
            return Err(DocumentError::BadLayerTree("a layer has an id reserved for masks".to_owned()));
        }
        if !ids.contains(&active) {
            return Err(DocumentError::UnknownActiveLayer(active));
        }
        if !layers.iter().any(|layer| !layer.is_folder()) {
            return Err(DocumentError::NoLayers);
        }
        check_tree(&layers).map_err(DocumentError::BadLayerTree)?;
        let next_id = ids.last().map_or(1, |id| id.0.saturating_add(1));
        Ok(Self { width, height, background, layers, active, next_id, selection: None })
    }

    fn check_size(width: u32, height: u32) -> Result<(), DocumentError> {
        let valid = |side| (1..=Self::MAX_SIDE).contains(&side);
        if valid(width) && valid(height) {
            Ok(())
        } else {
            Err(DocumentError::InvalidSize { width, height })
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn size(&self) -> Vec2 {
        Vec2::new(self.width as f32, self.height as f32)
    }

    /// Layers from bottom to top.
    pub fn layers(&self) -> &[Layer] {
        &self.layers
    }

    pub fn layer(&self, id: LayerId) -> Option<&Layer> {
        self.layers.iter().find(|l| l.id == id)
    }

    pub fn index_of(&self, id: LayerId) -> Option<usize> {
        self.layers.iter().position(|l| l.id == id)
    }

    pub fn active(&self) -> LayerId {
        self.active
    }

    pub fn active_layer(&self) -> &Layer {
        self.layer(self.active).expect("the active layer always exists")
    }

    /// Makes `id` the active layer. Returns false if it does not exist.
    pub fn set_active(&mut self, id: LayerId) -> bool {
        let exists = self.layer(id).is_some();
        if exists {
            self.active = id;
        }
        exists
    }

    pub fn bounds(&self) -> Rect {
        Rect::from_size(self.width, self.height)
    }

    pub fn selection(&self) -> Option<&Arc<Mask>> {
        self.selection.as_ref()
    }

    pub(crate) fn replace_selection(&mut self, selection: Option<Arc<Mask>>) -> Option<Arc<Mask>> {
        std::mem::replace(&mut self.selection, selection)
    }

    /// The layer whose paint decides where the clipped layer `id` shows:
    /// the nearest layer below it in the same folder that is not itself
    /// clipped.
    pub fn clip_base(&self, id: LayerId) -> Option<&Layer> {
        let index = self.index_of(id)?;
        let parent = self.layers[index].parent;
        self.layers[..index].iter().rev().find(|layer| layer.parent == parent && !layer.props.clip)
    }

    /// The positions of a layer and, for a folder, everything inside it.
    pub fn block(&self, id: LayerId) -> Option<std::ops::Range<usize>> {
        let index = self.index_of(id)?;
        let mut start = index;
        while start > 0 && self.is_inside(self.layers[start - 1].id, id) {
            start -= 1;
        }
        Some(start..index + 1)
    }

    /// Whether `id` is somewhere inside `folder`.
    pub fn is_inside(&self, id: LayerId, folder: LayerId) -> bool {
        let mut parent = self.layer(id).and_then(|layer| layer.parent);
        while let Some(current) = parent {
            if current == folder {
                return true;
            }
            parent = self.layer(current).and_then(|layer| layer.parent);
        }
        false
    }

    /// How many folders `id` is nested in.
    pub fn depth(&self, id: LayerId) -> usize {
        let mut depth = 0;
        let mut parent = self.layer(id).and_then(|layer| layer.parent);
        while let Some(current) = parent {
            depth += 1;
            parent = self.layer(current).and_then(|layer| layer.parent);
        }
        depth
    }

    /// The layers directly inside `parent` (or at the top level), bottom to
    /// top.
    pub fn children(&self, parent: Option<LayerId>) -> impl DoubleEndedIterator<Item = &Layer> {
        self.layers.iter().filter(move |layer| layer.parent == parent)
    }

    /// Whether the layer and every folder around it are visible.
    pub fn is_shown(&self, id: LayerId) -> bool {
        let mut current = self.layer(id);
        while let Some(layer) = current {
            if !layer.props.visible {
                return false;
            }
            current = layer.parent.and_then(|parent| self.layer(parent));
        }
        true
    }

    pub fn can_add_layer(&self) -> bool {
        self.layers.len() < Self::MAX_LAYERS
    }

    /// Allocates a fresh pixel layer with default properties. It is not
    /// part of the document until inserted through an [`crate::Edit`].
    pub fn new_layer(&mut self) -> Layer {
        let id = self.next_layer_id();
        Layer {
            id,
            props: LayerProps::new(format!("Capa {}", id.0)),
            kind: LayerKind::Raster,
            parent: None,
            has_mask: false,
        }
    }

    /// Allocates a fresh, empty folder, to be inserted through an
    /// [`crate::Edit`].
    pub fn new_folder(&mut self) -> Layer {
        let id = self.next_layer_id();
        Layer {
            id,
            props: LayerProps::new(format!("Carpeta {}", id.0)),
            kind: LayerKind::Folder,
            parent: None,
            has_mask: false,
        }
    }

    fn next_layer_id(&mut self) -> LayerId {
        let id = LayerId(self.next_id);
        self.next_id += 1;
        id
    }

    /// Whether the list would still be well formed with `layer` at `index`.
    fn fits_at(&self, index: usize, layer: &Layer) -> bool {
        let mut layers = self.layers.clone();
        layers.insert(index.min(layers.len()), layer.clone());
        check_tree(&layers).is_ok()
    }

    /// Inserts a layer and makes it active. Refused if it would break the
    /// folder structure.
    /// The ids under which this document keeps pixels: every layer that is
    /// not a folder, and the mask of every layer that has one.
    pub fn pixel_ids(&self) -> Vec<LayerId> {
        let mut ids = Vec::new();
        for layer in &self.layers {
            if !layer.is_folder() {
                ids.push(layer.id);
            }
            if layer.has_mask {
                ids.push(layer.id.mask());
            }
        }
        ids
    }

    /// Records that `id` has, or no longer has, a mask. Returns whether it
    /// had one before, or `None` if there is no such layer.
    pub(crate) fn set_has_mask(&mut self, id: LayerId, has_mask: bool) -> Option<bool> {
        let layer = self.layers.iter_mut().find(|layer| layer.id == id)?;
        Some(std::mem::replace(&mut layer.has_mask, has_mask))
    }

    pub(crate) fn insert(&mut self, index: usize, layer: Layer) -> bool {
        if !self.fits_at(index, &layer) {
            return false;
        }
        self.active = layer.id;
        self.layers.insert(index.min(self.layers.len()), layer);
        true
    }

    /// Whether `id` can be removed: not the last pixel layer, and not a
    /// folder that still has contents.
    pub(crate) fn can_remove(&self, id: LayerId) -> bool {
        let Some(layer) = self.layer(id) else { return false };
        if layer.is_folder() {
            self.children(Some(id)).next().is_none()
        } else {
            self.layers.iter().filter(|layer| !layer.is_folder()).count() > 1
        }
    }

    /// Removes a layer, moving the active layer to a neighbour if needed.
    pub(crate) fn remove(&mut self, id: LayerId) -> Option<(usize, Layer)> {
        if !self.can_remove(id) {
            return None;
        }
        let index = self.index_of(id)?;
        let layer = self.layers.remove(index);
        if self.active == id {
            self.active = self.layers[index.saturating_sub(1).min(self.layers.len() - 1)].id;
        }
        Some((index, layer))
    }

    /// Moves a layer (with its contents, for a folder) so that it starts at
    /// position `to` of the list without it, inside `parent`. Returns where
    /// it was, in the same terms, or `None` if the move is not possible.
    pub(crate) fn move_layer(
        &mut self,
        id: LayerId,
        to: usize,
        parent: Option<LayerId>,
    ) -> Option<(usize, Option<LayerId>)> {
        let block = self.block(id)?;
        let previous = (block.start, self.layer(id)?.parent);
        if parent.is_some_and(|parent| parent == id || self.is_inside(parent, id)) {
            return None;
        }
        let mut layers = self.layers.clone();
        let mut moved: Vec<Layer> = layers.drain(block).collect();
        moved.last_mut()?.parent = parent;
        let to = to.min(layers.len());
        layers.splice(to..to, moved);
        check_tree(&layers).ok()?;
        self.layers = layers;
        Some(previous)
    }

    pub(crate) fn props_mut(&mut self, id: LayerId) -> Option<&mut LayerProps> {
        self.layers.iter_mut().find(|l| l.id == id).map(|l| &mut l.props)
    }
}

/// Checks that every layer's folder exists, is a folder, sits above the
/// layer with nothing foreign in between, and is not nested too deep.
fn check_tree(layers: &[Layer]) -> Result<(), String> {
    // Walking from the top down, `open` is the chain of folders we are
    // currently inside of.
    let mut open: Vec<LayerId> = Vec::new();
    for layer in layers.iter().rev() {
        match layer.parent {
            None => open.clear(),
            Some(parent) => {
                let Some(position) = open.iter().position(|id| *id == parent) else {
                    return Err(format!(
                        "layer {} is not directly under its folder {}",
                        layer.id.0, parent.0
                    ));
                };
                open.truncate(position + 1);
            }
        }
        if layer.is_folder() {
            open.push(layer.id);
            if open.len() > Document::MAX_FOLDER_DEPTH {
                return Err(format!("folder {} is nested too deep", layer.id.0));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_document_has_one_active_layer() {
        let doc = Document::new(100, 50).unwrap();
        assert_eq!(doc.layers().len(), 1);
        assert_eq!(doc.active_layer().id, doc.layers()[0].id);
    }

    #[test]
    fn rejects_bad_sizes() {
        assert!(Document::new(0, 10).is_err());
        assert!(Document::new(10, Document::MAX_SIDE + 1).is_err());
    }

    #[test]
    fn from_parts_validates() {
        let mut doc = Document::new(10, 10).unwrap();
        let a = doc.layers()[0].clone();
        let b = doc.new_layer();
        let ok = Document::from_parts(10, 10, [1.0; 3], vec![a.clone(), b.clone()], b.id).unwrap();
        // Fresh ids never collide with loaded ones.
        assert!(ok.clone().new_layer().id > b.id);
        assert_eq!(
            Document::from_parts(10, 10, [1.0; 3], vec![a.clone(), a.clone()], a.id),
            Err(DocumentError::DuplicateLayerId(a.id))
        );
        assert_eq!(
            Document::from_parts(10, 10, [1.0; 3], vec![a.clone()], b.id),
            Err(DocumentError::UnknownActiveLayer(b.id))
        );
        assert_eq!(Document::from_parts(10, 10, [1.0; 3], vec![], a.id), Err(DocumentError::NoLayers));
    }

    #[test]
    fn last_layer_cannot_be_removed() {
        let mut doc = Document::new(10, 10).unwrap();
        let only = doc.active();
        assert!(doc.remove(only).is_none());
        assert_eq!(doc.layers().len(), 1);
    }

    #[test]
    fn removing_active_layer_activates_neighbour() {
        let mut doc = Document::new(10, 10).unwrap();
        let bottom = doc.active();
        let top = doc.new_layer();
        doc.insert(1, top.clone());
        assert_eq!(doc.active(), top.id);
        doc.remove(top.id).unwrap();
        assert_eq!(doc.active(), bottom);
    }

    /// Builds: a, [folder F: b, c], d (bottom to top) and returns their ids.
    fn with_folder() -> (Document, [LayerId; 5]) {
        let mut doc = Document::new(10, 10).unwrap();
        let a = doc.active();
        let mut b = doc.new_layer();
        let mut c = doc.new_layer();
        let folder = doc.new_folder();
        let d = doc.new_layer();
        b.parent = Some(folder.id);
        c.parent = Some(folder.id);
        let ids = [a, b.id, c.id, folder.id, d.id];
        // A folder goes in first, then its contents below it.
        assert!(doc.insert(1, folder));
        assert!(doc.insert(1, b));
        assert!(doc.insert(2, c));
        assert!(doc.insert(4, d));
        (doc, ids)
    }

    fn order(doc: &Document) -> Vec<LayerId> {
        doc.layers().iter().map(|layer| layer.id).collect()
    }

    #[test]
    fn folders_keep_their_contents_together() {
        let (doc, [a, b, c, folder, d]) = with_folder();
        assert_eq!(order(&doc), vec![a, b, c, folder, d]);
        assert_eq!(doc.block(folder), Some(1..4));
        assert_eq!(doc.block(b), Some(1..2));
        assert_eq!((doc.depth(a), doc.depth(c), doc.depth(folder)), (0, 1, 0));
        assert!(doc.is_inside(b, folder) && !doc.is_inside(d, folder));
        let top: Vec<LayerId> = doc.children(None).map(|layer| layer.id).collect();
        assert_eq!(top, vec![a, folder, d]);
        let inside: Vec<LayerId> = doc.children(Some(folder)).map(|layer| layer.id).collect();
        assert_eq!(inside, vec![b, c]);
    }

    #[test]
    fn insertions_that_break_folders_are_refused() {
        let (mut doc, [_, b, _, folder, _]) = with_folder();
        // A top-level layer cannot sit between a folder's contents.
        let stray = doc.new_layer();
        assert!(!doc.insert(2, stray.clone()));
        // Nor can a layer claim a folder it is not under.
        let mut orphan = doc.new_layer();
        orphan.parent = Some(folder);
        assert!(!doc.insert(0, orphan.clone()));
        // Nor a parent that is not a folder.
        orphan.parent = Some(b);
        assert!(!doc.insert(1, orphan));
        assert_eq!(doc.layers().len(), 5);
        assert!(doc.insert(5, stray));
    }

    #[test]
    fn moving_a_folder_moves_its_contents() {
        let (mut doc, [a, b, c, folder, d]) = with_folder();
        // To the top: after `d` in the list without the folder's block.
        assert_eq!(doc.move_layer(folder, 2, None), Some((1, None)));
        assert_eq!(order(&doc), vec![a, d, b, c, folder]);
        // A layer into the folder, as its topmost content.
        assert_eq!(doc.move_layer(d, 3, Some(folder)), Some((1, None)));
        assert_eq!(order(&doc), vec![a, b, c, d, folder]);
        assert_eq!(doc.layer(d).unwrap().parent, Some(folder));
        // And back out, using what the move returned.
        assert!(doc.move_layer(d, 1, None).is_some());
        assert_eq!(order(&doc), vec![a, d, b, c, folder]);
        // A folder cannot go inside itself, nor a layer into the middle of
        // another folder's contents without belonging to it.
        assert!(doc.move_layer(folder, 0, Some(folder)).is_none());
        assert!(doc.move_layer(a, 2, None).is_none());
        assert_eq!(order(&doc), vec![a, d, b, c, folder]);
    }

    #[test]
    fn folder_removal_and_visibility() {
        let (mut doc, [a, b, c, folder, d]) = with_folder();
        assert!(!doc.can_remove(folder), "not while it has contents");
        doc.remove(b).unwrap();
        doc.remove(c).unwrap();
        assert!(doc.can_remove(folder));
        // The last pixel layer stays, folders or not.
        doc.remove(d).unwrap();
        assert!(!doc.can_remove(a));
        doc.remove(folder).unwrap();
        assert_eq!(order(&doc), vec![a]);

        let (mut doc, [_, b, _, folder, _]) = with_folder();
        assert!(doc.is_shown(b));
        doc.props_mut(folder).unwrap().visible = false;
        assert!(!doc.is_shown(b), "hidden with its folder");
    }

    #[test]
    fn clipping_stays_within_the_folder() {
        let (mut doc, [a, b, c, folder, d]) = with_folder();
        doc.props_mut(c).unwrap().clip = true;
        doc.props_mut(d).unwrap().clip = true;
        assert_eq!(doc.clip_base(c).map(|layer| layer.id), Some(b));
        // `d` is clipped to the folder as a whole, not to a layer inside it.
        assert_eq!(doc.clip_base(d).map(|layer| layer.id), Some(folder));
        // The bottom layer of a folder has nothing to clip to.
        doc.props_mut(b).unwrap().clip = true;
        assert_eq!(doc.clip_base(b).map(|layer| layer.id), None);
        let _ = a;
    }

    #[test]
    fn nesting_depth_is_limited() {
        let mut doc = Document::new(10, 10).unwrap();
        let mut parent = None;
        for level in 0..=Document::MAX_FOLDER_DEPTH {
            let mut folder = doc.new_folder();
            folder.parent = parent;
            // Each folder goes directly below its parent's header.
            let index = parent.and_then(|id| doc.index_of(id)).unwrap_or(doc.layers().len());
            let fits = doc.insert(index, folder.clone());
            assert_eq!(fits, level < Document::MAX_FOLDER_DEPTH, "level {level}");
            parent = Some(folder.id);
        }
    }

    #[test]
    fn stored_trees_are_validated() {
        let (doc, [a, _, _, folder, _]) = with_folder();
        let layers = doc.layers().to_vec();
        assert!(Document::from_parts(10, 10, [1.0; 3], layers.clone(), a).is_ok());
        // Contents separated from their folder.
        let mut broken = layers.clone();
        broken.swap(0, 1);
        assert!(matches!(
            Document::from_parts(10, 10, [1.0; 3], broken, a),
            Err(DocumentError::BadLayerTree(_))
        ));
        // Only folders: nothing to paint on.
        let only_folder: Vec<Layer> = layers.into_iter().filter(|layer| layer.id == folder).collect();
        assert_eq!(Document::from_parts(10, 10, [1.0; 3], only_folder, folder), Err(DocumentError::NoLayers));
    }
}
