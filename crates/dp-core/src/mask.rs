//! Per-pixel coverage masks: selections and the areas found by flood fill.

use glam::Vec2;

use crate::Rect;

/// One byte of coverage per canvas pixel: 0 is outside, 255 fully inside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mask {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Mask {
    /// An empty mask.
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, data: vec![0; width as usize * height as usize] }
    }

    pub fn full(width: u32, height: u32) -> Self {
        Self { width, height, data: vec![255; width as usize * height as usize] }
    }

    /// Covers `rect`, clipped to the mask.
    pub fn from_rect(width: u32, height: u32, rect: Rect) -> Self {
        let mut mask = Self::new(width, height);
        let x1 = (rect.x + rect.width).min(width);
        for y in rect.y.min(height)..(rect.y + rect.height).min(height) {
            let row = (y * width) as usize;
            mask.data[row + rect.x.min(width) as usize..row + x1 as usize].fill(255);
        }
        mask
    }

    /// Covers the inside of a closed polygon (even-odd rule), testing pixel
    /// centres. Fewer than three points give an empty mask.
    pub fn from_polygon(width: u32, height: u32, points: &[Vec2]) -> Self {
        let mut mask = Self::new(width, height);
        if points.len() < 3 {
            return mask;
        }
        let mut crossings = Vec::new();
        for y in 0..height {
            let center_y = y as f32 + 0.5;
            crossings.clear();
            for (i, a) in points.iter().enumerate() {
                let b = points[(i + 1) % points.len()];
                // Half-open on Y so a vertex shared by two edges counts once.
                if (a.y <= center_y) != (b.y <= center_y) {
                    crossings.push(a.x + (center_y - a.y) / (b.y - a.y) * (b.x - a.x));
                }
            }
            crossings.sort_by(f32::total_cmp);
            let row = (y * width) as usize;
            for pair in crossings.chunks_exact(2) {
                // Pixels whose centre lies in [pair[0], pair[1]).
                let start = (pair[0] - 0.5).ceil().clamp(0.0, width as f32) as usize;
                let end = (pair[1] - 0.5).ceil().clamp(0.0, width as f32) as usize;
                if start < end {
                    mask.data[row + start..row + end].fill(255);
                }
            }
        }
        mask
    }

    /// The pixels connected to `seed` whose colour is within `tolerance` of
    /// the seed's, on every RGBA channel. `pixels` is RGBA8 of the mask's
    /// size.
    pub fn flood(pixels: &[u8], width: u32, height: u32, seed: (u32, u32), tolerance: u8) -> Self {
        assert_eq!(pixels.len(), Rect::from_size(width, height).byte_len(), "pixels do not match the size");
        let mut mask = Self::new(width, height);
        if seed.0 >= width || seed.1 >= height {
            return mask;
        }
        let w = width as usize;
        let color_at = |x: usize, y: usize| -> [u8; 4] {
            let i = (y * w + x) * 4;
            [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
        };
        let target = color_at(seed.0 as usize, seed.1 as usize);
        let matches =
            |x: usize, y: usize| color_at(x, y).iter().zip(target).all(|(c, t)| c.abs_diff(t) <= tolerance);

        mask.fill_connected(seed, matches);
        mask
    }

    /// Like [`Mask::flood`], but the area does not escape through openings
    /// up to `gap` pixels wide in the lines around it, as happens with line
    /// art whose strokes do not quite meet.
    pub fn flood_closing_gaps(
        pixels: &[u8],
        width: u32,
        height: u32,
        seed: (u32, u32),
        tolerance: u8,
        gap: u32,
    ) -> Self {
        if gap == 0 || seed.0 >= width || seed.1 >= height {
            return Self::flood(pixels, width, height, seed, tolerance);
        }
        assert_eq!(pixels.len(), Rect::from_size(width, height).byte_len(), "pixels do not match the size");
        let w = width as usize;
        let at = (seed.1 as usize * w + seed.0 as usize) * 4;
        let target = [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]];
        // Everything of the clicked colour, connected or not.
        let mut similar = Self::new(width, height);
        for (covered, pixel) in similar.data.iter_mut().zip(pixels.chunks_exact(4)) {
            if pixel.iter().zip(target).all(|(c, t)| c.abs_diff(t) <= tolerance) {
                *covered = 255;
            }
        }
        // Pulled back from every line by half the gap, an opening that
        // narrow is shut, and the area inside it can be found on its own.
        let reach = gap.div_ceil(2);
        let mut shrunk = similar.clone();
        shrunk.invert();
        shrunk.grow(reach);
        shrunk.invert();
        if shrunk.get(seed.0, seed.1) == 0 {
            // Clicked somewhere too narrow to shut anything: an ordinary fill.
            return Self::flood(pixels, width, height, seed, tolerance);
        }
        let mut core = Self::new(width, height);
        core.fill_connected(seed, |x, y| shrunk.data[y * w + x] != 0);
        // Back out to the lines, staying on the clicked side of them.
        core.grow(reach);
        core.intersect(&similar);
        let mut area = Self::new(width, height);
        area.fill_connected(seed, |x, y| core.data[y * w + x] != 0);
        area
    }

    /// Covers the pixels connected to `seed` for which `matches` holds.
    fn fill_connected(&mut self, seed: (u32, u32), matches: impl Fn(usize, usize) -> bool) {
        let (w, h) = (self.width as usize, self.height as usize);
        let mask = self;
        // Scanline fill: each stack entry is a pixel whose whole horizontal
        // run gets filled at once.
        let mut stack = vec![(seed.0 as usize, seed.1 as usize)];
        while let Some((x, y)) = stack.pop() {
            if mask.data[y * w + x] != 0 || !matches(x, y) {
                continue;
            }
            let mut left = x;
            while left > 0 && mask.data[y * w + left - 1] == 0 && matches(left - 1, y) {
                left -= 1;
            }
            let mut right = x;
            while right + 1 < w && mask.data[y * w + right + 1] == 0 && matches(right + 1, y) {
                right += 1;
            }
            mask.data[y * w + left..=y * w + right].fill(255);
            for neighbour in [y.checked_sub(1), (y + 1 < h).then_some(y + 1)].into_iter().flatten() {
                // One seed per run of fillable pixels in the neighbouring row.
                let mut in_run = false;
                for nx in left..=right {
                    let fillable = mask.data[neighbour * w + nx] == 0 && matches(nx, neighbour);
                    if fillable && !in_run {
                        stack.push((nx, neighbour));
                    }
                    in_run = fillable;
                }
            }
        }
    }

    /// Coverage that fades from full at `start` to nothing at `end`: along
    /// the line between them, or outwards in circles around `start` when
    /// `radial`. Pixels before `start` are fully covered, pixels past `end`
    /// not at all.
    pub fn gradient(width: u32, height: u32, start: Vec2, end: Vec2, radial: bool) -> Self {
        let mut mask = Self::new(width, height);
        let axis = end - start;
        let length_squared = axis.length_squared();
        if length_squared <= f32::EPSILON {
            return mask;
        }
        for y in 0..height {
            let row = &mut mask.data[(y * width) as usize..][..width as usize];
            for (x, value) in row.iter_mut().enumerate() {
                let offset = Vec2::new(x as f32 + 0.5, y as f32 + 0.5) - start;
                let position = if radial {
                    (offset.length_squared() / length_squared).sqrt()
                } else {
                    offset.dot(axis) / length_squared
                };
                *value = ((1.0 - position.clamp(0.0, 1.0)) * 255.0).round() as u8;
            }
        }
        mask
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Row-major coverage bytes, one per pixel.
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    pub fn get(&self, x: u32, y: u32) -> u8 {
        self.data[(y * self.width + x) as usize]
    }

    pub fn is_empty(&self) -> bool {
        self.data.iter().all(|&v| v == 0)
    }

    /// Smallest rectangle containing all coverage, or an empty one.
    pub fn bounds(&self) -> Rect {
        let w = self.width as usize;
        let mut rows =
            self.data.chunks_exact(w.max(1)).enumerate().filter(|(_, row)| row.iter().any(|&v| v != 0));
        let Some((top, _)) = rows.next() else { return Rect::EMPTY };
        let bottom = rows.next_back().map_or(top, |(y, _)| y);
        let (mut left, mut right) = (w, 0);
        for row in self.data.chunks_exact(w).skip(top).take(bottom - top + 1) {
            if let Some(first) = row.iter().position(|&v| v != 0) {
                left = left.min(first);
                right = right.max(row.iter().rposition(|&v| v != 0).unwrap_or(first));
            }
        }
        Rect::new(left as u32, top as u32, (right - left + 1) as u32, (bottom - top + 1) as u32)
    }

    pub fn invert(&mut self) {
        for value in &mut self.data {
            *value = 255 - *value;
        }
    }

    /// Keeps only what both masks cover.
    pub fn intersect(&mut self, other: &Mask) {
        assert_eq!(self.size(), other.size(), "masks differ in size");
        for (value, other) in self.data.iter_mut().zip(&other.data) {
            *value = (u16::from(*value) * u16::from(*other) / 255) as u8;
        }
    }

    /// Adds everything `other` covers.
    pub fn union(&mut self, other: &Mask) {
        assert_eq!(self.size(), other.size(), "masks differ in size");
        for (value, other) in self.data.iter_mut().zip(&other.data) {
            *value = (*value).max(*other);
        }
    }

    /// Removes everything `other` covers.
    pub fn subtract(&mut self, other: &Mask) {
        assert_eq!(self.size(), other.size(), "masks differ in size");
        for (value, other) in self.data.iter_mut().zip(&other.data) {
            *value = (u16::from(*value) * u16::from(255 - *other) / 255) as u8;
        }
    }

    /// Grows the covered area by `radius` pixels in every direction, so a
    /// fill reaches under the antialiased edge of the lines around it.
    pub fn grow(&mut self, radius: u32) {
        if radius == 0 || self.data.is_empty() {
            return;
        }
        let (w, h, r) = (self.width as usize, self.height as usize, radius as usize);
        // A square neighbourhood maximum, done as two one-dimensional passes.
        let mut horizontal = vec![0u8; self.data.len()];
        for y in 0..h {
            let row = &self.data[y * w..(y + 1) * w];
            for x in 0..w {
                let window = &row[x.saturating_sub(r)..(x + r + 1).min(w)];
                horizontal[y * w + x] = window.iter().copied().max().unwrap_or(0);
            }
        }
        for y in 0..h {
            for x in 0..w {
                let rows = y.saturating_sub(r)..(y + r + 1).min(h);
                self.data[y * w + x] = rows.map(|ny| horizontal[ny * w + x]).max().unwrap_or(0);
            }
        }
    }

    /// Paints `color` (straight sRGB-encoded) over premultiplied RGBA8
    /// `pixels` wherever the mask covers. `pixels` holds `rect` of the canvas.
    ///
    /// With `alpha_lock`, only existing paint is recoloured and the pixels'
    /// transparency never changes.
    pub fn paint(&self, rect: Rect, pixels: &mut [u8], color: [f32; 3], opacity: f32, alpha_lock: bool) {
        self.for_each_covered(rect, pixels, |pixel, coverage| {
            let amount = coverage * opacity.clamp(0.0, 1.0);
            let alpha = f32::from(pixel[3]) / 255.0;
            let source_alpha = if alpha_lock { amount * alpha } else { amount };
            for (channel, color) in pixel[..3].iter_mut().zip(color) {
                let value = color * 255.0 * source_alpha + f32::from(*channel) * (1.0 - amount);
                *channel = value.round().clamp(0.0, 255.0) as u8;
            }
            if !alpha_lock {
                pixel[3] = ((amount + alpha * (1.0 - amount)) * 255.0).round() as u8;
            }
        });
    }

    /// Erases premultiplied RGBA8 `pixels` wherever the mask covers.
    pub fn erase(&self, rect: Rect, pixels: &mut [u8]) {
        self.for_each_covered(rect, pixels, |pixel, coverage| {
            for channel in pixel.iter_mut() {
                *channel = (f32::from(*channel) * (1.0 - coverage)).round() as u8;
            }
        });
    }

    /// Keeps premultiplied RGBA8 `pixels` only where the mask covers,
    /// clearing the rest: what is left is the masked part of the picture.
    pub fn retain(&self, rect: Rect, pixels: &mut [u8]) {
        assert_eq!(pixels.len(), rect.byte_len(), "pixels do not match their rectangle");
        assert!(rect.x + rect.width <= self.width && rect.y + rect.height <= self.height);
        for (row, y) in (rect.y..rect.y + rect.height).enumerate() {
            let mask_row = &self.data[(y * self.width + rect.x) as usize..][..rect.width as usize];
            let pixel_row = &mut pixels[row * rect.width as usize * 4..][..rect.width as usize * 4];
            for (pixel, &coverage) in pixel_row.chunks_exact_mut(4).zip(mask_row) {
                for channel in pixel.iter_mut() {
                    *channel = ((u16::from(*channel) * u16::from(coverage) + 127) / 255) as u8;
                }
            }
        }
    }

    fn for_each_covered(&self, rect: Rect, pixels: &mut [u8], mut apply: impl FnMut(&mut [u8], f32)) {
        assert_eq!(pixels.len(), rect.byte_len(), "pixels do not match their rectangle");
        assert!(rect.x + rect.width <= self.width && rect.y + rect.height <= self.height);
        for (row, y) in (rect.y..rect.y + rect.height).enumerate() {
            let mask_row = &self.data[(y * self.width + rect.x) as usize..][..rect.width as usize];
            let pixel_row = &mut pixels[row * rect.width as usize * 4..][..rect.width as usize * 4];
            for (pixel, &coverage) in pixel_row.chunks_exact_mut(4).zip(mask_row) {
                if coverage != 0 {
                    apply(pixel, f32::from(coverage) / 255.0);
                }
            }
        }
    }
}

