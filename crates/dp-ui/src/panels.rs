use dp_brush::{BrushKind, BrushParams, BrushTip, TextureUse};
use dp_core::{BlendMode, Filter, Guides, LayerProps, RulerKind, ShapeKind, SymmetryKind};
use dp_input::DeviceKind;
use egui::{Button, Slider};

use crate::{icons, Action, Frame, Tool, UiState};

/// Widest brush offered by the size slider, in canvas pixels.
const MAX_BRUSH_SIZE: f32 = *BrushParams::SIZE_RANGE.end();
const SIDE_PANEL_WIDTH: f32 = 230.0;

/// Adds a menu entry that reports `action` when clicked.
fn menu_item(ui: &mut egui::Ui, actions: &mut Vec<Action>, label: &str, shortcut: &str, action: Action) {
    if ui.add(Button::new(label).shortcut_text(shortcut)).clicked() {
        actions.push(action);
    }
}

pub(crate) fn menu_bar(ui: &mut egui::Ui, state: &mut UiState, frame: &Frame<'_>, actions: &mut Vec<Action>) {
    egui::Panel::top("menu_bar").show(ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("Archivo", |ui| {
                if ui.add(Button::new("Nuevo…").shortcut_text("Ctrl+N")).clicked() {
                    state.new_canvas = Some(crate::NewCanvas::like(frame.document));
                }
                menu_item(ui, actions, "Abrir…", "Ctrl+O", Action::Open);
                if ui.button("Inicio").on_hover_text("Tus dibujos recientes.").clicked() {
                    state.home_open = true;
                }
                ui.separator();
                menu_item(ui, actions, "Guardar", "Ctrl+S", Action::Save);
                menu_item(ui, actions, "Guardar como…", "Ctrl+Mayús+S", Action::SaveAs);
                menu_item(ui, actions, "Exportar imagen…", "Ctrl+E", Action::Export);
            });
            ui.menu_button("Editar", |ui| {
                let undo = Button::new("Deshacer").shortcut_text("Ctrl+Z");
                if ui.add_enabled(frame.can_undo, undo).clicked() {
                    actions.push(Action::Undo);
                }
                let redo = Button::new("Rehacer").shortcut_text("Ctrl+Y");
                if ui.add_enabled(frame.can_redo, redo).clicked() {
                    actions.push(Action::Redo);
                }
                ui.separator();
                menu_item(ui, actions, "Cortar", "Ctrl+X", Action::Cut);
                menu_item(ui, actions, "Copiar", "Ctrl+C", Action::Copy);
                let paste = Button::new("Pegar").shortcut_text("Ctrl+V");
                if ui.add_enabled(frame.can_paste, paste).clicked() {
                    actions.push(Action::Paste);
                }
                menu_item(ui, actions, "Borrar", "Supr", Action::ClearSelected);
                let transform = Button::new("Transformar").shortcut_text("Ctrl+T");
                if ui.add_enabled(!frame.transforming, transform).clicked() {
                    actions.push(Action::BeginTransform);
                }
            });
            ui.menu_button("Selección", |ui| {
                menu_item(ui, actions, "Seleccionar todo", "Ctrl+A", Action::SelectAll);
                let selected = frame.document.selection().is_some();
                let deselect = Button::new("Deseleccionar").shortcut_text("Ctrl+D");
                if ui.add_enabled(selected, deselect).clicked() {
                    actions.push(Action::Deselect);
                }
                menu_item(ui, actions, "Invertir", "Ctrl+Mayús+I", Action::InvertSelection);
            });
            ui.menu_button("Filtro", |ui| {
                for filter in Filter::ALL {
                    let label = format!("{}…", filter_name(filter));
                    if ui.add_enabled(frame.filter.is_none(), Button::new(label)).clicked() {
                        actions.push(Action::BeginFilter(filter));
                    }
                }
            });
            if let Some(timelapse) = frame.timelapse {
                ui.menu_button("Timelapse", |ui| {
                    let mut recording = timelapse.recording;
                    if ui.checkbox(&mut recording, "Grabar").changed() {
                        actions.push(Action::SetTimelapseRecording(recording));
                    }
                    ui.weak(format!("{} fotogramas", timelapse.frames));
                    ui.separator();
                    let has_frames = timelapse.frames > 0 && frame.busy.is_none();
                    if ui.add_enabled(has_frames, Button::new("Exportar GIF…")).clicked() {
                        actions.push(Action::ExportTimelapseGif);
                    }
                    if ui.add_enabled(has_frames, Button::new("Exportar fotogramas…")).clicked() {
                        actions.push(Action::ExportTimelapseFrames);
                    }
                });
            }
            ui.menu_button("Ver", |ui| {
                menu_item(ui, actions, "Ajustar a la ventana", "Ctrl+0", Action::FitView);
                menu_item(ui, actions, "Tamaño real", "Ctrl+1", Action::ActualSize);
                menu_item(ui, actions, "Enderezar", "", Action::ResetRotation);
                ui.separator();
                if frame.reference.is_some() {
                    ui.checkbox(&mut state.reference_open, "Ventana de referencia");
                }
                menu_item(ui, actions, "Abrir imagen de referencia…", "", Action::OpenReference);
            });
            ui.separator();
            let document = frame.document;
            ui.label(format!(
                "{}{} · {} × {} px · {:.0} % · {:.0}°",
                frame.file_name.unwrap_or("Sin título"),
                if frame.modified { " •" } else { "" },
                document.width(),
                document.height(),
                frame.zoom * 100.0,
                frame.rotation_degrees
            ));
            if let Some(task) = frame.busy {
                ui.separator();
                ui.spinner();
                ui.label(task);
            }
        });
    });
}

