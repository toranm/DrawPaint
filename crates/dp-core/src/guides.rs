//! Drawing aids: rulers that constrain a stroke to a line or curve, and
//! symmetry that repeats it around an axis or a point.
//!
//! Everything here is plain geometry in canvas pixels.

use std::f32::consts::{FRAC_PI_2, TAU};

use glam::{Affine2, Mat2, Vec2};

/// Most copies a symmetry draws around its centre.
pub const MAX_SYMMETRY_COUNT: u32 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RulerKind {
    #[default]
    Off,
    /// Straight lines at the ruler's angle, wherever the stroke starts.
    Parallel,
    /// Straight lines through the ruler's centre.
    Radial,
    /// Circles around the ruler's centre.
    Circle,
    /// Ellipses around the ruler's centre.
    Ellipse,
}

impl RulerKind {
    pub const ALL: [RulerKind; 5] =
        [RulerKind::Off, RulerKind::Parallel, RulerKind::Radial, RulerKind::Circle, RulerKind::Ellipse];

    /// Whether the ruler's angle changes what it does.
    pub fn uses_angle(self) -> bool {
        matches!(self, RulerKind::Parallel | RulerKind::Ellipse)
    }

    /// Whether the ruler's centre changes what it does.
    pub fn uses_center(self) -> bool {
        matches!(self, RulerKind::Radial | RulerKind::Circle | RulerKind::Ellipse)
    }
}

/// Constrains strokes to a family of lines or curves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ruler {
    pub kind: RulerKind,
    pub center: Vec2,
    /// Radians, clockwise on screen from the positive x axis.
    pub angle: f32,
    /// Height of an ellipse as a fraction of its width.
    pub ratio: f32,
}

impl Ruler {
    pub const RATIO_RANGE: std::ops::RangeInclusive<f32> = 0.1..=1.0;

    pub fn new(center: Vec2) -> Self {
        Self { kind: RulerKind::Off, center, angle: 0.0, ratio: 0.5 }
    }

    pub fn is_on(&self) -> bool {
        self.kind != RulerKind::Off
    }

    fn ratio(&self) -> f32 {
        self.ratio.clamp(*Self::RATIO_RANGE.start(), *Self::RATIO_RANGE.end())
    }

    /// Maps canvas space to a space where the ruler's ellipses are circles
    /// around the origin.
    fn circle_space(&self, pos: Vec2) -> Vec2 {
        let local = Mat2::from_angle(-self.angle) * (pos - self.center);
        Vec2::new(local.x, local.y / self.ratio())
    }

    fn canvas_space(&self, pos: Vec2) -> Vec2 {
        self.center + Mat2::from_angle(self.angle) * Vec2::new(pos.x, pos.y * self.ratio())
    }

    /// Where a stroke that began at `start` lands when the pointer is at
    /// `pos`.
    pub fn snap(&self, start: Vec2, pos: Vec2) -> Vec2 {
        let along = |direction: Vec2| start + direction * (pos - start).dot(direction);
        let on_circle = |start: Vec2, pos: Vec2| {
            let radius = start.length();
            if radius < 1e-3 || pos.length() < 1e-3 {
                start
            } else {
                pos.normalize() * radius
            }
        };
        match self.kind {
            RulerKind::Off => pos,
            RulerKind::Parallel => along(Vec2::from_angle(self.angle)),
            RulerKind::Radial => match (start - self.center).try_normalize() {
                Some(direction) => along(direction),
                // Starting on the centre itself: any direction is a ray.
                None => pos,
            },
            RulerKind::Circle => self.center + on_circle(start - self.center, pos - self.center),
            RulerKind::Ellipse => {
                let snapped = on_circle(self.circle_space(start), self.circle_space(pos));
                self.canvas_space(snapped)
            }
        }
    }

