//! The colour picker: a ring of hues around a square of saturation and
//! brightness.

use std::f32::consts::TAU;

use egui::ecolor::Hsva;
use egui::{pos2, vec2, Color32, Pos2, Rect, Sense, Shape, Stroke};

use crate::UiState;

/// Side of the whole picker, in points.
const SIDE: f32 = 188.0;
/// Width of the hue ring, in points.
const RING: f32 = 18.0;
const RING_SEGMENTS: usize = 96;
/// Cells along each side of the square. Colour is interpolated inside each.
const SQUARE_CELLS: usize = 16;

/// Which part of the picker a drag began on.
#[derive(Clone, Copy, PartialEq)]
enum Grabbed {
    Ring,
    Square,
}

fn color_of(hue: f32, saturation: f32, value: f32) -> Color32 {
    let [r, g, b] = Hsva::new(hue, saturation, value, 1.0).to_srgb();
    Color32::from_rgb(r, g, b)
}

/// Brings `state.hsv` in line with the paint colour when something else
/// changed it, keeping the hue of greys and the saturation of black, which
/// the colour alone cannot tell.
fn sync(state: &mut UiState) {
    let [hue, saturation, value] = state.hsv;
    if Hsva::new(hue, saturation, value, 1.0).to_srgb() == state.color_bytes() {
        return;
    }
    let fresh = Hsva::from_srgb(state.color_bytes());
    state.hsv = [
        if fresh.s > 0.0 && fresh.v > 0.0 { fresh.h } else { hue },
        if fresh.v > 0.0 { fresh.s } else { saturation },
        fresh.v,
    ];
}

/// The square inscribed in the hole of the ring.
fn square_in(center: Pos2, inner_radius: f32) -> Rect {
    let half = inner_radius / std::f32::consts::SQRT_2 - 4.0;
    Rect::from_center_size(center, vec2(half, half) * 2.0)
}

/// Shows the picker and changes the paint colour when it is used.
pub(crate) fn wheel(ui: &mut egui::Ui, state: &mut UiState) {
    sync(state);
    let (rect, response) = ui.allocate_exact_size(vec2(SIDE, SIDE), Sense::click_and_drag());
    let center = rect.center();
    let outer = SIDE * 0.5 - 2.0;
    let inner = outer - RING;
    let square = square_in(center, inner);
    let [mut hue, mut saturation, mut value] = state.hsv;

    // What was grabbed stays grabbed until the pointer lifts, so a drag
    // that began on the ring can leave it without jumping to the square.
    let id = response.id;
    if let Some(pos) = response.interact_pointer_pos() {
        let mut grabbed = ui.data(|data| data.get_temp::<Grabbed>(id));
        if response.drag_started() || response.clicked() || grabbed.is_none() {
            let distance = pos.distance(center);
            grabbed = if square.expand(3.0).contains(pos) {
                Some(Grabbed::Square)
            } else if distance >= inner - 4.0 && distance <= outer + 6.0 {
                Some(Grabbed::Ring)
            } else {
                None
            };
        }
        match grabbed {
            Some(Grabbed::Ring) => {
                let offset = pos - center;
                hue = (offset.y.atan2(offset.x) / TAU).rem_euclid(1.0);
            }
            Some(Grabbed::Square) => {
                saturation = ((pos.x - square.left()) / square.width()).clamp(0.0, 1.0);
                value = 1.0 - ((pos.y - square.top()) / square.height()).clamp(0.0, 1.0);
            }
            None => {}
        }
        ui.data_mut(|data| match grabbed {
            Some(grabbed) => {
                data.insert_temp(id, grabbed);
            }
            None => data.remove::<Grabbed>(id),
        });
        if grabbed.is_some() && [hue, saturation, value] != state.hsv {
            state.hsv = [hue, saturation, value];
            state.set_color_bytes(Hsva::new(hue, saturation, value, 1.0).to_srgb());
        }
    } else {
        ui.data_mut(|data| data.remove::<Grabbed>(id));
    }

    let painter = ui.painter();
    // The ring: every hue at full strength.
    let mut ring = egui::Mesh::default();
    for step in 0..=RING_SEGMENTS {
        let turn = step as f32 / RING_SEGMENTS as f32;
        let direction = vec2((turn * TAU).cos(), (turn * TAU).sin());
        let color = color_of(turn.rem_euclid(1.0), 1.0, 1.0);
        ring.colored_vertex(center + direction * outer, color);
        ring.colored_vertex(center + direction * inner, color);
        if step > 0 {
            let base = (step as u32 - 1) * 2;
            ring.add_triangle(base, base + 1, base + 2);
            ring.add_triangle(base + 1, base + 3, base + 2);
        }
    }
    painter.add(Shape::mesh(ring));

    // The square: saturation to the right, brightness upwards.
    let mut grid = egui::Mesh::default();
    let cells = SQUARE_CELLS;
    for row in 0..=cells {
        for column in 0..=cells {
            let (s, v) = (column as f32 / cells as f32, 1.0 - row as f32 / cells as f32);
            let at = pos2(square.left() + s * square.width(), square.top() + (1.0 - v) * square.height());
            grid.colored_vertex(at, color_of(hue, s, v));
        }
    }
    for row in 0..cells {
        for column in 0..cells {
            let base = (row * (cells + 1) + column) as u32;
            let below = base + cells as u32 + 1;
            grid.add_triangle(base, base + 1, below);
            grid.add_triangle(base + 1, below + 1, below);
        }
    }
    painter.add(Shape::mesh(grid));

    // Markers: one on the ring, one in the square.
    let marker = |at: Pos2, radius: f32| {
        painter.circle_stroke(at, radius, Stroke::new(2.5, Color32::BLACK));
        painter.circle_stroke(at, radius, Stroke::new(1.2, Color32::WHITE));
    };
    let direction = vec2((hue * TAU).cos(), (hue * TAU).sin());
    marker(center + direction * (inner + RING * 0.5), RING * 0.5 - 2.0);
    marker(
        pos2(square.left() + saturation * square.width(), square.top() + (1.0 - value) * square.height()),
        5.0,
    );
}

