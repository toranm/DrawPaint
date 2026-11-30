//! The icons on the buttons: glyphs of the Phosphor icon font, which is
//! added to egui's fonts by [`install`].

pub const BRUSH: &str = "\u{E6F0}";
pub const BUCKET: &str = "\u{E392}";
pub const GRADIENT: &str = "\u{EB42}";
pub const ERASER: &str = "\u{E21E}";
pub const SELECT_RECT: &str = "\u{E69A}";
pub const LASSO: &str = "\u{EDC6}";
pub const WAND: &str = "\u{E6B6}";
pub const SHAPES: &str = "\u{EC5E}";
pub const LINE: &str = "\u{E6D2}";
pub const RECTANGLE: &str = "\u{E3F0}";
pub const CIRCLE: &str = "\u{E18A}";
pub const PLUS: &str = "\u{E3D4}";
pub const TRASH: &str = "\u{E4A6}";
pub const COPY: &str = "\u{E1CA}";
pub const CUT: &str = "\u{EAE0}";
pub const PASTE: &str = "\u{E196}";
pub const FOLDER_PLUS: &str = "\u{E258}";
pub const FOLDER_OPEN: &str = "\u{E256}";
pub const FOLDER: &str = "\u{E24A}";
pub const ARROW_UP: &str = "\u{E08E}";
pub const ARROW_DOWN: &str = "\u{E03E}";
pub const UNDO: &str = "\u{E08A}";
pub const REDO: &str = "\u{E08C}";
pub const SAVE: &str = "\u{E248}";
pub const NEW_FILE: &str = "\u{E236}";
pub const EXPORT: &str = "\u{EAF0}";
pub const HOME: &str = "\u{E2C2}";
pub const ZOOM_IN: &str = "\u{E310}";
pub const ZOOM_OUT: &str = "\u{E30E}";
pub const FIT: &str = "\u{E0A2}";
pub const STRAIGHTEN: &str = "\u{E038}";
pub const MERGE_DOWN: &str = "\u{ED3E}";
pub const INTO_FOLDER: &str = "\u{E428}";
pub const OUT_OF_FOLDER: &str = "\u{E42A}";
pub const TRANSFORM: &str = "\u{E0A4}";
pub const SELECT_ALL: &str = "\u{E746}";
pub const SELECT_INVERT: &str = "\u{E744}";
pub const DESELECT: &str = "\u{E69E}";
pub const EYE: &str = "\u{E220}";
pub const EYE_OFF: &str = "\u{E224}";
pub const LOCK: &str = "\u{E2FA}";
pub const LAYER_PLUS: &str = "\u{EDF6}";
pub const REFERENCE: &str = "\u{E2CA}";
pub const CHECK: &str = "\u{E182}";
pub const CANCEL: &str = "\u{E4F6}";
pub const ROTATE_LEFT: &str = "\u{E038}";
pub const ROTATE_RIGHT: &str = "\u{E036}";
pub const FLIP_HORIZONTAL: &str = "\u{ED6A}";
pub const FLIP_VERTICAL: &str = "\u{ED6C}";

/// Size of the glyph on an icon button, in points.
pub const SIZE: f32 = 18.0;
/// Side of an icon button, in points.
pub const BUTTON: f32 = 30.0;

/// Makes the icons available to every label and button of `ctx`.
pub fn install(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let bytes = include_bytes!("../../../assets/fonts/Phosphor.ttf");
    fonts.font_data.insert("phosphor".to_owned(), egui::FontData::from_static(bytes).into());
    // After the text font, so it only supplies what that one lacks.
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("phosphor".to_owned());
    }
    ctx.set_fonts(fonts);
}

/// A square button showing `icon`, explained by `hint` when hovered. A
/// short piece of text, such as "1:1", works as an icon too.
pub fn button(ui: &mut egui::Ui, icon: &str, hint: &str) -> egui::Response {
    enabled_button(ui, true, icon, hint)
}

/// Like [`button`], greyed out unless `enabled`.
pub fn enabled_button(ui: &mut egui::Ui, enabled: bool, icon: &str, hint: &str) -> egui::Response {
    // Glyphs of the icon font are drawn large; ordinary text is not.
    let size = if icon.chars().count() == 1 { SIZE } else { 12.0 };
    let button = egui::Button::new(egui::RichText::new(icon).size(size)).min_size(egui::vec2(BUTTON, BUTTON));
    ui.add_enabled(enabled, button).on_hover_text(hint).on_disabled_hover_text(hint)
}

/// A square button showing `icon` that stays lit while `selected`.
pub fn toggle(ui: &mut egui::Ui, selected: bool, icon: &str, hint: &str) -> egui::Response {
    let button = egui::Button::selectable(selected, egui::RichText::new(icon).size(SIZE))
        .min_size(egui::vec2(BUTTON, BUTTON));
    ui.add(button).on_hover_text(hint)
}
