//! Colour gradients: a row of colours at positions from 0 to 1, blended in
//! between. Used by the gradient map filter, which gives each pixel the
//! colour the gradient has at that pixel's brightness.

use serde::{Deserialize, Serialize};

/// Most colour stops a gradient holds.
pub const MAX_GRADIENT_STOPS: usize = 8;

/// A colour at a position along a gradient.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GradientStop {
    /// From 0, the start (dark tones in a gradient map), to 1.
    pub position: f32,
    /// Straight sRGB.
    pub color: [u8; 3],
    /// How this colour turns into the next one: the two inner control
    /// points (x1, y1, x2, y2) of a curve from (0, 0) to (1, 1), where x is
    /// how far along the way to the next colour and y how much of that
    /// colour is mixed in.
    #[serde(default = "linear")]
    pub ease: [f32; 4],
}

fn linear() -> [f32; 4] {
    GradientStop::LINEAR
}

impl GradientStop {
    /// The two colours mix in step with the distance.
    pub const LINEAR: [f32; 4] = [1.0 / 3.0, 1.0 / 3.0, 2.0 / 3.0, 2.0 / 3.0];
    /// Slow at both ends, quick in the middle.
    pub const SMOOTH: [f32; 4] = [0.4, 0.0, 0.6, 1.0];
    /// Stays on this colour for long, then changes quickly.
    pub const LATE: [f32; 4] = [0.7, 0.0, 1.0, 0.5];
    /// Changes quickly, then stays near the next colour.
    pub const EARLY: [f32; 4] = [0.0, 0.5, 0.3, 1.0];

    pub const fn new(position: f32, color: [u8; 3]) -> Self {
        Self { position, color, ease: Self::LINEAR }
    }

    /// How much of the next colour is mixed in at `along`, from 0 to 1, the
    /// way to it.
    pub fn mix(&self, along: f32) -> f32 {
        let along = along.clamp(0.0, 1.0);
        if self.ease == Self::LINEAR {
            // Exactly, not to within what the search below can tell.
            return along;
        }
        let [x1, y1, x2, y2] = self.ease;
        let curve = |a: f32, b: f32, t: f32| {
            let s = 1.0 - t;
            3.0 * s * s * t * a + 3.0 * s * t * t * b + t * t * t
        };
        // x grows with t, so the t for a given x is found by halving.
        let (mut low, mut high) = (0.0f32, 1.0f32);
        for _ in 0..20 {
            let middle = (low + high) * 0.5;
            if curve(x1, x2, middle) < along {
                low = middle;
            } else {
                high = middle;
            }
        }
        curve(y1, y2, (low + high) * 0.5).clamp(0.0, 1.0)
    }
}

/// Between two and [`MAX_GRADIENT_STOPS`] stops, kept in order of position.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Vec<GradientStop>", into = "Vec<GradientStop>")]
pub struct Gradient {
    stops: [GradientStop; MAX_GRADIENT_STOPS],
    count: usize,
}

impl TryFrom<Vec<GradientStop>> for Gradient {
    type Error = &'static str;

    fn try_from(stops: Vec<GradientStop>) -> Result<Self, Self::Error> {
        Self::new(&stops).ok_or("a gradient has between two and eight colours")
    }
}

impl From<Gradient> for Vec<GradientStop> {
    fn from(gradient: Gradient) -> Self {
        gradient.stops().to_vec()
    }
}

const fn stop(position: f32, color: [u8; 3]) -> GradientStop {
    GradientStop::new(position, color)
}

/// A gradient from literal stops, for the built-in ones. The stops must be
/// in order; unused slots repeat the last one.
const fn literal<const N: usize>(given: [GradientStop; N]) -> Gradient {
    assert!(N >= 2 && N <= MAX_GRADIENT_STOPS);
    let mut stops = [given[N - 1]; MAX_GRADIENT_STOPS];
    let mut index = 0;
    while index < N {
        stops[index] = given[index];
        index += 1;
    }
    Gradient { stops, count: N }
}

impl Gradient {
    /// Black to white: as a gradient map, a greyscale version.
    pub const GRAYSCALE: Gradient = literal([stop(0.0, [0, 0, 0]), stop(1.0, [255, 255, 255])]);

