//! Document model, edit history and view math. No GPU, window or UI
//! dependencies.

mod document;
mod filter;
mod geometry;
pub mod gradient;
pub mod guides;
pub mod history;
mod mask;
pub mod palette;
mod shape;
pub mod view;

pub use document::{BlendMode, Document, DocumentError, Layer, LayerId, LayerKind, LayerProps};
pub use filter::Filter;
pub use geometry::Rect;
pub use gradient::{Gradient, GradientStop};
pub use guides::{Guides, Ruler, RulerKind, Symmetry, SymmetryKind};
pub use history::{Edit, History, PixelStore, Snapshot};
pub use mask::{painted_bounds, Mask};
pub use palette::Palette;
pub use shape::{Shape, ShapeKind};
pub use view::ViewTransform;