    /// Lines that show the ruler on a canvas whose diagonal is `reach`.
    pub fn outline(&self, reach: f32) -> Vec<Vec<Vec2>> {
        let line = |angle: f32| {
            let direction = Vec2::from_angle(angle) * reach;
            vec![self.center - direction, self.center + direction]
        };
        let ellipse = |radius: f32, ratio: f32| {
            (0..=OUTLINE_SEGMENTS)
                .map(|step| {
                    let around = Vec2::from_angle(step as f32 / OUTLINE_SEGMENTS as f32 * TAU) * radius;
                    self.center + Mat2::from_angle(self.angle) * Vec2::new(around.x, around.y * ratio)
                })
                .collect::<Vec<_>>()
        };
        match self.kind {
            RulerKind::Off => Vec::new(),
            RulerKind::Parallel => vec![line(self.angle)],
            RulerKind::Radial => (0..4).map(|spoke| line(spoke as f32 * TAU / 8.0)).collect(),
            RulerKind::Circle => vec![ellipse(reach * 0.1, 1.0), ellipse(reach * 0.2, 1.0)],
            RulerKind::Ellipse => {
                vec![ellipse(reach * 0.1, self.ratio()), ellipse(reach * 0.2, self.ratio())]
            }
        }
    }
}

const OUTLINE_SEGMENTS: u32 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SymmetryKind {
    #[default]
    Off,
    /// One mirror image across the axis.
    Mirror,
    /// Mirror images across the axis and across its perpendicular.
    Quad,
    /// Copies turned around the centre.
    Rotation,
    /// Copies turned around the centre, each with its mirror image.
    Kaleidoscope,
}

impl SymmetryKind {
    pub const ALL: [SymmetryKind; 5] = [
        SymmetryKind::Off,
        SymmetryKind::Mirror,
        SymmetryKind::Quad,
        SymmetryKind::Rotation,
        SymmetryKind::Kaleidoscope,
    ];

    /// Whether the number of copies can be chosen.
    pub fn uses_count(self) -> bool {
        matches!(self, SymmetryKind::Rotation | SymmetryKind::Kaleidoscope)
    }
}

/// Repeats strokes around an axis or a point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Symmetry {
    pub kind: SymmetryKind,
    pub center: Vec2,
    /// Tilt of the axis in radians; at zero it is vertical.
    pub angle: f32,
    /// Number of sectors for the rotating kinds.
    pub count: u32,
}

impl Symmetry {
    pub fn new(center: Vec2) -> Self {
        Self { kind: SymmetryKind::Off, center, angle: 0.0, count: 6 }
    }

    pub fn is_on(&self) -> bool {
        self.kind != SymmetryKind::Off
    }

    fn count(&self) -> u32 {
        self.count.clamp(2, MAX_SYMMETRY_COUNT)
    }

    fn axis_angle(&self) -> f32 {
        self.angle + FRAC_PI_2
    }

    fn about_center(&self, linear: Mat2) -> Affine2 {
        Affine2::from_mat2_translation(linear, self.center - linear * self.center)
    }

    /// Reflection across the line through the centre at `angle`.
    fn mirror(&self, angle: f32) -> Affine2 {
        let d = Vec2::from_angle(angle);
        // 2·d·dᵀ − I
        let linear = Mat2::from_cols(
            Vec2::new(2.0 * d.x * d.x - 1.0, 2.0 * d.x * d.y),
            Vec2::new(2.0 * d.x * d.y, 2.0 * d.y * d.y - 1.0),
        );
        self.about_center(linear)
    }

    fn rotation(&self, angle: f32) -> Affine2 {
        self.about_center(Mat2::from_angle(angle))
    }

