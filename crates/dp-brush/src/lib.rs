//! Brush engine: turns pointer positions and pressure into dabs.
//!
//! This crate is pure CPU logic with no GPU dependency, so strokes are
//! deterministic and testable.

use std::f32::consts::TAU;

use glam::Vec2;
use serde::{Deserialize, Serialize};

mod library;
mod presets;
mod textures;

pub use library::{BrushLibrary, LibraryError};
pub use presets::{presets, BrushPreset};
pub use textures::{
    builtin_textures, custom_textures, register_texture, texture_exists, texture_list, textures_generation,
    BrushTexture, TextureError, TextureUse, MAX_CUSTOM_TEXTURES, TEXTURE_SIDE,
};

/// One stamp of the brush tip, in canvas pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dab {
    pub center: Vec2,
    pub radius: f32,
    /// Opacity of this single dab, 0..=1.
    pub flow: f32,
    /// 0 = fully soft edge, 1 = hard edge.
    pub hardness: f32,
    /// Turn of the tip in radians, clockwise on screen.
    pub angle: f32,
    /// Height of the tip as a fraction of its width.
    pub roundness: f32,
}

impl Dab {
    /// A round, unturned dab.
    pub fn round(center: Vec2, radius: f32, flow: f32, hardness: f32) -> Self {
        Self { center, radius, flow, hardness, angle: 0.0, roundness: 1.0 }
    }
}

/// The outline of the brush tip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BrushTip {
    #[default]
    Round,
    Square,
    /// One of the [`BrushTexture`]s, by its id.
    Texture(u64),
}

/// What a brush does to the layer where it passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BrushKind {
    /// Adds paint, or removes it when erasing.
    #[default]
    Paint,
    /// Softens what is already there.
    Blur,
    /// Drags the existing paint along the stroke.
    Smudge,
}

/// Every field has a default, so brushes saved by an older version still
/// load.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrushParams {
    pub kind: BrushKind,
    /// Diameter in canvas pixels at full pressure.
    pub size: f32,
    /// Diameter at zero pressure, as a fraction of `size`.
    pub min_size_ratio: f32,
    /// Distance between dabs as a fraction of the current diameter.
    pub spacing: f32,
    /// Opacity of each dab. Overlapping dabs build up.
    pub flow: f32,
    /// Ceiling for the opacity of the whole stroke, however much it overlaps
    /// itself. Applied when the stroke is composited, not per dab.
    pub opacity: f32,
    pub hardness: f32,
    pub pressure_affects_size: bool,
    pub pressure_affects_flow: bool,
    /// Exponent applied to pressure: below 1 the brush responds to a light
    /// touch, above 1 it needs a firmer hand.
    pub pressure_gamma: f32,
    /// 0 = follow the pointer exactly, 1 = heaviest smoothing.
    pub stabilizer: f32,
    /// Removes paint instead of adding it.
    pub erase: bool,
    pub tip: BrushTip,
    /// Height of the tip as a fraction of its width.
    pub roundness: f32,
    /// Turn of the tip in radians, clockwise on screen.
    pub angle: f32,
    /// The tip turns to face the way the stroke is going.
    pub follow_direction: bool,
    /// Random turn of each dab, as a fraction of a full turn.
    pub angle_jitter: f32,
    /// Random shrinking of each dab, as a fraction of its size.
    pub size_jitter: f32,
    /// How far dabs stray from the stroke, as a fraction of the diameter.
    pub scatter: f32,
    /// Id of the [`BrushTexture`] used as paper, or 0 for none.
    pub paper: u64,
    /// How strongly the paper shows through the paint.
    pub grain: f32,
    /// Size of the paper pattern; 1 shows it pixel for pixel.
    pub paper_scale: f32,
}

