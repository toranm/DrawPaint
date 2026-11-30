//! The start page: the recent drawings as a gallery, and a way to begin a
//! new one.

use crate::{Action, Frame, NewCanvas, UiState};

/// Side of a gallery tile, in points.
const TILE_SIDE: f32 = 168.0;
const TILE_SPACING: f32 = 16.0;

/// A square tile with something drawn in it and a caption under it.
/// Returns whether it was clicked.
fn tile(
    ui: &mut egui::Ui,
    caption: &str,
    hint: &str,
    paint: impl FnOnce(&egui::Painter, egui::Rect),
) -> bool {
    let mut clicked = false;
    ui.vertical(|ui| {
        ui.set_width(TILE_SIDE);
        let (rect, response) = ui.allocate_exact_size(egui::vec2(TILE_SIDE, TILE_SIDE), egui::Sense::click());
        let visuals = ui.style().interact(&response);
        ui.painter().rect_filled(rect, 8.0, visuals.bg_fill);
        paint(ui.painter(), rect.shrink(8.0));
        if response.hovered() {
            ui.painter().rect_stroke(
                rect,
                8.0,
                (2.0, ui.visuals().selection.bg_fill),
                egui::StrokeKind::Inside,
            );
        }
        ui.add(egui::Label::new(caption).truncate());
        clicked = response.on_hover_text(hint).clicked();
    });
    clicked
}

pub(crate) fn show(ui: &mut egui::Ui, state: &mut UiState, frame: &Frame<'_>, actions: &mut Vec<Action>) {
    let area = ui.available_rect_before_wrap();
    ui.painter().rect_filled(area, 0.0, ui.visuals().panel_fill);
    let mut content = ui.new_child(egui::UiBuilder::new().max_rect(area.shrink(24.0)));
    let ui = &mut content;

    ui.horizontal(|ui| {
        ui.heading("DrawPaint");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Volver al lienzo").on_hover_text("Sigue con el dibujo que hay abierto.").clicked() {
                state.home_open = false;
            }
            if ui.button("Abrir archivo…").on_hover_text("Ctrl+O").clicked() {
                actions.push(Action::Open);
                state.home_open = false;
            }
        });
    });
    ui.add_space(4.0);
    ui.weak(if frame.gallery.is_empty() {
        "Aquí aparecerán tus dibujos. Empieza uno nuevo con el botón +."
    } else {
        "Tus últimos dibujos"
    });
    ui.add_space(12.0);

    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(TILE_SPACING, TILE_SPACING);
            let accent = ui.visuals().selection.bg_fill;
            let plus = |painter: &egui::Painter, rect: egui::Rect| {
                // A large plus sign.
                let (center, arm) = (rect.center(), rect.width() * 0.22);
                let stroke = egui::Stroke::new(6.0, accent);
                painter.line_segment([center - egui::vec2(arm, 0.0), center + egui::vec2(arm, 0.0)], stroke);
                painter.line_segment([center - egui::vec2(0.0, arm), center + egui::vec2(0.0, arm)], stroke);
            };
            if tile(ui, "Lienzo nuevo", "Empieza un dibujo nuevo (Ctrl+N)", plus) {
                state.new_canvas = Some(NewCanvas::like(frame.document));
            }
            for (index, item) in frame.gallery.iter().enumerate() {
                let thumbnail = item.thumbnail;
                let picture = |painter: &egui::Painter, rect: egui::Rect| match thumbnail {
                    Some((texture, [width, height])) => {
                        // Fitted in the square, keeping its shape.
                        let scale = rect.width() / width.max(height).max(1.0);
                        let shown =
                            egui::Rect::from_center_size(rect.center(), egui::vec2(width, height) * scale);
                        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                        painter.image(texture, shown, uv, egui::Color32::WHITE);
                    }
                    None => {
                        let font = egui::FontId::proportional(13.0);
                        let color = egui::Color32::from_gray(140);
                        painter.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "Sin vista previa",
                            font,
                            color,
                        );
                    }
                };
                if tile(ui, item.name, item.name, picture) {
                    actions.push(Action::OpenRecent(index));
                    state.home_open = false;
                }
            }
        });
    });
}