/// The paint colour as a swatch with its value as numbers that can be typed.
pub(crate) fn numbers(ui: &mut egui::Ui, state: &mut UiState) {
    let mut color = state.color_bytes();
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
        let [r, g, b] = color;
        ui.painter().rect_filled(rect, 4.0, Color32::from_rgb(r, g, b));
        ui.painter().rect_stroke(rect, 4.0, (1.0, Color32::from_gray(90)), egui::StrokeKind::Inside);
        for (channel, name) in color.iter_mut().zip(["R", "G", "B"]) {
            ui.add(egui::DragValue::new(channel).prefix(format!("{name} ")));
        }
    });
    if color != state.color_bytes() {
        state.set_color_bytes(color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hue_survives_grey_and_black() {
        let mut state = UiState { hsv: [0.6, 0.8, 0.9], ..Default::default() };
        state.set_color_bytes(Hsva::new(0.6, 0.8, 0.9, 1.0).to_srgb());
        sync(&mut state);
        assert_eq!(state.hsv, [0.6, 0.8, 0.9], "in step already: left alone");

        // Picked elsewhere as a grey: the hue stays where it was.
        state.set_color_bytes([128, 128, 128]);
        sync(&mut state);
        assert_eq!((state.hsv[0], state.hsv[1]), (0.6, 0.0));
        // Black keeps hue and saturation both.
        state.hsv = [0.6, 0.8, 0.9];
        state.set_color_bytes([0, 0, 0]);
        sync(&mut state);
        assert_eq!(state.hsv, [0.6, 0.8, 0.0]);
        // A real colour takes over all three.
        state.set_color_bytes([255, 0, 0]);
        sync(&mut state);
        assert_eq!(state.hsv, [0.0, 1.0, 1.0]);
    }

    #[test]
    fn the_square_fits_inside_the_ring() {
        let center = pos2(100.0, 100.0);
        let square = square_in(center, 70.0);
        for corner in [square.left_top(), square.right_bottom()] {
            assert!(corner.distance(center) < 70.0);
        }
    }
}