impl Default for BrushParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl BrushParams {
    pub const DEFAULT: Self = Self {
        kind: BrushKind::Paint,
        size: 12.0,
        min_size_ratio: 0.1,
        spacing: 0.1,
        flow: 1.0,
        opacity: 1.0,
        hardness: 0.8,
        pressure_affects_size: true,
        pressure_affects_flow: false,
        pressure_gamma: 1.0,
        stabilizer: 0.0,
        erase: false,
        tip: BrushTip::Round,
        roundness: 1.0,
        angle: 0.0,
        follow_direction: false,
        angle_jitter: 0.0,
        size_jitter: 0.0,
        scatter: 0.0,
        paper: 0,
        grain: 0.0,
        paper_scale: 1.0,
    };
    pub const SIZE_RANGE: std::ops::RangeInclusive<f32> = 1.0..=500.0;
    pub const ROUNDNESS_RANGE: std::ops::RangeInclusive<f32> = 0.05..=1.0;
    pub const PAPER_SCALE_RANGE: std::ops::RangeInclusive<f32> = 0.25..=8.0;

    const MIN_RADIUS: f32 = 0.25;
    const MIN_STEP: f32 = 0.25;
    /// Share of the remaining distance covered per sample at full stabilizer.
    const MIN_FOLLOW: f32 = 0.04;

    fn dab(&self, center: Vec2, pressure: f32) -> Dab {
        let pressure = pressure.clamp(0.0, 1.0).powf(self.pressure_gamma.max(0.01));
        let size_scale = if self.pressure_affects_size {
            self.min_size_ratio + (1.0 - self.min_size_ratio) * pressure
        } else {
            1.0
        };
        let flow_scale = if self.pressure_affects_flow { pressure } else { 1.0 };
        Dab {
            center,
            radius: (self.size * 0.5 * size_scale).max(Self::MIN_RADIUS),
            flow: (self.flow * flow_scale).clamp(0.0, 1.0),
            hardness: self.hardness.clamp(0.0, 1.0),
            angle: self.angle,
            roundness: self.roundness.clamp(*Self::ROUNDNESS_RANGE.start(), *Self::ROUNDNESS_RANGE.end()),
        }
    }

    /// Brings every value into the range the engine can work with. Brushes
    /// read from a file may hold anything.
    pub fn sanitized(mut self) -> Self {
        let unit = |value: f32| if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
        let within = |value: f32, range: &std::ops::RangeInclusive<f32>, fallback: f32| {
            if value.is_finite() {
                value.clamp(*range.start(), *range.end())
            } else {
                fallback
            }
        };
        self.size = within(self.size, &Self::SIZE_RANGE, Self::DEFAULT.size);
        self.spacing = within(self.spacing, &(0.01..=4.0), Self::DEFAULT.spacing);
        self.pressure_gamma = within(self.pressure_gamma, &(0.25..=4.0), 1.0);
        self.roundness = within(self.roundness, &Self::ROUNDNESS_RANGE, 1.0);
        self.paper_scale = within(self.paper_scale, &Self::PAPER_SCALE_RANGE, 1.0);
        self.scatter = within(self.scatter, &(0.0..=4.0), 0.0);
        self.angle = if self.angle.is_finite() { self.angle.rem_euclid(TAU) } else { 0.0 };
        for value in [
            &mut self.min_size_ratio,
            &mut self.flow,
            &mut self.opacity,
            &mut self.hardness,
            &mut self.stabilizer,
            &mut self.angle_jitter,
            &mut self.size_jitter,
            &mut self.grain,
        ] {
            *value = unit(*value);
        }
        self
    }

    /// Whether dabs differ from one another at random.
    fn is_random(&self) -> bool {
        self.angle_jitter > 0.0 || self.size_jitter > 0.0 || self.scatter > 0.0
    }

    fn step_for(&self, radius: f32) -> f32 {
        (radius * 2.0 * self.spacing).max(Self::MIN_STEP)
    }

    /// How far the smoothed point moves towards the pointer per sample.
    fn follow(&self) -> f32 {
        1.0 - (1.0 - Self::MIN_FOLLOW) * self.stabilizer.clamp(0.0, 1.0)
    }
}