/// The row of icon buttons under the menus, for what is used all the time.
pub(crate) fn command_bar(
    ui: &mut egui::Ui,
    state: &mut UiState,
    frame: &Frame<'_>,
    actions: &mut Vec<Action>,
) {
    egui::Panel::top("command_bar").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let mut command = |ui: &mut egui::Ui, enabled: bool, icon: &str, hint: &str, action: Action| {
                if icons::enabled_button(ui, enabled, icon, hint).clicked() {
                    actions.push(action);
                }
            };
            if icons::button(ui, icons::HOME, "Inicio: tus dibujos recientes").clicked() {
                state.home_open = true;
            }
            if icons::button(ui, icons::NEW_FILE, "Lienzo nuevo (Ctrl+N)").clicked() {
                state.new_canvas = Some(crate::NewCanvas::like(frame.document));
            }
            command(ui, true, icons::FOLDER_OPEN, "Abrir (Ctrl+O)", Action::Open);
            command(ui, true, icons::SAVE, "Guardar (Ctrl+S)", Action::Save);
            command(ui, true, icons::EXPORT, "Exportar imagen (Ctrl+E)", Action::Export);
            ui.separator();
            command(ui, frame.can_undo, icons::UNDO, "Deshacer (Ctrl+Z)", Action::Undo);
            command(ui, frame.can_redo, icons::REDO, "Rehacer (Ctrl+Y)", Action::Redo);
            ui.separator();
            command(ui, true, icons::CUT, "Cortar (Ctrl+X)", Action::Cut);
            command(ui, true, icons::COPY, "Copiar (Ctrl+C)", Action::Copy);
            command(ui, frame.can_paste, icons::PASTE, "Pegar (Ctrl+V)", Action::Paste);
            command(ui, true, icons::TRASH, "Borrar lo seleccionado (Supr)", Action::ClearSelected);
            command(
                ui,
                !frame.transforming,
                icons::TRANSFORM,
                "Transformar (Ctrl+T)",
                Action::BeginTransform,
            );
            ui.separator();
            let selected = frame.document.selection().is_some();
            command(ui, true, icons::SELECT_ALL, "Seleccionar todo (Ctrl+A)", Action::SelectAll);
            command(ui, selected, icons::DESELECT, "Deseleccionar (Ctrl+D)", Action::Deselect);
            command(
                ui,
                true,
                icons::SELECT_INVERT,
                "Invertir la selección (Ctrl+Mayús+I)",
                Action::InvertSelection,
            );
            ui.separator();
            command(ui, true, icons::ZOOM_OUT, "Alejar (Ctrl+−)", Action::Zoom(1.0 / 1.25));
            command(ui, true, icons::ZOOM_IN, "Acercar (Ctrl++)", Action::Zoom(1.25));
            command(ui, true, icons::FIT, "Ajustar a la ventana (Ctrl+0)", Action::FitView);
            command(ui, true, "1:1", "Tamaño real (Ctrl+1)", Action::ActualSize);
            command(ui, true, icons::STRAIGHTEN, "Enderezar la vista", Action::ResetRotation);
            ui.separator();
            if icons::toggle(
                ui,
                state.reference_open && frame.reference.is_some(),
                icons::REFERENCE,
                "Imagen de referencia",
            )
            .clicked()
            {
                if frame.reference.is_some() {
                    state.reference_open = !state.reference_open;
                } else {
                    actions.push(Action::OpenReference);
                }
            }
        });
    });
}

pub(crate) fn filter_name(filter: Filter) -> &'static str {
    match filter {
        Filter::BrightnessContrast { .. } => "Brillo y contraste",
        Filter::HueSaturation { .. } => "Tono, saturación y luminosidad",
        Filter::Invert => "Invertir colores",
        Filter::Grayscale => "Escala de grises",
        Filter::Posterize { .. } => "Posterizar",
        Filter::Blur { .. } => "Desenfoque gaussiano",
        Filter::Sharpen { .. } => "Enfocar",
        Filter::Mosaic { .. } => "Mosaico",
        Filter::GradientMap(_) => "Mapa de degradado",
    }
}