    /// Where each copy of a stroke goes. The first entry is always the
    /// stroke itself.
    pub fn transforms(&self) -> Vec<Affine2> {
        let axis = self.axis_angle();
        match self.kind {
            SymmetryKind::Off => vec![Affine2::IDENTITY],
            SymmetryKind::Mirror => vec![Affine2::IDENTITY, self.mirror(axis)],
            SymmetryKind::Quad => vec![
                Affine2::IDENTITY,
                self.mirror(axis),
                self.mirror(axis + FRAC_PI_2),
                self.rotation(std::f32::consts::PI),
            ],
            SymmetryKind::Rotation => {
                let count = self.count();
                (0..count).map(|turn| self.rotation(turn as f32 * TAU / count as f32)).collect()
            }
            SymmetryKind::Kaleidoscope => {
                let count = self.count();
                let mirror = self.mirror(axis);
                (0..count)
                    .flat_map(|turn| {
                        let rotation = self.rotation(turn as f32 * TAU / count as f32);
                        [rotation, rotation * mirror]
                    })
                    .collect()
            }
        }
    }

    /// Lines that show the symmetry on a canvas whose diagonal is `reach`.
    pub fn outline(&self, reach: f32) -> Vec<Vec<Vec2>> {
        let axis = self.axis_angle();
        let line = |angle: f32| {
            let direction = Vec2::from_angle(angle) * reach;
            vec![self.center - direction, self.center + direction]
        };
        let ray = |angle: f32| vec![self.center, self.center + Vec2::from_angle(angle) * reach];
        match self.kind {
            SymmetryKind::Off => Vec::new(),
            SymmetryKind::Mirror => vec![line(axis)],
            SymmetryKind::Quad => vec![line(axis), line(axis + FRAC_PI_2)],
            SymmetryKind::Rotation => {
                let count = self.count();
                (0..count).map(|turn| ray(axis + turn as f32 * TAU / count as f32)).collect()
            }
            SymmetryKind::Kaleidoscope => {
                let count = self.count() * 2;
                (0..count).map(|turn| ray(axis + turn as f32 * TAU / count as f32)).collect()
            }
        }
    }
}

/// The drawing aids of a canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Guides {
    pub ruler: Ruler,
    pub symmetry: Symmetry,
    /// The pointer moves the guides' handles instead of drawing.
    pub editing: bool,
}

impl Guides {
    /// Everything off, centred on a canvas of the given size.
    pub fn centered(width: u32, height: u32) -> Self {
        let center = Vec2::new(width as f32, height as f32) * 0.5;
        Self { ruler: Ruler::new(center), symmetry: Symmetry::new(center), editing: false }
    }