/// Generates the dabs of a single stroke.
///
/// With the stabilizer on, the drawn point trails the pointer along a
/// smoothed path; [`StrokeBuilder::finish`] closes the remaining gap.
#[derive(Debug, Clone)]
pub struct StrokeBuilder {
    params: BrushParams,
    last_pos: Vec2,
    last_pressure: f32,
    /// Distance left to travel from `last_pos` before the next dab.
    until_next: f32,
    /// Latest raw pointer position and pressure.
    target: (Vec2, f32),
    /// State of the generator behind the random variations.
    random: u32,
}

impl StrokeBuilder {
    /// Starts a stroke, emitting its first dab.
    pub fn begin(params: BrushParams, pos: Vec2, pressure: f32, out: &mut Vec<Dab>) -> Self {
        // Seeded by where the stroke begins: the same stroke always comes
        // out the same, which undo, shapes and tests rely on.
        let seed = pos.x.to_bits().rotate_left(13) ^ pos.y.to_bits() ^ 0x9e37_79b9;
        let mut builder = Self {
            params,
            last_pos: pos,
            last_pressure: pressure,
            until_next: 0.0,
            target: (pos, pressure),
            random: seed.max(1),
        };
        let radius = builder.emit(pos, pressure, Vec2::ZERO, out);
        builder.until_next = params.step_for(radius);
        builder
    }

    /// A random number in 0..1.
    fn random(&mut self) -> f32 {
        // xorshift32
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        (self.random >> 8) as f32 / (1u32 << 24) as f32
    }

    /// Adds the dab at `center`, with the brush's random variations, and
    /// returns the radius the spacing is measured by.
    fn emit(&mut self, center: Vec2, pressure: f32, direction: Vec2, out: &mut Vec<Dab>) -> f32 {
        let params = self.params;
        let mut dab = params.dab(center, pressure);
        let radius = dab.radius;
        if params.follow_direction && direction != Vec2::ZERO {
            dab.angle += direction.to_angle();
        }
        if params.is_random() {
            dab.radius = (radius * (1.0 - params.size_jitter * self.random())).max(BrushParams::MIN_RADIUS);
            dab.angle += (self.random() - 0.5) * TAU * params.angle_jitter;
            let stray = Vec2::from_angle(self.random() * TAU) * self.random();
            dab.center += stray * params.scatter * radius * 2.0;
        }
        out.push(dab);
        radius
    }

    pub fn params(&self) -> &BrushParams {
        &self.params
    }

    /// Feeds a new pointer sample, emitting evenly spaced dabs along the
    /// (possibly smoothed) path.
    pub fn extend(&mut self, pos: Vec2, pressure: f32, out: &mut Vec<Dab>) {
        self.target = (pos, pressure);
        let follow = self.params.follow();
        let smoothed_pos = self.last_pos + (pos - self.last_pos) * follow;
        let smoothed_pressure = self.last_pressure + (pressure - self.last_pressure) * follow;
        self.line_to(smoothed_pos, smoothed_pressure, out);
    }

    /// Ends the stroke where the pointer actually lifted.
    pub fn finish(mut self, out: &mut Vec<Dab>) {
        let (pos, pressure) = self.target;
        self.line_to(pos, pressure, out);
    }

    fn line_to(&mut self, pos: Vec2, pressure: f32, out: &mut Vec<Dab>) {
        let delta = pos - self.last_pos;
        let length = delta.length();
        if !length.is_finite() {
            return;
        }
        let mut travelled = 0.0;
        while length - travelled >= self.until_next {
            travelled += self.until_next;
            let t = travelled / length;
            let radius = self.emit(
                self.last_pos + delta * t,
                self.last_pressure + (pressure - self.last_pressure) * t,
                delta,
                out,
            );
            self.until_next = self.params.step_for(radius);
        }
        self.until_next -= length - travelled;
        self.last_pos = pos;
        self.last_pressure = pressure;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec2;

    fn fixed(size: f32, spacing: f32) -> BrushParams {
        BrushParams { size, spacing, pressure_affects_size: false, ..Default::default() }
    }

    #[test]
    fn begin_emits_one_dab() {
        let mut out = Vec::new();
        StrokeBuilder::begin(fixed(10.0, 0.5), vec2(3.0, 4.0), 1.0, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].center, vec2(3.0, 4.0));
        assert_eq!(out[0].radius, 5.0);
    }