/// Smallest canvas rectangle holding every pixel of `pixels` that is not
/// fully transparent. `pixels` is RGBA8 covering `rect` of the canvas.
pub fn painted_bounds(rect: Rect, pixels: &[u8]) -> Rect {
    assert_eq!(pixels.len(), rect.byte_len(), "pixels do not match their rectangle");
    let width = rect.width as usize;
    let (mut left, mut right, mut top, mut bottom) = (usize::MAX, 0, usize::MAX, 0);
    for (y, row) in pixels.chunks_exact((width * 4).max(1)).enumerate() {
        let mut painted = row.chunks_exact(4).enumerate().filter(|(_, pixel)| pixel[3] != 0).map(|(x, _)| x);
        if let Some(first) = painted.next() {
            left = left.min(first);
            right = right.max(painted.next_back().unwrap_or(first));
            top = top.min(y);
            bottom = y;
        }
    }
    if left == usize::MAX {
        return Rect::EMPTY;
    }
    Rect::new(rect.x + left as u32, rect.y + top as u32, (right - left + 1) as u32, (bottom - top + 1) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec2;

    #[test]
    fn gradient_fades_from_start_to_end() {
        // Left to right across an 11 px wide strip.
        let linear = Mask::gradient(11, 2, vec2(0.5, 1.0), vec2(10.5, 1.0), false);
        let row: Vec<u8> = (0..11).map(|x| linear.get(x, 0)).collect();
        assert_eq!((row[0], row[5], row[10]), (255, 128, 0));
        assert!(row.windows(2).all(|pair| pair[0] > pair[1]), "steadily fading: {row:?}");
        // The fade only depends on the position along the line.
        assert_eq!(linear.get(5, 0), linear.get(5, 1));

        // Reversed, and clamped beyond both ends.
        let reversed = Mask::gradient(11, 1, vec2(8.5, 0.5), vec2(2.5, 0.5), false);
        assert_eq!(
            (reversed.get(10, 0), reversed.get(8, 0), reversed.get(2, 0), reversed.get(0, 0)),
            (255, 255, 0, 0)
        );

        // Radial: the same in every direction from the centre.
        let radial = Mask::gradient(21, 21, vec2(10.5, 10.5), vec2(20.5, 10.5), true);
        assert_eq!(radial.get(10, 10), 255);
        assert_eq!(radial.get(15, 10), radial.get(10, 15));
        assert_eq!(radial.get(15, 10), radial.get(5, 10));
        assert_eq!(radial.get(0, 0), 0, "corners are past the radius");

        // No direction, no gradient.
        assert!(Mask::gradient(4, 4, vec2(1.0, 1.0), vec2(1.0, 1.0), false).is_empty());
    }

    #[test]
    fn retain_keeps_only_the_masked_part() {
        let mask = Mask::from_rect(3, 1, Rect::new(1, 0, 1, 1));
        let mut pixels = [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120];
        mask.retain(Rect::from_size(3, 1), &mut pixels);
        assert_eq!(pixels, [0, 0, 0, 0, 50, 60, 70, 80, 0, 0, 0, 0]);
    }

    #[test]
    fn painted_bounds_are_tight() {
        // A 4x3 area at canvas position (10, 20) with paint at two pixels.
        let rect = Rect::new(10, 20, 4, 3);
        let mut pixels = vec![0u8; rect.byte_len()];
        pixels[(4 + 1) * 4 + 3] = 255; // (1, 1)
        pixels[(2 * 4 + 3) * 4 + 3] = 1; // (3, 2)
        assert_eq!(painted_bounds(rect, &pixels), Rect::new(11, 21, 3, 2));
        assert_eq!(painted_bounds(rect, &vec![0; rect.byte_len()]), Rect::EMPTY);
    }

    /// Renders a mask as rows of '#' and '.' for readable assertions.
    fn picture(mask: &Mask) -> Vec<String> {
        let (w, _) = mask.size();
        mask.as_bytes()
            .chunks_exact(w as usize)
            .map(|row| row.iter().map(|&v| if v != 0 { '#' } else { '.' }).collect())
            .collect()
    }

    #[test]
    fn rect_is_clipped_to_the_mask() {
        let mask = Mask::from_rect(4, 3, Rect::new(2, 1, 10, 10));
        assert_eq!(picture(&mask), ["....", "..##", "..##"]);
        assert_eq!(mask.bounds(), Rect::new(2, 1, 2, 2));
        assert!(Mask::from_rect(4, 3, Rect::new(9, 9, 2, 2)).is_empty());
    }

    #[test]
    fn polygon_fills_its_inside() {
        let triangle = [vec2(0.0, 0.0), vec2(6.0, 0.0), vec2(0.0, 6.0)];
        let mask = Mask::from_polygon(6, 6, &triangle);
        assert_eq!(picture(&mask), ["#####.", "####..", "###...", "##....", "#.....", "......"]);
        assert!(Mask::from_polygon(6, 6, &triangle[..2]).is_empty());
    }

    #[test]
    fn polygon_outside_the_canvas_is_clipped() {
        let square = [vec2(-5.0, -5.0), vec2(2.0, -5.0), vec2(2.0, 2.0), vec2(-5.0, 2.0)];
        assert_eq!(picture(&Mask::from_polygon(4, 3, &square)), ["##..", "##..", "...."]);
    }

    #[test]
    fn bounds_of_empty_and_single_pixel() {
        assert_eq!(Mask::new(5, 5).bounds(), Rect::EMPTY);
        assert_eq!(Mask::from_rect(5, 5, Rect::new(3, 4, 1, 1)).bounds(), Rect::new(3, 4, 1, 1));
    }

    /// A 6x5 image: a white field split by a black vertical wall with a gap
    /// at the bottom row.
    fn walled() -> Vec<u8> {
        let rows = ["..#...", "..#...", "..#...", "..#...", "......"];
        rows.iter()
            .flat_map(|row| row.chars())
            .flat_map(|c| if c == '#' { [0, 0, 0, 255] } else { [255, 255, 255, 255] })
            .collect()
    }

    #[test]
    fn flood_stops_at_walls_and_leaks_through_gaps() {
        let mask = Mask::flood(&walled(), 6, 5, (0, 0), 0);
        // The gap in the bottom row lets the fill reach the right side.
        assert_eq!(picture(&mask), ["##.###", "##.###", "##.###", "##.###", "######"]);
        let wall = Mask::flood(&walled(), 6, 5, (2, 1), 0);
        assert_eq!(picture(&wall), ["..#...", "..#...", "..#...", "..#...", "......"]);
    }

    #[test]
    fn flood_tolerance_and_bad_seed() {
        // A gradient: each pixel 10 brighter than the previous.
        let pixels: Vec<u8> = (0..5u8).flat_map(|i| [i * 10, i * 10, i * 10, 255]).collect();
        assert_eq!(picture(&Mask::flood(&pixels, 5, 1, (0, 0), 0)), ["#...."]);
        // Tolerance is measured against the seed, not the neighbour.
        assert_eq!(picture(&Mask::flood(&pixels, 5, 1, (0, 0), 20)), ["###.."]);
        assert!(Mask::flood(&pixels, 5, 1, (5, 0), 255).is_empty());
    }

    #[test]
    fn grow_and_set_operations() {
        let mut mask = Mask::from_rect(5, 5, Rect::new(2, 2, 1, 1));
        mask.grow(1);
        assert_eq!(picture(&mask), [".....", ".###.", ".###.", ".###.", "....."]);

        let mut inverted = mask.clone();
        inverted.invert();
        assert_eq!(picture(&inverted), ["#####", "#...#", "#...#", "#...#", "#####"]);

        let column = Mask::from_rect(5, 5, Rect::new(2, 0, 1, 5));
        let mut both = mask.clone();
        both.intersect(&column);
        assert_eq!(picture(&both), [".....", "..#..", "..#..", "..#..", "....."]);
        let mut either = mask.clone();
        either.union(&column);
        assert_eq!(picture(&either), ["..#..", ".###.", ".###.", ".###.", "..#.."]);
        let mut without = mask;
        without.subtract(&column);
        assert_eq!(picture(&without), [".....", ".#.#.", ".#.#.", ".#.#.", "....."]);
    }

    #[test]
    fn paint_respects_coverage_and_alpha_lock() {
        let mask = Mask::from_rect(3, 1, Rect::new(0, 0, 2, 1));
        let rect = Rect::from_size(3, 1);
        // Transparent, half-transparent green (premultiplied), opaque blue.
        let start = [0, 0, 0, 0, 0, 128, 0, 128, 0, 0, 255, 255];

        let mut pixels = start;
        mask.paint(rect, &mut pixels, [1.0, 0.0, 0.0], 1.0, false);
        assert_eq!(pixels, [255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 255, 255]);

        // Alpha lock recolours paint but leaves every alpha untouched.
        let mut pixels = start;
        mask.paint(rect, &mut pixels, [1.0, 0.0, 0.0], 1.0, true);
        assert_eq!(pixels, [0, 0, 0, 0, 128, 0, 0, 128, 0, 0, 255, 255]);

        // Half opacity mixes halfway.
        let mut pixels = [0, 0, 255, 255];
        Mask::full(1, 1).paint(Rect::from_size(1, 1), &mut pixels, [1.0, 0.0, 0.0], 0.5, false);
        assert_eq!(pixels, [128, 0, 128, 255]);
    }

    #[test]
    fn erase_and_sub_rectangles() {
        let mask = Mask::from_rect(4, 4, Rect::new(1, 1, 2, 2));
        // Pixels for the canvas rectangle (1, 0, 3, 2) only.
        let rect = Rect::new(1, 0, 3, 2);
        let mut pixels = [200u8; 3 * 2 * 4];
        mask.erase(rect, &mut pixels);
        let alphas: Vec<u8> = pixels.chunks_exact(4).map(|p| p[3]).collect();
        assert_eq!(alphas, [200, 200, 200, 0, 0, 200]);
    }
    #[test]
    fn flood_can_stay_inside_lines_that_do_not_quite_meet() {
        // A 40 × 30 white picture with a black box from (5, 5) to (25, 25)
        // whose right side has an opening three pixels tall.
        let (width, height) = (40u32, 30u32);
        let mut pixels = [255u8; 4].repeat((width * height) as usize);
        let mut ink = |x: u32, y: u32| pixels[((y * width + x) * 4) as usize..][..3].fill(0);
        for i in 5..=25 {
            ink(i, 5);
            ink(i, 25);
            ink(5, i);
            if !(14..17).contains(&i) {
                ink(25, i);
            }
        }
        let inside = (15, 10);
        let plain = Mask::flood(&pixels, width, height, inside, 10);
        assert_eq!(plain.get(35, 15), 255, "an ordinary fill escapes through the opening");

        let closed = Mask::flood_closing_gaps(&pixels, width, height, inside, 10, 4);
        assert_eq!(closed.get(35, 15), 0, "stays inside");
        assert_eq!(closed.get(2, 2), 0);
        // And still reaches the lines and the corners of the box.
        for (x, y) in [(6, 6), (24, 24), (6, 24), (24, 6), (15, 15), (24, 10)] {
            assert_eq!(closed.get(x, y), 255, "{x},{y}");
        }
        assert_eq!(closed.get(5, 10), 0, "the line itself is not filled");
        // An opening wider than the setting is still an opening.
        assert_eq!(Mask::flood_closing_gaps(&pixels, width, height, inside, 10, 1).get(35, 15), 255);
        // Outside the box, the fill does not get in either.
        let outside = Mask::flood_closing_gaps(&pixels, width, height, (35, 15), 10, 4);
        assert_eq!((outside.get(15, 10), outside.get(2, 2)), (0, 255));
        // With nothing to close, it is the ordinary fill.
        assert_eq!(Mask::flood_closing_gaps(&pixels, width, height, inside, 10, 0), plain);
        // Clicked in a place narrower than the gap: an ordinary fill, not nothing.
        let narrow = Mask::flood_closing_gaps(&pixels, width, height, (26, 15), 10, 12);
        assert_eq!(narrow.get(26, 15), 255);
    }
}