/// Paints `gradient` from left to right across `rect`.
fn paint_gradient(painter: &egui::Painter, rect: egui::Rect, gradient: &dp_core::Gradient) {
    const STEPS: usize = 64;
    let mut mesh = egui::Mesh::default();
    for step in 0..=STEPS {
        let along = step as f32 / STEPS as f32;
        let [r, g, b] = gradient.color_at(along);
        let color = egui::Color32::from_rgb(r, g, b);
        let x = rect.left() + along * rect.width();
        mesh.colored_vertex(egui::pos2(x, rect.top()), color);
        mesh.colored_vertex(egui::pos2(x, rect.bottom()), color);
        if step > 0 {
            let base = (step as u32 - 1) * 2;
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base + 1, base + 3, base + 2);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
    painter.rect_stroke(rect, 0.0, (1.0, egui::Color32::from_gray(90)), egui::StrokeKind::Outside);
}

/// The settings of a gradient map: the gradient, ready-made ones to pick,
/// and its colours one by one.
fn gradient_editor(ui: &mut egui::Ui, gradient: &mut dp_core::Gradient) {
    const WIDTH: f32 = 300.0;
    ui.set_width(WIDTH);
    let (bar, _) = ui.allocate_exact_size(egui::vec2(WIDTH, 26.0), egui::Sense::hover());
    paint_gradient(ui.painter(), bar, gradient);
    // A tick under the bar for each colour.
    for stop in gradient.stops() {
        let x = bar.left() + stop.position * bar.width();
        let tip = egui::pos2(x, bar.bottom() + 1.0);
        let points = vec![tip, tip + egui::vec2(-4.0, 6.0), tip + egui::vec2(4.0, 6.0)];
        ui.painter().add(egui::Shape::convex_polygon(points, egui::Color32::WHITE, egui::Stroke::NONE));
    }
    ui.add_space(8.0);
    ui.weak("Los tonos oscuros toman el color de la izquierda; los claros, el de la derecha.");

    ui.strong("Degradados");
    egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
        for (name, preset) in dp_core::Gradient::PRESETS {
            let (row, response) =
                ui.allocate_exact_size(egui::vec2(WIDTH - 16.0, 20.0), egui::Sense::click());
            paint_gradient(ui.painter(), row, &preset);
            let font = egui::FontId::proportional(12.0);
            let at = row.right_center() - egui::vec2(6.0, 0.0);
            // Legible over any colour.
            let shadow = at + egui::vec2(1.0, 1.0);
            ui.painter().text(shadow, egui::Align2::RIGHT_CENTER, name, font.clone(), egui::Color32::BLACK);
            ui.painter().text(at, egui::Align2::RIGHT_CENTER, name, font, egui::Color32::WHITE);
            if *gradient == preset {
                let stroke = (2.0, ui.visuals().selection.bg_fill);
                ui.painter().rect_stroke(row, 0.0, stroke, egui::StrokeKind::Outside);
            }
            if response.clicked() {
                *gradient = preset;
            }
            ui.add_space(3.0);
        }
    });

    ui.strong("Colores");
    let mut removed = None;
    let removable = gradient.stops().len() > 2;
    for index in 0..gradient.stops().len() {
        let mut stop = gradient.stops()[index];
        ui.horizontal(|ui| {
            ui.color_edit_button_srgb(&mut stop.color);
            let slider = Slider::new(&mut stop.position, 0.0..=1.0);
            ui.add(slider.custom_formatter(|v, _| format!("{:.0} %", v * 100.0)).text("Posición"));
            if icons::enabled_button(ui, removable, icons::TRASH, "Quitar este color").clicked() {
                removed = Some(index);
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
    let room = gradient.stops().len() < dp_core::gradient::MAX_GRADIENT_STOPS;
    if ui.add_enabled(room, Button::new("Añadir color")).clicked() {
        gradient.add_stop();
    }
}

/// A slider from -100 to +100 over a value from -1 to 1.
fn signed_slider<'a>(value: &'a mut f32, text: &str) -> Slider<'a> {
    Slider::new(value, -1.0..=1.0).custom_formatter(|v, _| format!("{:+.0}", v * 100.0)).text(text.to_owned())
}

/// The window with the settings of the filter being adjusted.
pub(crate) fn filter_window(ctx: &egui::Context, frame: &Frame<'_>, actions: &mut Vec<Action>) {
    let Some(current) = frame.filter else { return };
    let mut filter = current;
    egui::Window::new(filter_name(filter))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 48.0])
        .show(ctx, |ui| {
            match &mut filter {
                Filter::BrightnessContrast { brightness, contrast } => {
                    ui.add(signed_slider(brightness, "Brillo"));
                    ui.add(signed_slider(contrast, "Contraste"));
                }
                Filter::HueSaturation { hue, saturation, lightness } => {
                    ui.add(Slider::new(hue, -180.0..=180.0).suffix("°").fixed_decimals(0).text("Tono"));
                    ui.add(signed_slider(saturation, "Saturación"));
                    ui.add(signed_slider(lightness, "Luminosidad"));
                }
                Filter::Posterize { levels } => {
                    ui.add(Slider::new(levels, Filter::POSTERIZE_LEVELS).text("Niveles"));
                }
                Filter::Blur { radius } => {
                    let slider = Slider::new(radius, 0.0..=Filter::MAX_BLUR_RADIUS).logarithmic(true);
                    ui.add(slider.suffix(" px").fixed_decimals(0).text("Radio"));
                }
                Filter::Sharpen { amount } => {
                    ui.add(Slider::new(amount, 0.0..=Filter::MAX_SHARPEN).text("Intensidad"));
                }
                Filter::Mosaic { size } => {
                    ui.add(Slider::new(size, Filter::MOSAIC_SIZE).suffix(" px").text("Tamaño"));
                }
                Filter::GradientMap(gradient) => gradient_editor(ui, gradient),
                Filter::Invert | Filter::Grayscale => {}
            }
            if frame.document.selection().is_some() {
                ui.weak("Solo se filtra la zona seleccionada.");
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.button("Aplicar").on_hover_text("Intro").clicked() {
                    actions.push(Action::ApplyFilter);
                }
                if ui.button("Cancelar").on_hover_text("Esc").clicked() {
                    actions.push(Action::CancelFilter);
                }
            });
        });
    if filter != current {
        actions.push(Action::SetFilter(filter));
    }
}

fn tool_name(tool: Tool) -> (&'static str, &'static str) {
    match tool {
        Tool::Brush => ("Pincel", "B"),
        Tool::Fill => ("Cubo", "G"),
        Tool::Gradient => ("Degradado", "D"),
        Tool::Shape => ("Forma", "U"),
        Tool::SelectRect => ("Rectángulo", "M"),
        Tool::SelectLasso => ("Lazo", "L"),
        Tool::SelectWand => ("Varita", "W"),
    }
}

fn tool_icon(tool: Tool) -> &'static str {
    match tool {
        Tool::Brush => icons::BRUSH,
        Tool::Fill => icons::BUCKET,
        Tool::Gradient => icons::GRADIENT,
        Tool::Shape => icons::SHAPES,
        Tool::SelectRect => icons::SELECT_RECT,
        Tool::SelectLasso => icons::LASSO,
        Tool::SelectWand => icons::WAND,
    }
}

/// The narrow column of tool icons at the left edge.
fn tool_strip(ui: &mut egui::Ui, state: &mut UiState) {
    egui::Panel::left("tool_strip").resizable(false).exact_size(icons::BUTTON + 14.0).show(ui, |ui| {
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 4.0;
        let erasing = state.tool == Tool::Brush && state.brush.erase;
        for tool in Tool::ALL {
            let (name, key) = tool_name(tool);
            let selected = state.tool == tool && !(tool == Tool::Brush && erasing);
            if icons::toggle(ui, selected, tool_icon(tool), &format!("{name} ({key})")).clicked() {
                if tool == Tool::Brush && erasing {
                    // Back from the eraser to a brush that paints.
                    state.select_preset(0);
                }
                state.tool = tool;
            }
            if tool == Tool::Brush {
                // The eraser is a brush, but everyone looks for it here.
                if icons::toggle(ui, erasing, icons::ERASER, "Borrador (E)").clicked() {
                    let eraser = state.library.presets().iter().position(|preset| preset.params.erase);
                    if let Some(eraser) = eraser {
                        state.select_preset(eraser);
                    }
                }
            }
        }
    });
}

