//! The editor of a gradient map: the gradient, ready-made and saved ones to
//! pick, its colours one by one, and the curve each one mixes into the
//! next by.

use dp_core::{Gradient, GradientStop};
use egui::{pos2, vec2, Align2, Color32, Pos2, Rect, Sense, Shape, Slider, Stroke, StrokeKind};

use crate::{icons, UiState};

const WIDTH: f32 = 300.0;
/// Side of the mixing curve's graph, in points.
const GRAPH_SIDE: f32 = 150.0;

/// Paints `gradient` from left to right across `rect`.
fn paint(painter: &egui::Painter, rect: Rect, gradient: &Gradient) {
    const STEPS: usize = 96;
    let mut mesh = egui::Mesh::default();
    for step in 0..=STEPS {
        let along = step as f32 / STEPS as f32;
        let [r, g, b] = gradient.color_at(along);
        let color = Color32::from_rgb(r, g, b);
        let x = rect.left() + along * rect.width();
        mesh.colored_vertex(pos2(x, rect.top()), color);
        mesh.colored_vertex(pos2(x, rect.bottom()), color);
        if step > 0 {
            let base = (step as u32 - 1) * 2;
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base + 1, base + 3, base + 2);
        }
    }
    painter.add(Shape::mesh(mesh));
    painter.rect_stroke(rect, 0.0, (1.0, Color32::from_gray(90)), StrokeKind::Outside);
}

/// A gradient with its name over it, to pick from a list. Returns whether
/// it was clicked.
fn row(ui: &mut egui::Ui, width: f32, name: &str, gradient: &Gradient, selected: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 20.0), Sense::click());
    paint(ui.painter(), rect, gradient);
    let font = egui::FontId::proportional(12.0);
    let at = rect.right_center() - vec2(6.0, 0.0);
    // Legible over any colour.
    ui.painter().text(at + vec2(1.0, 1.0), Align2::RIGHT_CENTER, name, font.clone(), Color32::BLACK);
    ui.painter().text(at, Align2::RIGHT_CENTER, name, font, Color32::WHITE);
    if selected {
        ui.painter().rect_stroke(rect, 0.0, (2.0, ui.visuals().selection.bg_fill), StrokeKind::Outside);
    }
    response.clicked()
}

/// The curve a colour mixes into the next one by, with two handles to bend
/// it. Returns the curve as it is after any dragging.
fn curve_graph(ui: &mut egui::Ui, mut ease: [f32; 4]) -> [f32; 4] {
    let (rect, _) = ui.allocate_exact_size(vec2(GRAPH_SIDE, GRAPH_SIDE), Sense::hover());
    let graph = rect.shrink(8.0);
    // x runs right, the amount of the next colour runs up.
    let to_screen =
        |x: f32, y: f32| pos2(graph.left() + x * graph.width(), graph.bottom() - y * graph.height());
    let from_screen = |pos: Pos2| {
        let x = (pos.x - graph.left()) / graph.width();
        let y = (graph.bottom() - pos.y) / graph.height();
        (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0))
    };

    for index in [0, 2] {
        let handle = to_screen(ease[index], ease[index + 1]);
        let area = Rect::from_center_size(handle, vec2(18.0, 18.0));
        let response = ui.interact(area, ui.scope_id().with(("ease", index)), Sense::drag());
        if let Some(pos) = response.interact_pointer_pos().filter(|_| response.dragged()) {
            (ease[index], ease[index + 1]) = from_screen(pos);
        }
    }

    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    let grid = Stroke::new(1.0, Color32::from_gray(60));
    for quarter in 0..=4 {
        let at = quarter as f32 / 4.0;
        painter.line_segment([to_screen(at, 0.0), to_screen(at, 1.0)], grid);
        painter.line_segment([to_screen(0.0, at), to_screen(1.0, at)], grid);
    }
    let shaped = GradientStop { ease, ..GradientStop::new(0.0, [0; 3]) };
    let points: Vec<Pos2> = (0..=48)
        .map(|step| {
            let x = step as f32 / 48.0;
            to_screen(x, shaped.mix(x))
        })
        .collect();
    let accent = Color32::from_rgb(150, 140, 255);
    for (index, anchor) in [(0, to_screen(0.0, 0.0)), (2, to_screen(1.0, 1.0))] {
        let handle = to_screen(ease[index], ease[index + 1]);
        painter.line_segment([anchor, handle], Stroke::new(1.0, accent));
        painter.circle_filled(handle, 4.5, accent);
        painter.circle_stroke(handle, 4.5, Stroke::new(1.0, Color32::BLACK));
    }
    painter.add(Shape::line(points, Stroke::new(2.0, Color32::WHITE)));
    ease
}