    pub fn any_on(&self) -> bool {
        self.ruler.is_on() || self.symmetry.is_on()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec2;

    fn close(a: Vec2, b: Vec2) -> bool {
        (a - b).length() < 1e-2
    }

    #[test]
    fn parallel_ruler_keeps_strokes_on_its_angle() {
        let mut ruler = Ruler::new(vec2(50.0, 50.0));
        ruler.kind = RulerKind::Parallel;
        assert!(close(ruler.snap(vec2(10.0, 20.0), vec2(40.0, 33.0)), vec2(40.0, 20.0)));
        ruler.angle = FRAC_PI_2;
        assert!(close(ruler.snap(vec2(10.0, 20.0), vec2(40.0, 33.0)), vec2(10.0, 33.0)));
    }

    #[test]
    fn radial_ruler_points_at_its_centre() {
        let mut ruler = Ruler::new(vec2(50.0, 50.0));
        ruler.kind = RulerKind::Radial;
        let snapped = ruler.snap(vec2(60.0, 60.0), vec2(80.0, 70.0));
        // On the diagonal through the centre.
        assert!((snapped.x - snapped.y).abs() < 1e-3);
        assert!(close(snapped, vec2(75.0, 75.0)));
    }

    #[test]
    fn circle_and_ellipse_rulers_keep_their_radius() {
        let mut ruler = Ruler::new(vec2(50.0, 50.0));
        ruler.kind = RulerKind::Circle;
        let snapped = ruler.snap(vec2(70.0, 50.0), vec2(50.0, 200.0));
        assert!(close(snapped, vec2(50.0, 70.0)));

        ruler.kind = RulerKind::Ellipse;
        ruler.ratio = 0.5;
        // Start at the end of the long axis; a quarter turn later the
        // stroke is at the end of the short one.
        let snapped = ruler.snap(vec2(70.0, 50.0), vec2(50.0, 200.0));
        assert!(close(snapped, vec2(50.0, 60.0)));
        // Every snapped point satisfies the ellipse equation.
        for target in [vec2(90.0, 90.0), vec2(0.0, 55.0), vec2(45.0, 0.0)] {
            let p = ruler.snap(vec2(70.0, 50.0), target) - ruler.center;
            let value = (p.x / 20.0).powi(2) + (p.y / 10.0).powi(2);
            assert!((value - 1.0).abs() < 1e-3, "{value}");
        }
    }

    #[test]
    fn ruler_off_changes_nothing() {
        let ruler = Ruler::new(Vec2::ZERO);
        assert_eq!(ruler.snap(vec2(1.0, 2.0), vec2(3.0, 4.0)), vec2(3.0, 4.0));
        assert!(ruler.outline(100.0).is_empty());
    }

    #[test]
    fn mirror_reflects_across_a_vertical_axis() {
        let mut symmetry = Symmetry::new(vec2(50.0, 50.0));
        symmetry.kind = SymmetryKind::Mirror;
        let transforms = symmetry.transforms();
        assert_eq!(transforms.len(), 2);
        assert_eq!(transforms[0], Affine2::IDENTITY);
        assert!(close(transforms[1].transform_point2(vec2(20.0, 10.0)), vec2(80.0, 10.0)));
        // Tilted a quarter turn, the axis is horizontal.
        symmetry.angle = FRAC_PI_2;
        assert!(close(symmetry.transforms()[1].transform_point2(vec2(20.0, 10.0)), vec2(20.0, 90.0)));
    }

    #[test]
    fn quad_makes_four_images() {
        let mut symmetry = Symmetry::new(vec2(50.0, 50.0));
        symmetry.kind = SymmetryKind::Quad;
        let mut images: Vec<Vec2> =
            symmetry.transforms().iter().map(|t| t.transform_point2(vec2(20.0, 10.0))).collect();
        images.sort_by_key(|image| (image.x.round() as i32, image.y.round() as i32));
        let expected = [vec2(20.0, 10.0), vec2(20.0, 90.0), vec2(80.0, 10.0), vec2(80.0, 90.0)];
        assert!(images.iter().zip(expected).all(|(a, b)| close(*a, b)), "{images:?}");
    }

    #[test]
    fn rotation_and_kaleidoscope_keep_the_distance_to_the_centre() {
        let mut symmetry = Symmetry::new(vec2(50.0, 50.0));
        symmetry.count = 5;
        let point = vec2(70.0, 45.0);
        let distance = (point - symmetry.center).length();
        for (kind, copies) in [(SymmetryKind::Rotation, 5), (SymmetryKind::Kaleidoscope, 10)] {
            symmetry.kind = kind;
            let images: Vec<Vec2> = symmetry.transforms().iter().map(|t| t.transform_point2(point)).collect();
            assert_eq!(images.len(), copies);
            assert!(close(images[0], point));
            for (index, image) in images.iter().enumerate() {
                assert!(((*image - symmetry.center).length() - distance).abs() < 1e-2);
                // No two copies land on the same spot.
                assert!(images[index + 1..].iter().all(|other| !close(*image, *other)));
            }
        }
    }

    #[test]
    fn symmetry_count_is_bounded() {
        let mut symmetry = Symmetry::new(Vec2::ZERO);
        symmetry.kind = SymmetryKind::Rotation;
        symmetry.count = 1000;
        assert_eq!(symmetry.transforms().len(), MAX_SYMMETRY_COUNT as usize);
        symmetry.count = 0;
        assert_eq!(symmetry.transforms().len(), 2);
    }
}