/// The picture in small, with the part the canvas area shows outlined.
/// Clicking or dragging on it moves the view there.
fn navigator(ui: &mut egui::Ui, frame: &Frame<'_>, actions: &mut Vec<Action>) {
    let Some(navigator) = frame.navigator else { return };
    let document = frame.document;
    let size = egui::vec2(document.width() as f32, document.height() as f32);
    let room = egui::vec2(ui.available_width(), NAVIGATOR_HEIGHT);
    let scale = (room.x / size.x).min(room.y / size.y);
    let (area, response) = ui.allocate_exact_size(room, egui::Sense::click_and_drag());
    let picture = egui::Rect::from_center_size(area.center(), size * scale);
    let painter = ui.painter().with_clip_rect(area);
    painter.rect_filled(area, 4.0, ui.visuals().extreme_bg_color);
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    painter.image(navigator.texture, picture, uv, egui::Color32::WHITE);
    let corners: Vec<egui::Pos2> =
        navigator.view.iter().map(|[x, y]| picture.min + egui::vec2(*x, *y) * scale).collect();
    painter.add(egui::Shape::closed_line(corners.clone(), (2.5, egui::Color32::from_black_alpha(160))));
    painter.add(egui::Shape::closed_line(corners, (1.2, egui::Color32::from_rgb(255, 90, 90))));
    if let Some(pos) = response.interact_pointer_pos() {
        let at = (pos - picture.min) / scale;
        actions.push(Action::CenterView([at.x, at.y]));
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        let mut command = |ui: &mut egui::Ui, icon: &str, hint: &str, action: Action| {
            if icons::button(ui, icon, hint).clicked() {
                actions.push(action);
            }
        };
        command(ui, icons::ZOOM_OUT, "Alejar (Ctrl+−)", Action::Zoom(1.0 / 1.25));
        command(ui, icons::ZOOM_IN, "Acercar (Ctrl++)", Action::Zoom(1.25));
        command(ui, icons::FIT, "Ajustar a la ventana (Ctrl+0)", Action::FitView);
        command(ui, icons::STRAIGHTEN, "Enderezar la vista", Action::ResetRotation);
        ui.add_space(6.0);
        ui.label(format!("{:.0} % · {:.0}°", frame.zoom * 100.0, frame.rotation_degrees));
    });
}

/// Height of the picture in the navigator, in points.
const NAVIGATOR_HEIGHT: f32 = 150.0;

pub(crate) fn tool_panel(
    ui: &mut egui::Ui,
    state: &mut UiState,
    frame: &Frame<'_>,
    actions: &mut Vec<Action>,
) {
    tool_strip(ui, state);
    egui::Panel::left("tools").resizable(false).default_size(SIDE_PANEL_WIDTH).show(ui, |ui| {
        // The colour stays in view at the bottom, whatever the tool.
        egui::Panel::bottom("color").resizable(false).show(ui, |ui| {
            ui.add_space(4.0);
            ui.vertical_centered(|ui| crate::color::wheel(ui, state));
            crate::color::numbers(ui, state);
            palette(ui, state, actions);
            ui.add_space(4.0);
        });
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(4.0);
            if frame.transforming {
                ui.heading("Transformar");
                ui.weak(
                    "Arrastra dentro para mover, una esquina para escalar y el tirador superior para rotar.",
                );
                ui.weak("Mayús al escalar: ancho y alto por separado.");
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let mut command = |ui: &mut egui::Ui, icon: &str, hint: &str, action: Action| {
                        if icons::button(ui, icon, hint).clicked() {
                            actions.push(action);
                        }
                    };
                    command(ui, icons::CHECK, "Aplicar (Intro)", Action::ApplyTransform);
                    command(ui, icons::CANCEL, "Cancelar (Esc)", Action::CancelTransform);
                    ui.separator();
                    command(
                        ui,
                        icons::ROTATE_LEFT,
                        "Girar 90° a la izquierda",
                        Action::RotateTransform(-90.0),
                    );
                    command(ui, icons::ROTATE_RIGHT, "Girar 90° a la derecha", Action::RotateTransform(90.0));
                    let flip = |horizontal| Action::FlipTransform { horizontal };
                    command(ui, icons::FLIP_HORIZONTAL, "Voltear de izquierda a derecha", flip(true));
                    command(ui, icons::FLIP_VERTICAL, "Voltear de arriba abajo", flip(false));
                });
                ui.separator();
            }
            match state.tool {
                Tool::Brush => brush_settings(ui, state, actions),
                Tool::Fill => {
                    ui.heading("Cubo");
                    flood_settings(ui, state);
                    ui.add(Slider::new(&mut state.flood.grow, 0..=8).suffix(" px").text("Expandir"))
                        .on_hover_text("Cuánto se extiende el relleno bajo el borde de las líneas.");
                }
                Tool::Gradient => {
                    ui.heading("Degradado");
                    ui.weak("Arrastra: el color se desvanece desde el inicio hasta el final del trazo.");
                    ui.radio_value(&mut state.radial_gradient, false, "Lineal");
                    ui.radio_value(&mut state.radial_gradient, true, "Radial");
                }
                Tool::Shape => {
                    ui.heading("Forma");
                    ui.horizontal(|ui| {
                        for kind in ShapeKind::ALL {
                            let name = match kind {
                                ShapeKind::Line => "Línea",
                                ShapeKind::Rectangle => "Rectángulo",
                                ShapeKind::Ellipse => "Elipse",
                            };
                            ui.selectable_value(&mut state.shape, kind, name);
                        }
                    });
                    ui.add_enabled(
                        state.shape.is_closed(),
                        egui::Checkbox::new(&mut state.shape_filled, "Rellenar"),
                    )
                    .on_hover_text("Desactivado, el contorno se traza con el pincel actual.");
                    ui.weak("Mayús: cuadrado, círculo o línea a 45°.");
                    if !(state.shape_filled && state.shape.is_closed()) {
                        ui.add(
                            Slider::new(&mut state.brush.size, 1.0..=MAX_BRUSH_SIZE)
                                .logarithmic(true)
                                .suffix(" px")
                                .text("Grosor"),
                        );
                    }
                    ui.add(percent_slider(&mut state.brush.opacity, "Opacidad"));
                }
                Tool::SelectWand => {
                    ui.heading("Varita");
                    flood_settings(ui, state);
                    selection_hint(ui);
                }
                Tool::SelectRect | Tool::SelectLasso => {
                    ui.heading("Selección");
                    selection_hint(ui);
                }
            }

            if state.tool.uses_guides() {
                ui.separator();
                guide_settings(ui, state.tool, frame, actions);
            }

            ui.separator();
            ui.collapsing("Puntero", |ui| {
                let pointer = frame.pointer;
                let device = match pointer.device {
                    Some(DeviceKind::Pen) => "Lápiz",
                    Some(DeviceKind::Eraser) => "Borrador",
                    Some(DeviceKind::Touch) => "Táctil",
                    Some(DeviceKind::Mouse) => "Ratón",
                    None => "—",
                };
                ui.label(format!("Dispositivo: {device}"));
                ui.label(format!("Presión: {:.3}", pointer.pressure));
                ui.label(format!(
                    "Inclinación: {:.0}°, {:.0}°",
                    pointer.tilt_degrees[0], pointer.tilt_degrees[1]
                ));
                ui.label(format!("Muestras/s: {}", pointer.samples_per_second));
                ui.label(if pointer.native_pen_backend {
                    "Lápiz nativo: activo"
                } else {
                    "Lápiz nativo: no disponible"
                });
            });
            ui.collapsing("Controles", |ui| {
                ui.label("Rueda: zoom");
                ui.label("Mayús + rueda: rotar");
                ui.label("Botón central o Espacio + arrastrar: mover");
                ui.label("Alt + clic: tomar color");
                ui.label("[ y ]: tamaño del pincel");
                ui.label("B: pincel · E: borrador · G: cubo · D: degradado · U: forma");
                ui.label("M: rectángulo · L: lazo · W: varita");
                ui.label("Ctrl+T: transformar");
                ui.label("Ctrl+C / Ctrl+X / Ctrl+V: copiar, cortar, pegar");
            });
        });
    });
}