    /// The gradients offered ready-made, with their names (Spanish until
    /// translations arrive).
    pub const PRESETS: [(&'static str, Gradient); 8] = [
        ("Blanco y negro", Self::GRAYSCALE),
        (
            "Atardecer",
            literal([
                stop(0.0, [12, 8, 40]),
                stop(0.35, [96, 40, 120]),
                stop(0.65, [226, 96, 96]),
                stop(0.85, [250, 176, 104]),
                stop(1.0, [255, 240, 190]),
            ]),
        ),
        (
            "Noche",
            literal([
                stop(0.0, [4, 6, 20]),
                stop(0.45, [28, 44, 110]),
                stop(0.8, [90, 130, 210]),
                stop(1.0, [220, 236, 255]),
            ]),
        ),
        (
            "Fuego",
            literal([
                stop(0.0, [0, 0, 0]),
                stop(0.3, [120, 10, 6]),
                stop(0.6, [240, 90, 10]),
                stop(0.85, [255, 210, 60]),
                stop(1.0, [255, 255, 235]),
            ]),
        ),
        ("Sepia", literal([stop(0.0, [30, 18, 10]), stop(0.5, [150, 105, 70]), stop(1.0, [250, 236, 210])])),
        (
            "Bosque",
            literal([
                stop(0.0, [6, 20, 18]),
                stop(0.4, [24, 90, 70]),
                stop(0.75, [130, 190, 90]),
                stop(1.0, [244, 250, 200]),
            ]),
        ),
        ("Hielo", literal([stop(0.0, [10, 20, 50]), stop(0.5, [60, 150, 200]), stop(1.0, [240, 252, 255])])),
        (
            "Neón",
            literal([
                stop(0.0, [20, 0, 50]),
                stop(0.4, [200, 20, 150]),
                stop(0.7, [40, 200, 230]),
                stop(1.0, [240, 255, 250]),
            ]),
        ),
    ];

    /// A gradient through `stops`, in any order. Returns `None` unless there
    /// are between two and [`MAX_GRADIENT_STOPS`].
    pub fn new(stops: &[GradientStop]) -> Option<Self> {
        if !(2..=MAX_GRADIENT_STOPS).contains(&stops.len()) {
            return None;
        }
        let mut gradient = Self { stops: [stops[0]; MAX_GRADIENT_STOPS], count: stops.len() };
        gradient.stops[..stops.len()].copy_from_slice(stops);
        Some(gradient.sanitized())
    }

    pub fn stops(&self) -> &[GradientStop] {
        &self.stops[..self.count]
    }

    /// Positions inside 0..=1 and in order; unused slots tidy, so that two
    /// gradients that look the same compare equal.
    pub fn sanitized(mut self) -> Self {
        self.count = self.count.clamp(2, MAX_GRADIENT_STOPS);
        let used = &mut self.stops[..self.count];
        for stop in used.iter_mut() {
            stop.position = if stop.position.is_finite() { stop.position.clamp(0.0, 1.0) } else { 0.0 };
            if stop.ease.iter().all(|value| value.is_finite()) {
                stop.ease = stop.ease.map(|value| value.clamp(0.0, 1.0));
            } else {
                stop.ease = GradientStop::LINEAR;
            }
        }
        used.sort_by(|a, b| a.position.total_cmp(&b.position));
        let last = self.stops[self.count - 1];
        self.stops[self.count..].fill(last);
        self
    }

    /// Changes the stop at `index` and returns where it is afterwards, since
    /// moving a stop past another reorders them.
    pub fn set_stop(&mut self, index: usize, stop: GradientStop) -> usize {
        if index >= self.count {
            return index;
        }
        self.stops[index] = stop;
        let target = stop.position.clamp(0.0, 1.0);
        *self = self.sanitized();
        let found =
            self.stops().iter().position(|other| other.position == target && other.color == stop.color);
        found.unwrap_or(index)
    }

    /// Adds a stop in the widest gap, with the colour the gradient has
    /// there. Returns its index, or `None` if the gradient is full.
    pub fn add_stop(&mut self) -> Option<usize> {
        if self.count >= MAX_GRADIENT_STOPS {
            return None;
        }
        let stops = self.stops();
        let widest = (1..stops.len())
            .max_by(|a, b| {
                let gap = |index: usize| stops[index].position - stops[index - 1].position;
                gap(*a).total_cmp(&gap(*b))
            })
            .unwrap_or(1);
        let position = (stops[widest].position + stops[widest - 1].position) * 0.5;
        let added = GradientStop::new(position, self.color_at(position));
        self.stops.copy_within(widest..self.count, widest + 1);
        self.stops[widest] = added;
        self.count += 1;
        Some(widest)
    }

    /// Removes the stop at `index`, unless only two are left. Returns
    /// whether it did.
    pub fn remove_stop(&mut self, index: usize) -> bool {
        let removable = self.count > 2 && index < self.count;
        if removable {
            self.stops.copy_within(index + 1..self.count, index);
            self.count -= 1;
            *self = self.sanitized();
        }
        removable
    }

    /// The colour at `position`, from 0 to 1. Blended on the encoded values,
    /// like everything else on the canvas.
    pub fn color_at(&self, position: f32) -> [u8; 3] {
        let stops = self.stops();
        let position = if position.is_finite() { position } else { 0.0 };
        let after = stops.iter().position(|stop| stop.position >= position);
        match after {
            None => stops[stops.len() - 1].color,
            Some(0) => stops[0].color,
            Some(index) => {
                let (from, to) = (stops[index - 1], stops[index]);
                let span = to.position - from.position;
                let along = if span > f32::EPSILON { (position - from.position) / span } else { 1.0 };
                let mix = from.mix(along);
                std::array::from_fn(|channel| {
                    let (a, b) = (f32::from(from.color[channel]), f32::from(to.color[channel]));
                    (a + (b - a) * mix).round() as u8
                })
            }
        }
    }

    /// The gradient as 256 opaque RGBA8 pixels, from position 0 to 1.
    pub fn lookup_table(&self) -> Vec<u8> {
        (0..256u32)
            .flat_map(|index| {
                let [r, g, b] = self.color_at(index as f32 / 255.0);
                [r, g, b, 255]
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stop_at(position: f32, value: u8) -> GradientStop {
        GradientStop::new(position, [value; 3])
    }

    #[test]
    fn colours_blend_between_stops_and_hold_outside_them() {
        let gradient = Gradient::new(&[stop_at(0.75, 200), stop_at(0.25, 100)]).unwrap();
        assert_eq!(gradient.stops()[0].position, 0.25, "stops are put in order");
        assert_eq!(gradient.color_at(0.0), [100; 3]);
        assert_eq!(gradient.color_at(0.25), [100; 3]);
        assert_eq!(gradient.color_at(0.5), [150; 3]);
        assert_eq!(gradient.color_at(1.0), [200; 3]);
        assert_eq!(gradient.color_at(f32::NAN), [100; 3]);
        let table = Gradient::GRAYSCALE.lookup_table();
        assert_eq!(table.len(), 1024);
        assert_eq!(
            (&table[..4], &table[128 * 4..129 * 4], &table[1020..]),
            (&[0, 0, 0, 255][..], &[128, 128, 128, 255][..], &[255, 255, 255, 255][..])
        );
    }

    #[test]
    fn stops_are_added_moved_and_removed() {
        let mut gradient = Gradient::GRAYSCALE;
        assert_eq!(gradient.add_stop(), Some(1));
        assert_eq!(gradient.stops()[1], GradientStop::new(0.5, [128; 3]));
        // Moving a stop past another keeps the order and says where it went.
        let moved = gradient.set_stop(0, GradientStop::new(0.8, [9, 9, 9]));
        assert_eq!(moved, 1);
        assert_eq!(gradient.stops()[1].color, [9, 9, 9]);
        assert!(gradient.stops().windows(2).all(|pair| pair[0].position <= pair[1].position));

        assert!(gradient.remove_stop(1));
        assert!(!gradient.remove_stop(0), "two stops is the least");
        assert!(!gradient.remove_stop(7));
        while gradient.add_stop().is_some() {}
        assert_eq!(gradient.stops().len(), MAX_GRADIENT_STOPS);
        // Unused slots do not make equal-looking gradients differ.
        let mut rebuilt = Gradient::GRAYSCALE;
        rebuilt.add_stop();
        rebuilt.remove_stop(1);
        assert_eq!(rebuilt, Gradient::GRAYSCALE);
    }

    #[test]
    fn the_mixing_curve_bends_the_blend() {
        let linear = GradientStop::new(0.0, [0; 3]);
        for along in [0.0, 0.25, 0.5, 0.9, 1.0] {
            assert!((linear.mix(along) - along).abs() < 2e-3, "{along}");
        }
        let smooth = GradientStop { ease: GradientStop::SMOOTH, ..linear };
        assert!(smooth.mix(0.2) < 0.12 && smooth.mix(0.8) > 0.88);
        assert!((smooth.mix(0.5) - 0.5).abs() < 2e-3);
        let late = GradientStop { ease: GradientStop::LATE, ..linear };
        let early = GradientStop { ease: GradientStop::EARLY, ..linear };
        assert!(late.mix(0.5) < 0.25 && early.mix(0.5) > 0.75);
        // Whatever the curve, a segment starts and ends on its colours.
        for curve in [smooth, late, early] {
            assert!(curve.mix(0.0) < 1e-3 && curve.mix(1.0) > 0.999);
            assert!((0..=20).map(|step| curve.mix(step as f32 / 20.0)).is_sorted());
        }

        let mut gradient = Gradient::GRAYSCALE;
        gradient.set_stop(0, late);
        assert!(gradient.color_at(0.5)[0] < 64);
        // A curve with nonsense in it falls back to a straight mix.
        gradient.set_stop(0, GradientStop { ease: [f32::NAN, 2.0, -1.0, 0.5], ..linear });
        assert_eq!(gradient.stops()[0].ease, GradientStop::LINEAR);
    }

    #[test]
    fn stop_counts_and_wild_positions_are_handled() {
        assert_eq!(Gradient::new(&[stop_at(0.0, 0)]), None);
        assert_eq!(Gradient::new(&[stop_at(0.0, 0); MAX_GRADIENT_STOPS + 1]), None);
        let wild = Gradient::new(&[stop_at(f32::INFINITY, 1), stop_at(-3.0, 2)]).unwrap();
        assert_eq!(wild.stops().iter().map(|stop| stop.position).collect::<Vec<_>>(), vec![0.0, 0.0]);
        for (name, preset) in Gradient::PRESETS {
            assert_eq!(preset, preset.sanitized(), "{name}");
        }
    }
}
