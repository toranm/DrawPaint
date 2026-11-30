use egui::{Id, Modal};

use crate::{Action, Frame, UiState};

pub(crate) fn show(ctx: &egui::Context, state: &mut UiState, frame: &Frame<'_>, actions: &mut Vec<Action>) {
    crate::panels::filter_window(ctx, state, frame, actions);
    // One modal at a time, most urgent first.
    if let Some(error) = frame.error {
        Modal::new(Id::unique("error")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading("No se pudo completar la operación");
            ui.label(error);
            ui.add_space(8.0);
            if ui.button("Aceptar").clicked() {
                actions.push(Action::DismissError);
            }
        });
    } else if let Some(notice) = frame.notice {
        Modal::new(Id::unique("notice")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.label(notice);
            ui.add_space(8.0);
            if ui.button("Aceptar").clicked() {
                actions.push(Action::DismissNotice);
            }
        });
    } else if let Some(recovery) = frame.recovery {
        Modal::new(Id::unique("recovery")).show(ctx, |ui| {
            ui.set_max_width(420.0);
            ui.heading("Trabajo sin guardar");
            ui.label("DrawPaint no se cerró correctamente la última vez. Se conserva una copia de:");
            ui.strong(recovery);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Recuperar").clicked() {
                    actions.push(Action::Recover);
                }
                if ui.button("Descartar").on_hover_text("Borra la copia para siempre.").clicked() {
                    actions.push(Action::DiscardRecovery);
                }
            });
        });
    } else if frame.confirm_unsaved {
        Modal::new(Id::unique("unsaved")).show(ctx, |ui| {
            ui.heading("Hay cambios sin guardar");
            ui.label("Si continúas sin guardar, se perderán.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Guardar").clicked() {
                    actions.push(Action::UnsavedSave);
                }
                if ui.button("Descartar").clicked() {
                    actions.push(Action::UnsavedDiscard);
                }
                if ui.button("Cancelar").clicked() {
                    actions.push(Action::UnsavedCancel);
                }
            });
        });
    } else if state.new_canvas.is_some() {
        new_canvas(ctx, state, frame, actions);
    }
}

/// Canvas sizes offered ready-made: name, width and height in pixels.
const CANVAS_PRESETS: [(&str, u32, u32); 8] = [
    ("Cuadrado", 2048, 2048),
    ("Cuadrado grande", 4096, 4096),
    ("Retrato 3:4", 1536, 2048),
    ("Pantalla Full HD", 1920, 1080),
    ("Pantalla 4K", 3840, 2160),
    ("A4 a 300 ppp", 2480, 3508),
    ("A5 a 300 ppp", 1748, 2480),
    ("Viñeta web", 800, 1280),
];
/// Paper colours offered ready-made.
const PAPER_PRESETS: [(&str, [u8; 3]); 4] = [
    ("Blanco", [255, 255, 255]),
    ("Crema", [245, 238, 220]),
    ("Gris", [128, 128, 128]),
    ("Negro", [0, 0, 0]),
];
/// Canvases with a side beyond this get a warning about memory.
const LARGE_CANVAS_SIDE: u32 = 8192;
/// Side of the box the new canvas is previewed in, in points.
const CANVAS_PREVIEW_SIDE: f32 = 190.0;

fn new_canvas(ctx: &egui::Context, state: &mut UiState, frame: &Frame<'_>, actions: &mut Vec<Action>) {
    let Some(mut canvas) = state.new_canvas else { return };
    let max = frame.max_canvas_side;
    let mut close = false;
    Modal::new(Id::unique("new_canvas")).show(ctx, |ui| {
        ui.heading("Lienzo nuevo");
        ui.add_space(4.0);
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(230.0);
                let current = CANVAS_PRESETS.iter().find(|(_, w, h)| [*w, *h] == canvas.size);
                egui::ComboBox::from_label("Tamaño")
                    .selected_text(current.map_or("A medida", |(name, ..)| name))
                    .show_ui(ui, |ui| {
                        for (name, width, height) in CANVAS_PRESETS {
                            let fits = width <= max && height <= max;
                            let label = format!("{name} · {width} × {height}");
                            let chosen = canvas.size == [width, height];
                            if ui.add_enabled(fits, egui::Button::selectable(chosen, label)).clicked() {
                                canvas.size = [width, height];
                            }
                        }
                    });
                egui::Grid::new("new_canvas_size").show(ui, |ui| {
                    ui.label("Ancho");
                    ui.add(egui::DragValue::new(&mut canvas.size[0]).range(1..=max).suffix(" px"));
                    ui.end_row();
                    ui.label("Alto");
                    ui.add(egui::DragValue::new(&mut canvas.size[1]).range(1..=max).suffix(" px"));
                    ui.end_row();
                });
                if ui.button("Girar").on_hover_text("Intercambia ancho y alto.").clicked() {
                    canvas.size.swap(0, 1);
                }
                ui.add_space(6.0);
                ui.label("Color del papel");
                ui.horizontal(|ui| {
                    ui.color_edit_button_srgb(&mut canvas.background);
                    for (name, color) in PAPER_PRESETS {
                        if ui.selectable_label(canvas.background == color, name).clicked() {
                            canvas.background = color;
                        }
                    }
                });
                ui.weak(format!("Máximo en este equipo: {max} px por lado"));
                if canvas.size.iter().any(|side| *side > LARGE_CANVAS_SIDE) {
                    let megabytes = u64::from(canvas.size[0]) * u64::from(canvas.size[1]) * 4 / (1024 * 1024);
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!(
                            "Lienzo muy grande: cada capa ocupa {megabytes} MB de memoria de vídeo. \
                             Con varias capas el equipo puede quedarse sin memoria."
                        ),
                    );
                }
            });
            ui.add_space(8.0);
            // The canvas in miniature: its shape and the colour of its paper.
            let side = CANVAS_PREVIEW_SIDE;
            let (area, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
            let [width, height] = canvas.size.map(|length| length.max(1) as f32);
            let shape = egui::vec2(width, height) / width.max(height) * (side - 16.0);
            let paper = egui::Rect::from_center_size(area.center(), shape.max(egui::vec2(2.0, 2.0)));
            let [r, g, b] = canvas.background;
            let painter = ui.painter();
            painter.rect_filled(area, 4.0, ui.visuals().extreme_bg_color);
            painter.rect_filled(paper, 0.0, egui::Color32::from_rgb(r, g, b));
            painter.rect_stroke(paper, 0.0, (1.0, egui::Color32::from_gray(110)), egui::StrokeKind::Outside);
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Crear").clicked() {
                let [width, height] = canvas.size;
                let background = canvas.background.map(|c| f32::from(c) / 255.0);
                actions.push(Action::New { width, height, background });
                state.home_open = false;
                close = true;
            }
            if ui.button("Cancelar").clicked() {
                close = true;
            }
        });
    });
    state.new_canvas = (!close).then_some(canvas);
}
