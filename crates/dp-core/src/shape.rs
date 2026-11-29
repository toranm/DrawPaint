//! Geometric shapes dragged out with the pointer.

use std::f32::consts::{FRAC_PI_4, TAU};

use glam::Vec2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShapeKind {
    #[default]
    Line,
    Rectangle,
    Ellipse,
}

impl ShapeKind {
    pub const ALL: [ShapeKind; 3] = [ShapeKind::Line, ShapeKind::Rectangle, ShapeKind::Ellipse];

    /// Whether the shape encloses an area that can be filled.
    pub fn is_closed(self) -> bool {
        self != ShapeKind::Line
    }
}

/// A shape between the point where a drag began and where it is now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub kind: ShapeKind,
    pub start: Vec2,
    pub end: Vec2,
    /// Lines snap to steps of 45°, rectangles become squares and ellipses
    /// circles.
    pub constrain: bool,
}

impl Shape {
    /// Fewest and most segments used to approximate an ellipse.
    const ELLIPSE_SEGMENTS: std::ops::RangeInclusive<f32> = 24.0..=360.0;

    /// The dragged end after applying the constraint.
    fn end(&self) -> Vec2 {
        let delta = self.end - self.start;
        if !self.constrain {
            return self.end;
        }
        match self.kind {
            ShapeKind::Line => {
                let angle = (delta.to_angle() / FRAC_PI_4).round() * FRAC_PI_4;
                self.start + Vec2::from_angle(angle) * delta.length()
            }
            ShapeKind::Rectangle | ShapeKind::Ellipse => {
                let side = delta.abs().max_element();
                // `signum` of zero is one, which keeps a straight drag usable.
                self.start + delta.signum() * side
            }
        }
    }

    /// The outline as a polyline. Closed shapes repeat their first point at
    /// the end.
    pub fn points(&self) -> Vec<Vec2> {
        let (start, end) = (self.start, self.end());
        match self.kind {
            ShapeKind::Line => vec![start, end],
            ShapeKind::Rectangle => {
                vec![start, Vec2::new(end.x, start.y), end, Vec2::new(start.x, end.y), start]
            }
            ShapeKind::Ellipse => {
                let center = (start + end) * 0.5;
                let radii = (end - start).abs() * 0.5;
                // Roughly one segment every four pixels of outline.
                let segments = ((radii.x + radii.y) * TAU / 8.0)
                    .clamp(*Self::ELLIPSE_SEGMENTS.start(), *Self::ELLIPSE_SEGMENTS.end())
                    .round() as u32;
                (0..=segments)
                    .map(|step| center + Vec2::from_angle(step as f32 / segments as f32 * TAU) * radii)
                    .collect()
            }
        }
    }

    /// Whether the drag is too short to enclose anything.
    pub fn is_degenerate(&self) -> bool {
        let size = (self.end() - self.start).abs();
        match self.kind {
            ShapeKind::Line => size.max_element() < 1.0,
            ShapeKind::Rectangle | ShapeKind::Ellipse => size.min_element() < 1.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::vec2;

    fn shape(kind: ShapeKind, end: Vec2, constrain: bool) -> Shape {
        Shape { kind, start: vec2(10.0, 10.0), end, constrain }
    }

    #[test]
    fn rectangle_is_closed_and_axis_aligned() {
        let points = shape(ShapeKind::Rectangle, vec2(30.0, 20.0), false).points();
        assert_eq!(
            points,
            vec![vec2(10.0, 10.0), vec2(30.0, 10.0), vec2(30.0, 20.0), vec2(10.0, 20.0), vec2(10.0, 10.0)]
        );
    }

    #[test]
    fn constraint_makes_squares_and_snapped_lines() {
        let square = shape(ShapeKind::Rectangle, vec2(30.0, 0.0), true).points();
        assert_eq!(square[2], vec2(30.0, -10.0));
        let line = shape(ShapeKind::Line, vec2(50.0, 13.0), true).points();
        assert!((line[1].y - 10.0).abs() < 1e-3 && line[1].x > 49.0);
        let diagonal = shape(ShapeKind::Line, vec2(40.0, 45.0), true).points();
        assert!(((diagonal[1].x - 10.0) - (diagonal[1].y - 10.0)).abs() < 1e-3);
    }

    #[test]
    fn ellipse_fits_the_dragged_box() {
        let points = shape(ShapeKind::Ellipse, vec2(50.0, 30.0), false).points();
        assert!((*points.first().unwrap() - *points.last().unwrap()).length() < 1e-3);
        let min = points.iter().fold(Vec2::MAX, |a, b| a.min(*b));
        let max = points.iter().fold(Vec2::MIN, |a, b| a.max(*b));
        assert!((min - vec2(10.0, 10.0)).length() < 0.5, "{min}");
        assert!((max - vec2(50.0, 30.0)).length() < 0.5, "{max}");
    }

    #[test]
    fn short_drags_are_degenerate() {
        assert!(shape(ShapeKind::Rectangle, vec2(40.0, 10.2), false).is_degenerate());
        assert!(!shape(ShapeKind::Line, vec2(40.0, 10.2), false).is_degenerate());
        assert!(shape(ShapeKind::Line, vec2(10.3, 10.2), false).is_degenerate());
    }
}