fn brush_settings(ui: &mut egui::Ui, state: &mut UiState, actions: &mut Vec<Action>) {
    ui.heading("Pinceles");
    let mut chosen = None;
    ui.horizontal_wrapped(|ui| {
        for (index, preset) in state.library.presets().iter().enumerate() {
            if ui.selectable_label(state.preset == index, &preset.name).clicked() {
                chosen = Some(index);
            }
        }
    });
    if let Some(index) = chosen {
        state.select_preset(index);
    }
    let brush = &mut state.brush;
    ui.add(Slider::new(&mut brush.size, 1.0..=MAX_BRUSH_SIZE).logarithmic(true).suffix(" px").text("Tamaño"));
    ui.add(percent_slider(&mut brush.opacity, "Opacidad"));
    ui.add(percent_slider(&mut brush.flow, "Flujo"));
    ui.add(percent_slider(&mut brush.hardness, "Dureza"));
    ui.add(percent_slider(&mut brush.stabilizer, "Estabilizador"));
    ui.checkbox(&mut brush.erase, "Borrar");
    ui.collapsing("Editor de pincel", |ui| brush_editor(ui, state, actions));
}

/// Side of a colour swatch, in points.
const SWATCH: f32 = 18.0;

/// A clickable square of `color`.
fn swatch(ui: &mut egui::Ui, [r, g, b]: [u8; 3], selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(SWATCH, SWATCH), egui::Sense::click());
    let border = if selected { egui::Color32::WHITE } else { egui::Color32::from_gray(70) };
    ui.painter().rect_filled(rect, 3.0, egui::Color32::from_rgb(r, g, b));
    ui.painter().rect_stroke(rect, 3.0, (1.0, border), egui::StrokeKind::Inside);
    response.on_hover_text(format!("#{r:02x}{g:02x}{b:02x}"))
}

/// The colours used lately and the user's palette.
fn palette(ui: &mut egui::Ui, state: &mut UiState, actions: &mut Vec<Action>) {
    let current = state.color_bytes();
    let spacing = egui::vec2(3.0, 3.0);
    if !state.recent_colors.is_empty() {
        ui.weak("Recientes");
        let mut chosen = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = spacing;
            for color in &state.recent_colors {
                if swatch(ui, *color, *color == current).clicked() {
                    chosen = Some(*color);
                }
            }
        });
        if let Some(color) = chosen {
            state.set_color_bytes(color);
        }
    }
    ui.collapsing("Paleta", |ui| {
        let (mut chosen, mut removed) = (None, None);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = spacing;
            for (index, color) in state.palette.colors().iter().enumerate() {
                let response = swatch(ui, *color, *color == current);
                if response.clicked() {
                    chosen = Some(*color);
                }
                if response.secondary_clicked() {
                    removed = Some(index);
                }
            }
        });
        if let Some(color) = chosen {
            state.set_color_bytes(color);
        }
        if removed.is_some_and(|index| state.palette.remove(index)) {
            state.palette_dirty = true;
        }
        ui.weak("Clic: usar. Clic derecho: quitar.");
        ui.horizontal_wrapped(|ui| {
            if ui.button("Añadir color").clicked() && state.palette.add(current) {
                state.palette_dirty = true;
            }
            if ui.button("Importar…").on_hover_text("Lee una paleta de GIMP (.gpl).").clicked() {
                actions.push(Action::ImportPalette);
            }
            if ui.button("Exportar…").clicked() {
                actions.push(Action::ExportPalette);
            }
        });
    });
}

/// Zoom levels the reference window offers.
const REFERENCE_ZOOM: std::ops::RangeInclusive<f32> = 0.05..=8.0;

/// A floating window with a picture to look at while drawing.
pub(crate) fn reference_window(
    ctx: &egui::Context,
    state: &mut UiState,
    frame: &Frame<'_>,
    actions: &mut Vec<Action>,
) {
    let Some(reference) = frame.reference else { return };
    let mut open = state.reference_open;
    let size = egui::vec2(reference.size[0] as f32, reference.size[1] as f32);
    egui::Window::new("Referencia")
        .open(&mut open)
        .default_size([320.0, 360.0])
        .min_size([160.0, 160.0])
        .default_pos([300.0, 80.0])
        .show(ctx, |ui| {
            let mut fit = false;
            ui.horizontal(|ui| {
                let zoom = Slider::new(&mut state.reference_zoom, REFERENCE_ZOOM).logarithmic(true);
                ui.add(zoom.custom_formatter(|v, _| format!("{:.0} %", v * 100.0)));
                fit = ui.button("Ajustar").on_hover_text("Muestra la imagen entera.").clicked();
                if ui.button("Cambiar…").clicked() {
                    actions.push(Action::OpenReference);
                }
            });
            ui.weak("Clic en la imagen: tomar color.");
            egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                if fit {
                    let room = ui.available_size();
                    let zoom = (room.x / size.x).min(room.y / size.y);
                    state.reference_zoom = zoom.clamp(*REFERENCE_ZOOM.start(), *REFERENCE_ZOOM.end());
                }
                let shown = size * state.reference_zoom;
                let image = egui::Image::new((reference.texture, shown)).sense(egui::Sense::click());
                let response = ui.add(image);
                let picked = response.interact_pointer_pos().filter(|_| response.clicked());
                if let Some(color) =
                    picked.and_then(|pos| reference.color_at((pos - response.rect.min) / shown))
                {
                    state.set_color_bytes(color);
                }
            });
        });
    state.reference_open = open;
}