/// The colours of the gradient, one row each. Returns the row whose
/// "curve" button was pressed.
fn stop_rows(ui: &mut egui::Ui, gradient: &mut Gradient, shaping: usize) -> Option<usize> {
    let (mut removed, mut chosen) = (None, None);
    let count = gradient.stops().len();
    for index in 0..count {
        let mut stop = gradient.stops()[index];
        ui.horizontal(|ui| {
            ui.color_edit_button_srgb(&mut stop.color);
            let slider = Slider::new(&mut stop.position, 0.0..=1.0);
            ui.add(slider.custom_formatter(|v, _| format!("{:.0} %", v * 100.0)));
            if icons::enabled_button(ui, count > 2, icons::TRASH, "Quitar este color").clicked() {
                removed = Some(index);
            }
            // The last colour has no next one to mix into.
            if index + 1 < count
                && ui
                    .selectable_label(shaping == index, "Curva")
                    .on_hover_text("Ajusta cómo se mezcla este color con el siguiente.")
                    .clicked()
            {
                chosen = Some(index);
            }
        });
        if stop != gradient.stops()[index] {
            // A colour stays between its neighbours, so the row being
            // dragged does not change places under the pointer.
            let stops = gradient.stops();
            let low = index.checked_sub(1).map_or(0.0, |before| stops[before].position);
            let high = stops.get(index + 1).map_or(1.0, |after| after.position);
            stop.position = stop.position.clamp(low, high);
            gradient.set_stop(index, stop);
        }
    }
    if let Some(index) = removed {
        gradient.remove_stop(index);
    }
    chosen
}

pub(crate) fn editor(ui: &mut egui::Ui, state: &mut UiState, gradient: &mut Gradient) {
    ui.set_width(WIDTH);
    let (bar, _) = ui.allocate_exact_size(vec2(WIDTH, 26.0), Sense::hover());
    paint(ui.painter(), bar, gradient);
    // A tick under the bar for each colour.
    for stop in gradient.stops() {
        let tip = pos2(bar.left() + stop.position * bar.width(), bar.bottom() + 1.0);
        let points = vec![tip, tip + vec2(-4.0, 6.0), tip + vec2(4.0, 6.0)];
        ui.painter().add(Shape::convex_polygon(points, Color32::WHITE, Stroke::NONE));
    }
    ui.add_space(8.0);
    ui.weak("Los tonos oscuros toman el color de la izquierda; los claros, el de la derecha.");

    ui.strong("Degradados");
    let mut deleted = None;
    egui::ScrollArea::vertical().max_height(112.0).show(ui, |ui| {
        for (index, (name, saved)) in state.gradients.iter().enumerate() {
            ui.horizontal(|ui| {
                if row(ui, WIDTH - 54.0, name, saved, gradient == saved) {
                    *gradient = *saved;
                }
                if icons::button(ui, icons::TRASH, "Borrar este degradado guardado").clicked() {
                    deleted = Some(index);
                }
            });
        }
        for (name, preset) in Gradient::PRESETS {
            if row(ui, WIDTH - 16.0, name, &preset, *gradient == preset) {
                *gradient = preset;
            }
            ui.add_space(3.0);
        }
    });
    if let Some(index) = deleted {
        state.gradients.remove(index);
        state.gradients_dirty = true;
    }
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut state.gradient_name).hint_text("Nombre").desired_width(150.0));
        let named = !state.gradient_name.trim().is_empty();
        let hint = "Guarda este degradado para usarlo otra vez.";
        if ui.add_enabled(named, egui::Button::new("Guardar")).on_hover_text(hint).clicked() {
            state.save_gradient(*gradient);
        }
    });

    ui.strong("Colores");
    // Which colour's mixing curve is being shaped, remembered between frames.
    let shaping_id = ui.scope_id().with("shaping");
    let mut shaping: usize = ui.data(|data| data.get_temp(shaping_id)).unwrap_or(0);
    if let Some(chosen) = stop_rows(ui, gradient, shaping) {
        shaping = chosen;
    }
    let room = gradient.stops().len() < dp_core::gradient::MAX_GRADIENT_STOPS;
    if ui.add_enabled(room, egui::Button::new("Añadir color")).clicked() {
        gradient.add_stop();
    }
    shaping = shaping.min(gradient.stops().len() - 2);
    ui.data_mut(|data| data.insert_temp(shaping_id, shaping));

    ui.strong(format!("Curva de mezcla: del color {} al {}", shaping + 1, shaping + 2));
    let mut stop = gradient.stops()[shaping];
    ui.horizontal_top(|ui| {
        stop.ease = curve_graph(ui, stop.ease);
        ui.vertical(|ui| {
            let shapes = [
                ("Lineal", GradientStop::LINEAR),
                ("Suave", GradientStop::SMOOTH),
                ("Tardía", GradientStop::LATE),
                ("Temprana", GradientStop::EARLY),
            ];
            for (name, ease) in shapes {
                if ui.selectable_label(stop.ease == ease, name).clicked() {
                    stop.ease = ease;
                }
            }
            ui.add_space(4.0);
            ui.weak("Arrastra los dos puntos para dar forma a la curva.");
        });
    });
    if stop != gradient.stops()[shaping] {
        gradient.set_stop(shaping, stop);
    }
}