    #[test]
    fn dabs_are_evenly_spaced() {
        let mut out = Vec::new();
        let mut s = StrokeBuilder::begin(fixed(10.0, 0.5), Vec2::ZERO, 1.0, &mut out);
        s.extend(vec2(22.0, 0.0), 1.0, &mut out);
        let xs: Vec<f32> = out.iter().map(|d| d.center.x).collect();
        assert_eq!(xs, vec![0.0, 5.0, 10.0, 15.0, 20.0]);
    }

    #[test]
    fn spacing_carries_across_segments() {
        // Many tiny moves must produce the same dabs as one long move.
        let mut one = Vec::new();
        let mut s = StrokeBuilder::begin(fixed(10.0, 0.5), Vec2::ZERO, 1.0, &mut one);
        // End between two dab positions so rounding cannot change the count.
        s.extend(vec2(42.0, 0.0), 1.0, &mut one);

        let mut many = Vec::new();
        let mut s = StrokeBuilder::begin(fixed(10.0, 0.5), Vec2::ZERO, 1.0, &mut many);
        for i in 1..=420 {
            s.extend(vec2(i as f32 * 0.1, 0.0), 1.0, &mut many);
        }
        assert_eq!(one.len(), many.len());
        for (a, b) in one.iter().zip(&many) {
            assert!((a.center - b.center).length() < 1e-2);
        }
    }