fn kind_name(kind: BrushKind) -> &'static str {
    match kind {
        BrushKind::Paint => "Pintar",
        BrushKind::Blur => "Desenfocar",
        BrushKind::Smudge => "Difuminar",
    }
}

/// Name of a brush texture, for the tip and paper lists.
fn texture_name(textures: &[(u64, String, TextureUse)], id: u64) -> &str {
    textures.iter().find(|(known, _, _)| *known == id).map_or("—", |(_, name, _)| name.as_str())
}

fn tip_name(textures: &[(u64, String, TextureUse)], tip: BrushTip) -> &str {
    match tip {
        BrushTip::Round => "Redonda",
        BrushTip::Square => "Cuadrada",
        BrushTip::Texture(id) => texture_name(textures, id),
    }
}

fn brush_editor(ui: &mut egui::Ui, state: &mut UiState, actions: &mut Vec<Action>) {
    let textures = dp_brush::texture_list();
    let textures = textures.as_slice();
    let brush = &mut state.brush;
    egui::ComboBox::from_label("Efecto").selected_text(kind_name(brush.kind)).show_ui(ui, |ui| {
        for kind in [BrushKind::Paint, BrushKind::Blur, BrushKind::Smudge] {
            ui.selectable_value(&mut brush.kind, kind, kind_name(kind));
        }
    });

    ui.strong("Punta");
    // Smudging moves paint under a round tip whatever the shape chosen.
    ui.add_enabled_ui(brush.kind != BrushKind::Smudge, |ui| {
        egui::ComboBox::from_label("Forma").selected_text(tip_name(textures, brush.tip)).show_ui(ui, |ui| {
            let tips = textures.iter().filter(|t| t.2 == TextureUse::Tip).map(|t| BrushTip::Texture(t.0));
            for tip in [BrushTip::Round, BrushTip::Square].into_iter().chain(tips) {
                ui.selectable_value(&mut brush.tip, tip, tip_name(textures, tip));
            }
        });
        if ui
            .button("Importar punta…")
            .on_hover_text(
                "Usa una imagen como punta. Con fondo transparente pinta lo opaco; si no, pinta lo oscuro.",
            )
            .clicked()
        {
            actions.push(Action::ImportTexture(TextureUse::Tip));
        }
        ui.add(
            Slider::new(&mut brush.roundness, BrushParams::ROUNDNESS_RANGE)
                .custom_formatter(|v, _| format!("{:.0} %", v * 100.0))
                .text("Redondez"),
        )
        .on_hover_text(
            "Alto de la punta respecto a su ancho. Bajo: punta plana, como una pluma caligráfica.",
        );
        ui.add(angle_slider(&mut brush.angle, "Ángulo"));
        ui.checkbox(&mut brush.follow_direction, "Girar con el trazo");
    });
    ui.add(
        Slider::new(&mut brush.spacing, 0.01..=2.0)
            .logarithmic(true)
            .custom_formatter(|v, _| format!("{:.0} %", v * 100.0))
            .text("Espaciado"),
    )
    .on_hover_text("Distancia entre estampas, respecto al tamaño de la punta.");

    ui.strong("Presión");
    ui.checkbox(&mut brush.pressure_affects_size, "Cambia el tamaño");
    ui.add_enabled(brush.pressure_affects_size, percent_slider(&mut brush.min_size_ratio, "Tamaño mín."));
    ui.checkbox(&mut brush.pressure_affects_flow, "Cambia el flujo");
    ui.add(Slider::new(&mut brush.pressure_gamma, 0.25..=4.0).logarithmic(true).text("Curva"))
        .on_hover_text("Menos de 1: responde a un toque ligero. Más de 1: pide más fuerza.");

    ui.strong("Variación");
    ui.add(percent_slider(&mut brush.angle_jitter, "Giro al azar"));
    ui.add(percent_slider(&mut brush.size_jitter, "Tamaño al azar"));
    ui.add(
        Slider::new(&mut brush.scatter, 0.0..=2.0)
            .custom_formatter(|v, _| format!("{:.0} %", v * 100.0))
            .text("Dispersión"),
    )
    .on_hover_text("Cuánto se apartan las estampas de la línea del trazo.");

    ui.strong("Papel");
    ui.add_enabled_ui(brush.kind != BrushKind::Smudge, |ui| {
        let paper_name = |id: u64| if id == 0 { "Liso" } else { texture_name(textures, id) };
        egui::ComboBox::from_label("Textura").selected_text(paper_name(brush.paper)).show_ui(ui, |ui| {
            let papers = textures.iter().filter(|t| t.2 == TextureUse::Paper).map(|t| t.0);
            for paper in std::iter::once(0).chain(papers) {
                if ui.selectable_value(&mut brush.paper, paper, paper_name(paper)).clicked()
                    && paper != 0
                    && brush.grain == 0.0
                {
                    // A paper nobody can see would look like a broken setting.
                    brush.grain = 0.6;
                }
            }
        });
        if ui
            .button("Importar papel…")
            .on_hover_text(
                "Usa una imagen como papel. Se repite por el lienzo; la pintura agarra en lo claro.",
            )
            .clicked()
        {
            actions.push(Action::ImportTexture(TextureUse::Paper));
        }
        ui.add_enabled(brush.paper != 0, percent_slider(&mut brush.grain, "Grano"));
        ui.add_enabled(
            brush.paper != 0,
            Slider::new(&mut brush.paper_scale, BrushParams::PAPER_SCALE_RANGE)
                .logarithmic(true)
                .text("Escala"),
        );
    });

    ui.separator();
    ui.strong("Mis pinceles");
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut state.brush_name).hint_text("Nombre").desired_width(110.0));
        let named = !state.brush_name.trim().is_empty();
        if ui.add_enabled(named, Button::new("Guardar")).clicked() {
            state.save_brush();
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui.button("Restablecer").on_hover_text("Vuelve a los ajustes del pincel elegido.").clicked() {
            state.select_preset(state.preset);
        }
        let own = !state.library.is_builtin(state.preset);
        if ui.add_enabled(own, Button::new("Eliminar")).clicked() {
            state.delete_brush();
        }
        if ui.button("Importar…").clicked() {
            actions.push(Action::ImportBrushes);
        }
        if ui.button("Exportar…").on_hover_text("Guarda el pincel elegido en un archivo.").clicked() {
            actions.push(Action::ExportBrush(state.preset));
        }
    });
}

