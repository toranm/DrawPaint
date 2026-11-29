use egui::{Id, Modal};

use crate::{Action, Frame, UiState};

pub(crate) fn show(ctx: &egui::Context, state: &mut UiState, frame: &Frame<'_>, actions: &mut Vec<Action>) {
    crate::panels::filter_window(ctx, frame, actions);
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
    } else if state.gallery_open && state.new_canvas.is_none() {
        gallery(ctx, state, frame, actions);
    } else if let Some(size) = &mut state.new_canvas {
        let max = frame.max_canvas_side;
        let mut close = false;
        Modal::new(Id::unique("new_canvas")).show(ctx, |ui| {
            ui.heading("Lienzo nuevo");
            egui::Grid::new("new_canvas_size").show(ui, |ui| {
                ui.label("Ancho");
                ui.add(egui::DragValue::new(&mut size[0]).range(1..=max).suffix(" px"));
                ui.end_row();
                ui.label("Alto");
                ui.add(egui::DragValue::new(&mut size[1]).range(1..=max).suffix(" px"));
                ui.end_row();
            });
            ui.weak(format!("Máximo en este equipo: {max} px por lado"));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Crear").clicked() {
                    actions.push(Action::New { width: size[0], height: size[1] });
                    close = true;
                }
                if ui.button("Cancelar").clicked() {
                    close = true;
                }
            });
        });
        if close {
            state.new_canvas = None;
        }
    }
}

/// Side of a gallery thumbnail, in points.
const THUMBNAIL_SIDE: f32 = 128.0;
const GALLERY_COLUMNS: usize = 4;

/// The recent drawings as a grid of thumbnails to pick from.
fn gallery(ctx: &egui::Context, state: &mut UiState, frame: &Frame<'_>, actions: &mut Vec<Action>) {
    Modal::new(Id::unique("gallery")).show(ctx, |ui| {
        ui.heading("Tus dibujos");
        ui.add_space(4.0);
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            egui::Grid::new("gallery_grid").spacing([12.0, 12.0]).show(ui, |ui| {
                for (index, item) in frame.gallery.iter().enumerate() {
                    ui.vertical(|ui| {
                        ui.set_width(THUMBNAIL_SIDE);
                        let clicked = match item.thumbnail {
                            Some((texture, [width, height])) => {
                                // Fit the picture in the square, keeping its shape.
                                let scale = THUMBNAIL_SIDE / width.max(height).max(1.0);
                                let size = egui::vec2(width * scale, height * scale);
                                let image = egui::load::SizedTexture::new(texture, size);
                                ui.add_sized([THUMBNAIL_SIDE, THUMBNAIL_SIDE], egui::Button::image(image))
                                    .clicked()
                            }
                            None => ui
                                .add_sized(
                                    [THUMBNAIL_SIDE, THUMBNAIL_SIDE],
                                    egui::Button::new("Sin vista previa"),
                                )
                                .clicked(),
                        };
                        ui.add(egui::Label::new(item.name).truncate());
                        if clicked {
                            actions.push(Action::OpenRecent(index));
                            state.gallery_open = false;
                        }
                    });
                    if (index + 1) % GALLERY_COLUMNS == 0 {
                        ui.end_row();
                    }
                }
            });
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Lienzo nuevo…").clicked() {
                let document = frame.document;
                state.new_canvas = Some([document.width(), document.height()]);
                state.gallery_open = false;
            }
            if ui.button("Abrir otro…").clicked() {
                actions.push(Action::Open);
                state.gallery_open = false;
            }
            if ui.button("Cerrar").clicked() {
                state.gallery_open = false;
            }
        });
    });
}