    #[test]
    fn stationary_pointer_adds_nothing() {
        let mut out = Vec::new();
        let mut s = StrokeBuilder::begin(fixed(10.0, 0.5), vec2(1.0, 1.0), 1.0, &mut out);
        s.extend(vec2(1.0, 1.0), 1.0, &mut out);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn pressure_scales_radius() {
        let params = BrushParams { size: 20.0, min_size_ratio: 0.0, ..Default::default() };
        let mut out = Vec::new();
        let mut s = StrokeBuilder::begin(params, Vec2::ZERO, 0.0, &mut out);
        s.extend(vec2(100.0, 0.0), 1.0, &mut out);
        assert!(out.len() > 10);
        assert!(out.windows(2).all(|w| w[1].radius >= w[0].radius));
        assert!(out.last().unwrap().radius > 9.0);
    }

    #[test]
    fn tiny_brush_cannot_explode_dab_count() {
        let params = BrushParams { size: 0.0, spacing: 0.0, ..Default::default() };
        let mut out = Vec::new();
        let mut s = StrokeBuilder::begin(params, Vec2::ZERO, 0.0, &mut out);
        s.extend(vec2(100.0, 0.0), 0.0, &mut out);
        assert!(out.len() <= 401);
    }

    #[test]
    fn pressure_gamma_reshapes_response() {
        let base = BrushParams { size: 100.0, min_size_ratio: 0.0, ..Default::default() };
        let radius = |gamma: f32| BrushParams { pressure_gamma: gamma, ..base }.dab(Vec2::ZERO, 0.25).radius;
        assert!((radius(1.0) - 12.5).abs() < 1e-3);
        assert!((radius(0.5) - 25.0).abs() < 1e-3);
        assert!((radius(2.0) - 3.125).abs() < 1e-3);
    }

    #[test]
    fn stabilizer_smooths_jitter() {
        // A horizontal line with alternating vertical noise.
        let run = |stabilizer: f32| {
            let params = BrushParams { stabilizer, ..fixed(4.0, 0.25) };
            let mut out = Vec::new();
            let mut s = StrokeBuilder::begin(params, Vec2::ZERO, 1.0, &mut out);
            for i in 1..=200 {
                let noise = if i % 2 == 0 { 3.0 } else { -3.0 };
                s.extend(vec2(i as f32 * 2.0, noise), 1.0, &mut out);
            }
            out.iter().map(|d| d.center.y.abs()).fold(0.0, f32::max)
        };
        assert!(run(0.0) > 2.9);
        assert!(run(0.8) < 1.0);
    }

    #[test]
    fn finish_reaches_the_pointer() {
        let params = BrushParams { stabilizer: 1.0, ..fixed(4.0, 0.25) };
        let mut out = Vec::new();
        let mut s = StrokeBuilder::begin(params, Vec2::ZERO, 1.0, &mut out);
        s.extend(vec2(100.0, 0.0), 1.0, &mut out);
        // Heavily stabilized: the stroke lags far behind the pointer...
        assert!(out.last().unwrap().center.x < 10.0);
        s.finish(&mut out);
        // ...until the pen lifts.
        assert!(out.last().unwrap().center.x > 99.0);
    }

    #[test]
    fn tip_follows_the_stroke_and_varies_at_random() {
        let params = BrushParams { follow_direction: true, ..fixed(10.0, 0.5) };
        let mut out = Vec::new();
        let mut s = StrokeBuilder::begin(params, Vec2::ZERO, 1.0, &mut out);
        s.extend(vec2(0.0, 40.0), 1.0, &mut out);
        assert!((out.last().unwrap().angle - std::f32::consts::FRAC_PI_2).abs() < 1e-4);

        let random = BrushParams { angle_jitter: 1.0, size_jitter: 0.5, scatter: 1.0, ..fixed(10.0, 0.5) };
        let run = || {
            let mut out = Vec::new();
            let mut s = StrokeBuilder::begin(random, vec2(3.0, 7.0), 1.0, &mut out);
            s.extend(vec2(200.0, 7.0), 1.0, &mut out);
            out
        };
        let dabs = run();
        // Spacing ignores the variations, so the count is that of a plain stroke.
        assert_eq!(dabs.len(), 40);
        assert!(dabs.iter().all(|d| (2.5..=5.0).contains(&d.radius)));
        assert!(dabs.iter().all(|d| (d.center.y - 7.0).abs() <= 10.0));
        assert!(dabs.iter().any(|d| (d.center.y - 7.0).abs() > 2.0));
        assert!(dabs.windows(2).any(|w| w[0].angle != w[1].angle));
        // The same stroke comes out the same every time.
        assert_eq!(dabs, run());
    }

    #[test]
    fn sanitized_tames_wild_values() {
        let wild = BrushParams {
            size: f32::NAN,
            spacing: -3.0,
            flow: 9.0,
            roundness: 0.0,
            paper_scale: f32::INFINITY,
            ..Default::default()
        };
        let tame = wild.sanitized();
        assert_eq!(tame.size, BrushParams::DEFAULT.size);
        assert_eq!((tame.spacing, tame.flow, tame.roundness, tame.paper_scale), (0.01, 1.0, 0.05, 1.0));
        assert_eq!(BrushParams::DEFAULT.sanitized(), BrushParams::DEFAULT);
    }

    #[test]
    fn presets_are_sane() {
        let all = presets();
        assert!(all.len() >= 7);
        let textures = builtin_textures();
        for preset in &all {
            if let BrushTip::Texture(id) = preset.params.tip {
                assert!(
                    textures.iter().any(|t| t.id == id && t.used_as == TextureUse::Tip),
                    "{}",
                    preset.name
                );
            }
            let paper = preset.params.paper;
            assert!(paper == 0 || textures.iter().any(|t| t.id == paper && t.used_as == TextureUse::Paper));
            assert_eq!(preset.params, preset.params.sanitized(), "{}", preset.name);
        }
        assert_eq!(all.iter().filter(|p| p.params.kind == BrushKind::Blur).count(), 1);
        assert_eq!(all.iter().filter(|p| p.params.kind == BrushKind::Smudge).count(), 1);
        assert_eq!(all.iter().filter(|p| p.params.erase).count(), 1);
        for preset in all {
            let p = preset.params;
            assert!(p.size > 0.0 && p.spacing > 0.0, "{}", preset.name);
            assert!((0.0..=1.0).contains(&p.flow) && (0.0..=1.0).contains(&p.opacity), "{}", preset.name);
        }
    }
}