fn guide_settings(ui: &mut egui::Ui, tool: Tool, frame: &Frame<'_>, actions: &mut Vec<Action>) {
    let mut guides = frame.guides;
    let centered = Guides::centered(frame.document.width(), frame.document.height());
    ui.heading("Simetría");
    let symmetry = &mut guides.symmetry;
    egui::ComboBox::from_id_salt("symmetry").selected_text(symmetry_name(symmetry.kind)).show_ui(ui, |ui| {
        for kind in SymmetryKind::ALL {
            ui.selectable_value(&mut symmetry.kind, kind, symmetry_name(kind));
        }
    });
    if symmetry.kind.uses_count() {
        ui.add(Slider::new(&mut symmetry.count, 2..=dp_core::guides::MAX_SYMMETRY_COUNT).text("Sectores"));
    }
    if symmetry.is_on() {
        ui.add(angle_slider(&mut symmetry.angle, "Ángulo"));
    }
    // Rulers guide the hand; shapes are already exact.
    if tool == Tool::Brush {
        ui.heading("Reglas");
        let (width, height) = (frame.document.width(), frame.document.height());
        let mut removed = None;
        for (slot, ruler) in guides.rulers.iter_mut().enumerate().filter(|(_, ruler)| ruler.is_on()) {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt(("ruler", slot)).selected_text(ruler_name(ruler.kind)).show_ui(
                    ui,
                    |ui| {
                        for kind in RulerKind::ALL.into_iter().filter(|kind| *kind != RulerKind::Off) {
                            ui.selectable_value(&mut ruler.kind, kind, ruler_name(kind));
                        }
                    },
                );
                if ui.button("Quitar").clicked() {
                    removed = Some(slot);
                }
            });
            if ruler.kind.uses_angle() {
                ui.add(angle_slider(&mut ruler.angle, "Ángulo"));
            }
            if ruler.kind == RulerKind::Ellipse {
                ui.add(percent_slider(&mut ruler.ratio, "Proporción"));
            }
        }
        if let Some(slot) = removed {
            guides.rulers[slot].kind = RulerKind::Off;
        }
        let free = guides.rulers.iter().position(|ruler| !ruler.is_on());
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(free.is_some(), Button::new("Añadir regla")).clicked() {
                if let Some(slot) = free {
                    guides.rulers[slot] =
                        dp_core::Ruler { kind: RulerKind::Parallel, ..centered.rulers[slot] };
                }
            }
            ui.menu_button("Perspectiva", |ui| {
                for (points, label) in
                    [(1, "1 punto de fuga"), (2, "2 puntos de fuga"), (3, "3 puntos de fuga")]
                {
                    if ui.button(label).clicked() {
                        guides.rulers = Guides::perspective(width, height, points);
                    }
                }
            })
            .response
            .on_hover_text(
                "Sustituye las reglas por las de una perspectiva. Los puntos de fuga se arrastran.",
            );
        });
        if guides.rulers.iter().filter(|ruler| ruler.is_on()).count() > 1 {
            ui.weak("Cada trazo sigue la regla que mejor encaja con su dirección inicial.");
        }
    }
    if guides.any_on() {
        ui.checkbox(&mut guides.editing, "Mover guías en el lienzo")
            .on_hover_text("Mientras está activo, el puntero arrastra los tiradores en vez de pintar.");
        if ui.button("Centrar guías").clicked() {
            for ruler in &mut guides.rulers {
                ruler.center = centered.rulers[0].center;
            }
            guides.symmetry.center = centered.symmetry.center;
        }
    } else {
        guides.editing = false;
    }
    if guides != frame.guides {
        actions.push(Action::SetGuides(guides));
    }
}

fn symmetry_name(kind: SymmetryKind) -> &'static str {
    match kind {
        SymmetryKind::Off => "Sin simetría",
        SymmetryKind::Mirror => "Espejo",
        SymmetryKind::Quad => "Espejo doble",
        SymmetryKind::Rotation => "Rotación",
        SymmetryKind::Kaleidoscope => "Caleidoscopio",
    }
}

fn ruler_name(kind: RulerKind) -> &'static str {
    match kind {
        RulerKind::Off => "Sin regla",
        RulerKind::Parallel => "Líneas paralelas",
        RulerKind::Radial => "Punto de fuga",
        RulerKind::Circle => "Círculos",
        RulerKind::Ellipse => "Elipses",
    }
}

/// A slider that edits an angle stored in radians as whole degrees.
fn angle_slider<'a>(radians: &'a mut f32, text: &'a str) -> impl egui::Widget + 'a {
    move |ui: &mut egui::Ui| {
        let mut degrees = radians.to_degrees().rem_euclid(360.0).round();
        let response = ui.add(Slider::new(&mut degrees, 0.0..=359.0).suffix("°").text(text));
        if response.changed() {
            *radians = degrees.to_radians();
        }
        response
    }
}

fn flood_settings(ui: &mut egui::Ui, state: &mut UiState) {
    ui.add(Slider::new(&mut state.flood.tolerance, 0..=255).text("Tolerancia"))
        .on_hover_text("Cuánto puede diferir un color del pulsado para contar como la misma zona.");
    ui.checkbox(&mut state.flood.all_layers, "Mirar todas las capas")
        .on_hover_text("Desactivado, solo se compara el contenido de la capa activa.");
}

fn selection_hint(ui: &mut egui::Ui) {
    ui.weak("Mayús: añadir a la selección");
    ui.weak("Ctrl: quitar de la selección");
}

