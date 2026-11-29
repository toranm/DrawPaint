use serde::{Deserialize, Serialize};

use crate::textures::{PAPER_CANVAS, PAPER_FINE, TIP_BRISTLES, TIP_CHARCOAL, TIP_SPONGE};
use crate::{BrushKind, BrushParams, BrushTip};

/// A named starting point for the brush settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrushPreset {
    /// Display name. Built-in names are Spanish until translations arrive.
    pub name: String,
    pub params: BrushParams,
}

/// The built-in brushes.
pub fn presets() -> Vec<BrushPreset> {
    const BASE: BrushParams = BrushParams::DEFAULT;
    vec![
        // Crisp inking line whose width follows pressure.
        BrushPreset {
            name: "Pluma".to_owned(),
            params: BrushParams { size: 10.0, min_size_ratio: 0.05, hardness: 0.95, stabilizer: 0.4, ..BASE },
        },
        // Thin, slightly soft line that darkens with pressure.
        BrushPreset {
            name: "L\u{e1}piz".to_owned(),
            params: BrushParams {
                size: 5.0,
                min_size_ratio: 0.6,
                flow: 0.7,
                hardness: 0.5,
                pressure_affects_flow: true,
                ..BASE
            },
        },
        // Large, fully soft tip that builds up slowly.
        BrushPreset {
            name: "Aer\u{f3}grafo".to_owned(),
            params: BrushParams {
                size: 120.0,
                min_size_ratio: 1.0,
                spacing: 0.05,
                flow: 0.08,
                hardness: 0.0,
                pressure_affects_size: false,
                pressure_affects_flow: true,
                ..BASE
            },
        },
        // Flat, translucent stroke that does not darken where it overlaps itself.
        BrushPreset {
            name: "Rotulador".to_owned(),
            params: BrushParams {
                size: 30.0,
                min_size_ratio: 1.0,
                opacity: 0.5,
                hardness: 0.9,
                pressure_affects_size: false,
                ..BASE
            },
        },
        BrushPreset {
            name: "Borrador".to_owned(),
            params: BrushParams { size: 40.0, min_size_ratio: 0.3, hardness: 0.9, erase: true, ..BASE },
        },
        // Pushes paint along the stroke; pressing harder drags it further.
        BrushPreset {
            name: "Difumino".to_owned(),
            params: BrushParams {
                kind: BrushKind::Smudge,
                size: 40.0,
                min_size_ratio: 1.0,
                spacing: 0.08,
                flow: 0.7,
                hardness: 0.3,
                pressure_affects_size: false,
                pressure_affects_flow: true,
                ..BASE
            },
        },
        // Softens edges and detail where it passes.
        BrushPreset {
            name: "Desenfoque".to_owned(),
            params: BrushParams {
                kind: BrushKind::Blur,
                size: 60.0,
                min_size_ratio: 1.0,
                flow: 0.5,
                hardness: 0.2,
                pressure_affects_size: false,
                pressure_affects_flow: true,
                ..BASE
            },
        },
        // Grainy stick that catches on the paper.
        BrushPreset {
            name: "Carboncillo".to_owned(),
            params: BrushParams {
                size: 28.0,
                min_size_ratio: 0.5,
                spacing: 0.12,
                flow: 0.55,
                pressure_affects_flow: true,
                tip: BrushTip::Texture(TIP_CHARCOAL),
                angle_jitter: 1.0,
                paper: PAPER_FINE,
                grain: 0.8,
                ..BASE
            },
        },
        // Streaky bristles that follow the stroke.
        BrushPreset {
            name: "Pincel seco".to_owned(),
            params: BrushParams {
                size: 40.0,
                min_size_ratio: 0.6,
                spacing: 0.04,
                flow: 0.35,
                pressure_affects_flow: true,
                tip: BrushTip::Texture(TIP_BRISTLES),
                follow_direction: true,
                paper: PAPER_CANVAS,
                grain: 0.5,
                paper_scale: 2.0,
                ..BASE
            },
        },
        // Scattered blotches for foliage, clouds and texture.
        BrushPreset {
            name: "Esponja".to_owned(),
            params: BrushParams {
                size: 60.0,
                min_size_ratio: 0.7,
                spacing: 0.35,
                flow: 0.5,
                pressure_affects_flow: true,
                tip: BrushTip::Texture(TIP_SPONGE),
                angle_jitter: 1.0,
                size_jitter: 0.4,
                scatter: 0.35,
                ..BASE
            },
        },
        // Flat nib held at an angle: thick one way, thin the other.
        BrushPreset {
            name: "Caligraf\u{ed}a".to_owned(),
            params: BrushParams {
                size: 24.0,
                min_size_ratio: 0.5,
                spacing: 0.04,
                hardness: 0.95,
                stabilizer: 0.3,
                roundness: 0.2,
                angle: std::f32::consts::FRAC_PI_4 * 7.0,
                ..BASE
            },
        },
    ]
}
