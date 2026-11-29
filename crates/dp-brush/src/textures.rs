//! Greyscale images brushes use as their tip or as the paper they paint
//! on. They are generated when the program starts, so nothing is shipped
//! as an image file.

use std::f32::consts::TAU;

/// Side of every brush texture, in pixels.
pub const TEXTURE_SIDE: usize = 256;

pub(crate) const TIP_BRISTLES: u64 = 1;
pub(crate) const TIP_CHARCOAL: u64 = 2;
pub(crate) const TIP_SPONGE: u64 = 3;
pub(crate) const TIP_SPLATTER: u64 = 4;
pub(crate) const PAPER_FINE: u64 = 101;
pub(crate) const PAPER_CANVAS: u64 = 102;
pub(crate) const PAPER_ROUGH: u64 = 103;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextureUse {
    /// The shape of a dab: 255 where it paints fully.
    Tip,
    /// A repeating pattern: 255 where paint takes fully.
    Paper,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrushTexture {
    /// Never 0, and never reused for a different image.
    pub id: u64,
    /// Display name. Spanish until translations arrive.
    pub name: String,
    pub used_as: TextureUse,
    /// `TEXTURE_SIDE` × `TEXTURE_SIDE` bytes, row by row.
    pub pixels: Vec<u8>,
}

fn hash(x: u32, y: u32, seed: u32) -> f32 {
    let mut h = x.wrapping_mul(0x85eb_ca6b) ^ y.wrapping_mul(0xc2b2_ae35) ^ seed.wrapping_mul(0x27d4_eb2f);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^= h >> 15;
    (h >> 8) as f32 / (1u32 << 24) as f32
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Smooth noise in 0..1 with `cells` lattice cells across the texture. It
/// repeats seamlessly at the texture's edges.
fn noise(x: f32, y: f32, cells: (u32, u32), seed: u32) -> f32 {
    let side = TEXTURE_SIDE as f32;
    let (fx, fy) = (x / side * cells.0 as f32, y / side * cells.1 as f32);
    let (ix, iy) = (fx.floor(), fy.floor());
    let (tx, ty) = (smoothstep(0.0, 1.0, fx - ix), smoothstep(0.0, 1.0, fy - iy));
    let at =
        |dx: u32, dy: u32| hash((ix as u32 + dx) % cells.0.max(1), (iy as u32 + dy) % cells.1.max(1), seed);
    let top = at(0, 0) + (at(1, 0) - at(0, 0)) * tx;
    let bottom = at(0, 1) + (at(1, 1) - at(0, 1)) * tx;
    top + (bottom - top) * ty
}

/// Builds a texture from a function of the pixel position. For tips the
/// function also gets the position relative to the centre, in -1..1.
fn build(
    id: u64,
    name: &str,
    used_as: TextureUse,
    value: impl Fn(f32, f32, f32, f32) -> f32,
) -> BrushTexture {
    let side = TEXTURE_SIDE;
    let mut pixels = Vec::with_capacity(side * side);
    for y in 0..side {
        for x in 0..side {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let (u, v) = (px / side as f32 * 2.0 - 1.0, py / side as f32 * 2.0 - 1.0);
            pixels.push((value(px, py, u, v).clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
    BrushTexture { id, name: name.to_owned(), used_as, pixels }
}

/// Random blobs inside the unit disc: centre, radius.
fn blobs(count: u32, seed: u32, reach: f32, radius: std::ops::Range<f32>) -> Vec<(f32, f32, f32)> {
    (0..count)
        .map(|index| {
            let angle = hash(index, 0, seed) * TAU;
            // The square root spreads the blobs evenly over the disc.
            let distance = hash(index, 1, seed).sqrt() * reach;
            let size = radius.start + (radius.end - radius.start) * hash(index, 2, seed);
            (angle.cos() * distance, angle.sin() * distance, size)
        })
        .collect()
}

/// The textures every installation has.
pub fn builtin_textures() -> &'static [BrushTexture] {
    static TEXTURES: std::sync::OnceLock<Vec<BrushTexture>> = std::sync::OnceLock::new();
    TEXTURES.get_or_init(generate)
}

fn generate() -> Vec<BrushTexture> {
    // Fully transparent a little before the edge, so a tip never shows the
    // square it is drawn in.
    let disc = |u: f32, v: f32, soft: f32| smoothstep(0.96, 0.96 - soft, (u * u + v * v).sqrt());
    let sponge = blobs(60, 7, 0.75, 0.08..0.24);
    let splatter = blobs(34, 11, 0.9, 0.015..0.11);
    vec![
        build(TIP_BRISTLES, "Cerdas", TextureUse::Tip, |x, y, u, v| {
            // Strands run along x; each has its own strength and gaps.
            let strand = noise(0.0, y, (1, 48), 1);
            let gaps = noise(x, y, (5, 48), 2);
            disc(u, v, 0.12) * smoothstep(0.3, 0.55, strand) * smoothstep(0.15, 0.45, gaps)
        }),
        build(TIP_CHARCOAL, "Carboncillo", TextureUse::Tip, |x, y, u, v| {
            let grain = noise(x, y, (40, 40), 3) * 0.6 + noise(x, y, (90, 90), 4) * 0.4;
            disc(u, v, 0.35) * smoothstep(0.3, 0.62, grain)
        }),
        build(TIP_SPONGE, "Esponja", TextureUse::Tip, move |x, y, u, v| {
            let cover = sponge.iter().fold(0.0f32, |cover, (cx, cy, radius)| {
                let distance = ((u - cx).powi(2) + (v - cy).powi(2)).sqrt();
                cover.max(smoothstep(*radius, radius * 0.4, distance))
            });
            cover * (0.55 + 0.45 * smoothstep(0.25, 0.6, noise(x, y, (56, 56), 5)))
        }),
        build(TIP_SPLATTER, "Salpicadura", TextureUse::Tip, move |_, _, u, v| {
            splatter.iter().fold(0.0f32, |cover, (cx, cy, radius)| {
                let distance = ((u - cx).powi(2) + (v - cy).powi(2)).sqrt();
                cover.max(smoothstep(*radius, radius * 0.8, distance))
            })
        }),
        build(PAPER_FINE, "Grano fino", TextureUse::Paper, |x, y, _, _| {
            let grain = noise(x, y, (128, 128), 6) * 0.6 + noise(x, y, (64, 64), 7) * 0.4;
            smoothstep(0.2, 0.8, grain)
        }),
        build(PAPER_CANVAS, "Lienzo", TextureUse::Paper, |x, y, _, _| {
            // Threads eight pixels apart, crossing over and under.
            let across = (x / 8.0 * TAU * 0.5).sin().abs();
            let down = (y / 8.0 * TAU * 0.5).sin().abs();
            let over = ((x / 8.0).floor() + (y / 8.0).floor()) as i64 % 2 == 0;
            let weave = if over { across * 0.75 + down * 0.25 } else { down * 0.75 + across * 0.25 };
            weave * 0.85 + noise(x, y, (128, 128), 8) * 0.15
        }),
        build(PAPER_ROUGH, "Rugoso", TextureUse::Paper, |x, y, _, _| {
            let grain = noise(x, y, (24, 24), 9) * 0.55 + noise(x, y, (56, 56), 10) * 0.45;
            smoothstep(0.3, 0.7, grain)
        }),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn textures_are_well_formed_and_distinct() {
        let textures = builtin_textures();
        for (index, texture) in textures.iter().enumerate() {
            assert_ne!(texture.id, 0);
            assert_eq!(texture.pixels.len(), TEXTURE_SIDE * TEXTURE_SIDE, "{}", texture.name);
            assert!(textures[index + 1..].iter().all(|other| other.id != texture.id));
            // Each has both light and dark: none is blank.
            let (min, max) = texture.pixels.iter().fold((255, 0), |(lo, hi), p| (lo.min(*p), hi.max(*p)));
            assert!(min < 60 && max > 200, "{}: {min}..{max}", texture.name);
        }
    }

    #[test]
    fn tips_fade_out_before_their_edges() {
        let side = TEXTURE_SIDE;
        for texture in builtin_textures().iter().filter(|t| t.used_as == TextureUse::Tip) {
            let edge = (0..side).flat_map(|i| [i, (side - 1) * side + i, i * side, i * side + side - 1]);
            assert!(edge.map(|index| texture.pixels[index]).all(|p| p == 0), "{}", texture.name);
        }
    }

    #[test]
    fn papers_tile_seamlessly() {
        let side = TEXTURE_SIDE;
        for texture in builtin_textures().iter().filter(|t| t.used_as == TextureUse::Paper) {
            // Across the wrap the pattern changes no faster than inside it.
            let step =
                |a: usize, b: usize| (i32::from(texture.pixels[a]) - i32::from(texture.pixels[b])).abs();
            let inside = (0..side).map(|y| step(y * side + 127, y * side + 128)).max().unwrap();
            let wrap = (0..side).map(|y| step(y * side + side - 1, y * side)).max().unwrap();
            assert!(wrap <= inside + 40, "{}: {wrap} vs {inside}", texture.name);
        }
    }

    #[test]
    fn textures_are_deterministic() {
        assert_eq!(generate(), generate());
    }
}