pub(crate) fn layer_panel(ui: &mut egui::Ui, frame: &Frame<'_>, actions: &mut Vec<Action>) {
    let document = frame.document;
    let active = document.active_layer();
    let is_folder = active.is_folder();
    // The layers beside the active one in its folder, bottom to top.
    let siblings: Vec<&dp_core::Layer> = document.children(active.parent).collect();
    let position = siblings.iter().position(|layer| layer.id == active.id).unwrap_or(0);
    let below = position.checked_sub(1).map(|index| siblings[index]);
    let above = siblings.get(position + 1).copied();

    egui::Panel::right("layers").resizable(false).default_size(SIDE_PANEL_WIDTH).show(ui, |ui| {
        ui.add_space(4.0);
        if frame.navigator.is_some() {
            ui.strong("Navegador");
            navigator(ui, frame, actions);
            ui.separator();
        }
        ui.strong("Capas");
        let mut button = |ui: &mut egui::Ui, enabled: bool, icon: &str, hint: &str, action: Action| {
            if icons::enabled_button(ui, enabled, icon, hint).clicked() {
                actions.push(action);
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
            let can_add = document.can_add_layer();
            let new_hint = "Nueva capa sobre la activa, o dentro de la carpeta activa";
            button(ui, can_add, icons::LAYER_PLUS, new_hint, Action::AddLayer);
            button(ui, can_add, icons::FOLDER_PLUS, "Nueva carpeta sobre la capa activa", Action::AddFolder);
            let duplicate = Action::DuplicateLayer(active.id);
            button(ui, can_add && !is_folder, icons::COPY, "Duplicar la capa activa", duplicate);
            let can_merge = !is_folder && below.is_some_and(|layer| !layer.is_folder());
            let merge_hint = "Fusionar la capa activa con la de debajo";
            button(ui, can_merge, icons::MERGE_DOWN, merge_hint, Action::MergeDown(active.id));
            let up = Action::MoveLayer { id: active.id, up: true };
            button(ui, above.is_some(), icons::ARROW_UP, "Subir la capa dentro de su carpeta", up);
            let down = Action::MoveLayer { id: active.id, up: false };
            button(ui, below.is_some(), icons::ARROW_DOWN, "Bajar la capa dentro de su carpeta", down);
            let into = Action::MoveIntoFolder(active.id);
            let into_hint = "Meter la capa en la carpeta que tiene justo encima";
            button(ui, above.is_some_and(|layer| layer.is_folder()), icons::INTO_FOLDER, into_hint, into);
            let out = Action::MoveOutOfFolder(active.id);
            button(ui, active.parent.is_some(), icons::OUT_OF_FOLDER, "Sacar la capa de su carpeta", out);
            let delete_hint =
                if is_folder { "Borrar la carpeta y todo su contenido" } else { "Borrar la capa activa" };
            let delete = Action::DeleteLayer(active.id);
            button(ui, document.layers().len() > 1, icons::TRASH, delete_hint, delete);
        });

        // Properties of the active layer. Each widget reports whether its
        // change is complete, so a slider drag becomes one undo step.
        let mut props = active.props.clone();
        let mut finished = false;
        egui::ComboBox::from_label("Fusión").selected_text(blend_name(props.blend)).height(400.0).show_ui(
            ui,
            |ui| {
                for mode in BlendMode::ALL {
                    finished |= ui.selectable_value(&mut props.blend, mode, blend_name(mode)).changed();
                }
            },
        );
        let opacity = ui.add(percent_slider(&mut props.opacity, "Opacidad"));
        finished |= opacity.drag_stopped() || opacity.lost_focus();
        // These two only make sense for layers with pixels of their own.
        ui.add_enabled_ui(!is_folder, |ui| {
            finished |= ui
                .checkbox(&mut props.alpha_lock, "Bloquear alfa")
                .on_hover_text("Pintar cambia el color, pero no la transparencia de la capa.")
                .changed();
            finished |= ui
                .checkbox(&mut props.clip, "Recortar a la capa inferior")
                .on_hover_text("La capa solo se ve donde la capa de debajo tiene pintura.")
                .changed();
        });
        let name = ui.add(egui::TextEdit::singleline(&mut props.name).hint_text("Nombre"));
        finished |= name.lost_focus();
        if props != active.props || finished {
            actions.push(Action::SetLayerProps { id: active.id, props, finished });
        }

        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            // The top layer is listed first.
            for layer in document.layers().iter().rev() {
                ui.horizontal(|ui| {
                    // Contents are indented under their folder.
                    ui.add_space(document.depth(layer.id) as f32 * 14.0);
                    let visible = layer.props.visible;
                    let eye = if visible { icons::EYE } else { icons::EYE_OFF };
                    let eye = egui::Button::new(egui::RichText::new(eye).size(16.0)).frame(false);
                    if ui.add(eye).on_hover_text("Mostrar u ocultar").clicked() {
                        let props = LayerProps { visible: !visible, ..layer.props.clone() };
                        actions.push(Action::SetLayerProps { id: layer.id, props, finished: true });
                    }
                    let marker = if layer.is_folder() {
                        format!("{} ", icons::FOLDER)
                    } else if layer.props.clip {
                        "↳ ".to_owned()
                    } else {
                        String::new()
                    };
                    let lock = if layer.props.alpha_lock && !layer.is_folder() {
                        format!(" {}", icons::LOCK)
                    } else {
                        String::new()
                    };
                    let label = format!("{marker}{}{lock}", layer.props.name);
                    let selected = layer.id == active.id;
                    if ui.selectable_label(selected, label).clicked() && !selected {
                        actions.push(Action::SelectLayer(layer.id));
                    }
                });
            }
        });
    });
}

fn blend_name(mode: BlendMode) -> &'static str {
    match mode {
        BlendMode::Normal => "Normal",
        BlendMode::Multiply => "Multiplicar",
        BlendMode::Darken => "Oscurecer",
        BlendMode::ColorBurn => "Subexponer color",
        BlendMode::Screen => "Trama",
        BlendMode::Lighten => "Aclarar",
        BlendMode::ColorDodge => "Sobreexponer color",
        BlendMode::Add => "Sumar",
        BlendMode::Overlay => "Superponer",
        BlendMode::SoftLight => "Luz suave",
        BlendMode::HardLight => "Luz fuerte",
        BlendMode::Difference => "Diferencia",
        BlendMode::Exclusion => "Exclusión",
        BlendMode::Hue => "Tono",
        BlendMode::Saturation => "Saturación",
        BlendMode::Color => "Color",
        BlendMode::Luminosity => "Luminosidad",
    }
}

fn percent_slider<'a>(value: &'a mut f32, label: &'a str) -> Slider<'a> {
    Slider::new(value, 0.0..=1.0)
        .custom_formatter(|v, _| format!("{:.0} %", v * 100.0))
        .custom_parser(|s| s.trim().trim_end_matches('%').trim().parse::<f64>().ok().map(|v| v / 100.0))
        .text(label)
}
