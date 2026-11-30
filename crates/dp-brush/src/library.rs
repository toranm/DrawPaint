//! The brushes offered to the user: the built-in ones plus those they made
//! or imported.

use serde::{Deserialize, Serialize};

use crate::{
    custom_textures, presets, register_texture, texture_exists, BrushParams, BrushPreset, BrushTexture,
    BrushTip, TextureUse, MAX_CUSTOM_TEXTURES,
};

const FORMAT: &str = "drawpaint-brushes";
const VERSION: u32 = 1;
/// Most brushes a library or a brush file may hold.
const MAX_BRUSHES: usize = 500;
const MAX_NAME_CHARS: usize = 48;

#[derive(Debug, Serialize, Deserialize)]
struct BrushFile {
    format: String,
    version: u32,
    brushes: Vec<BrushPreset>,
    /// The user's textures the brushes need, so the file works on another
    /// computer.
    #[serde(default)]
    textures: Vec<TextureRecord>,
}

/// A texture as a brush file holds it.
#[derive(Debug, Serialize, Deserialize)]
struct TextureRecord {
    /// The id the brushes of the file refer to it by.
    id: u64,
    name: String,
    tip: bool,
    /// The pixels, two hexadecimal digits each.
    pixels: String,
}

impl TextureRecord {
    fn of(texture: &BrushTexture) -> Self {
        let pixels = texture.pixels.iter().map(|pixel| format!("{pixel:02x}")).collect();
        Self { id: texture.id, name: texture.name.clone(), tip: texture.used_as == TextureUse::Tip, pixels }
    }

    /// Registers the texture and returns the id it has in this program.
    fn register(&self) -> Option<u64> {
        let digits = self.pixels.as_bytes();
        if !digits.is_ascii() || !digits.len().is_multiple_of(2) {
            return None;
        }
        let pixels: Option<Vec<u8>> = digits
            .chunks_exact(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
            .collect();
        let used_as = if self.tip { TextureUse::Tip } else { TextureUse::Paper };
        register_texture(&self.name, used_as, pixels?).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryError {
    /// Not a DrawPaint brush file at all.
    NotBrushes,
    /// Written by a newer version of the program.
    TooNew(u32),
    /// The library has no room for more.
    Full,
}

impl std::fmt::Display for LibraryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotBrushes => write!(f, "not a DrawPaint brush file"),
            Self::TooNew(version) => write!(f, "brush file version {version} is newer than this program"),
            Self::Full => write!(f, "the brush library is full"),
        }
    }
}

impl std::error::Error for LibraryError {}

#[derive(Debug, Clone, PartialEq)]
pub struct BrushLibrary {
    /// Built-in brushes first, then the user's.
    presets: Vec<BrushPreset>,
    builtin: usize,
}

impl Default for BrushLibrary {
    fn default() -> Self {
        let presets = presets();
        Self { builtin: presets.len(), presets }
    }
}

/// Makes a brush from outside safe to use: a sensible name, values in
/// range, and no reference to a texture this program does not have.
fn cleaned(preset: BrushPreset) -> BrushPreset {
    let name: String = preset.name.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME_CHARS).collect();
    let name = if name.is_empty() { "Pincel".to_owned() } else { name };
    let mut params = preset.params.sanitized();
    if matches!(params.tip, BrushTip::Texture(id) if !texture_exists(id, TextureUse::Tip)) {
        params.tip = BrushTip::Round;
    }
    if params.paper != 0 && !texture_exists(params.paper, TextureUse::Paper) {
        params.paper = 0;
    }
    BrushPreset { name, params }
}

impl BrushLibrary {
    pub fn presets(&self) -> &[BrushPreset] {
        &self.presets
    }

    /// Built-in brushes cannot be removed or replaced.
    pub fn is_builtin(&self, index: usize) -> bool {
        index < self.builtin
    }

    pub fn user_presets(&self) -> &[BrushPreset] {
        &self.presets[self.builtin..]
    }

    /// Adds a brush of the user's, replacing their brush of the same name
    /// if there is one. Returns its position.
    pub fn add(&mut self, name: &str, params: BrushParams) -> Result<usize, LibraryError> {
        let preset = cleaned(BrushPreset { name: name.to_owned(), params });
        let existing = self.user_presets().iter().position(|other| other.name == preset.name);
        if let Some(position) = existing {
            let index = self.builtin + position;
            self.presets[index] = preset;
            return Ok(index);
        }
        if self.presets.len() >= MAX_BRUSHES {
            return Err(LibraryError::Full);
        }
        self.presets.push(preset);
        Ok(self.presets.len() - 1)
    }

    /// Removes one of the user's brushes. Returns whether it did.
    pub fn remove(&mut self, index: usize) -> bool {
        let removable = !self.is_builtin(index) && index < self.presets.len();
        if removable {
            self.presets.remove(index);
        }
        removable
    }

    fn to_json(brushes: &[BrushPreset], textures: &[BrushTexture]) -> String {
        let file = BrushFile {
            format: FORMAT.to_owned(),
            version: VERSION,
            brushes: brushes.to_vec(),
            textures: textures.iter().map(TextureRecord::of).collect(),
        };
        serde_json::to_string(&file).expect("brushes serialize to JSON")
    }

    /// All the user's brushes and textures, as the contents of a brush
    /// file.
    pub fn user_json(&self) -> String {
        Self::to_json(self.user_presets(), &custom_textures())
    }

    /// One brush, with the user's textures it needs, as the contents of a
    /// brush file.
    pub fn preset_json(&self, index: usize) -> Option<String> {
        let preset = self.presets.get(index)?;
        let mut textures = custom_textures();
        textures.retain(|texture| {
            preset.params.tip == BrushTip::Texture(texture.id) || preset.params.paper == texture.id
        });
        Some(Self::to_json(std::slice::from_ref(preset), &textures))
    }

    /// Adds the brushes of a brush file. Returns the position of the last
    /// one added, or `None` if the file held no brushes.
    pub fn import_json(&mut self, json: &str) -> Result<Option<usize>, LibraryError> {
        let file: BrushFile = serde_json::from_str(json).map_err(|_| LibraryError::NotBrushes)?;
        if file.format != FORMAT {
            return Err(LibraryError::NotBrushes);
        }
        if file.version > VERSION {
            return Err(LibraryError::TooNew(file.version));
        }
        // A texture's id here comes from what it looks like, whatever the
        // file calls it, so brushes are pointed at the id it was given.
        let renamed: Vec<(u64, u64)> = file
            .textures
            .iter()
            .take(MAX_CUSTOM_TEXTURES)
            .filter_map(|record| Some((record.id, record.register()?)))
            .collect();
        let rename = |id: u64| renamed.iter().find(|(from, _)| *from == id).map_or(id, |(_, to)| *to);
        let mut last = None;
        for preset in file.brushes.into_iter().take(MAX_BRUSHES) {
            let mut params = preset.params;
            if let BrushTip::Texture(id) = params.tip {
                params.tip = BrushTip::Texture(rename(id));
            }
            params.paper = rename(params.paper);
            last = Some(self.add(&preset.name, params)?);
        }
        Ok(last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_brushes_are_added_replaced_and_removed() {
        let mut library = BrushLibrary::default();
        let builtin = library.presets().len();
        assert!(library.is_builtin(0) && library.user_presets().is_empty());

        let mine = BrushParams { size: 33.0, ..Default::default() };
        let index = library.add("  Mi pincel\n", mine).unwrap();
        assert_eq!(index, builtin);
        assert_eq!(library.presets()[index].name, "Mi pincel");
        // The same name replaces instead of piling up.
        let again = library.add("Mi pincel", BrushParams { size: 44.0, ..mine }).unwrap();
        assert_eq!(again, index);
        assert_eq!(library.presets()[index].params.size, 44.0);
        // A built-in name is free for the user to use; the built-in stays.
        let first = library.presets()[0].clone();
        assert_eq!(library.add(&first.name, mine).unwrap(), builtin + 1);
        assert_eq!(library.presets()[0], first);

        assert!(!library.remove(0));
        assert!(library.remove(index));
        assert!(!library.remove(99));
        assert_eq!(library.user_presets().len(), 1);
    }

    #[test]
    fn brushes_survive_export_and_import() {
        let mut library = BrushLibrary::default();
        let params = BrushParams {
            size: 77.0,
            scatter: 0.5,
            tip: BrushTip::Texture(2),
            paper: 101,
            ..Default::default()
        };
        let index = library.add("Uno", params).unwrap();
        library.add("Dos", BrushParams::default()).unwrap();

        let mut other = BrushLibrary::default();
        assert_eq!(other.import_json(&library.preset_json(index).unwrap()), Ok(Some(index)));
        assert_eq!(other.user_presets(), &library.user_presets()[..1]);
        let mut all = BrushLibrary::default();
        all.import_json(&library.user_json()).unwrap();
        assert_eq!(all, library);
    }

    #[test]
    fn brush_files_carry_the_textures_their_brushes_need() {
        let side = crate::TEXTURE_SIDE;
        let image: Vec<u8> = (0..side * side).map(|index| (index % 199) as u8).collect();
        let tip = register_texture("Hoja", TextureUse::Tip, image.clone()).unwrap();
        let mut library = BrushLibrary::default();
        let params = BrushParams { tip: BrushTip::Texture(tip), ..Default::default() };
        let index = library.add("Hojas", params).unwrap();
        let plain = library.add("Liso", BrushParams::default()).unwrap();

        let with_texture = library.preset_json(index).unwrap();
        assert!(with_texture.len() > side * side * 2);
        // A brush that needs no texture of the user's carries none.
        assert!(library.preset_json(plain).unwrap().len() < 2000);

        // Another computer may know the texture under another id: the file
        // is read by what the texture looks like.
        let moved = with_texture.replace(&tip.to_string(), "12345");
        let mut other = BrushLibrary::default();
        let imported = other.import_json(&moved).unwrap().unwrap();
        assert_eq!(other.presets()[imported].params.tip, BrushTip::Texture(tip));

        // Damaged pixels: the brush still arrives, with a round tip.
        let broken = moved.replace("\"pixels\":\"", "\"pixels\":\"zz");
        let mut third = BrushLibrary::default();
        let imported = third.import_json(&broken).unwrap().unwrap();
        assert_eq!(third.presets()[imported].params.tip, BrushTip::Round);
    }

    #[test]
    fn foreign_and_hostile_files_are_handled() {
        let mut library = BrushLibrary::default();
        let before = library.clone();
        assert_eq!(library.import_json("not json"), Err(LibraryError::NotBrushes));
        assert_eq!(
            library.import_json(r#"{"format":"other","version":1,"brushes":[]}"#),
            Err(LibraryError::NotBrushes)
        );
        let newer = r#"{"format":"drawpaint-brushes","version":99,"brushes":[]}"#;
        assert_eq!(library.import_json(newer), Err(LibraryError::TooNew(99)));
        assert_eq!(library, before);

        // Missing fields take defaults; wild values and unknown textures
        // are brought back to something usable.
        let odd = r#"{"format":"drawpaint-brushes","version":1,"brushes":[
            {"name":"", "params":{"size":1e30,"flow":-4,"tip":{"Texture":987654},"paper":55}}]}"#;
        let index = library.import_json(odd).unwrap().unwrap();
        let preset = &library.presets()[index];
        assert_eq!(preset.name, "Pincel");
        assert_eq!(preset.params.size, 500.0);
        assert_eq!((preset.params.flow, preset.params.tip, preset.params.paper), (0.0, BrushTip::Round, 0));
        assert_eq!(preset.params.hardness, BrushParams::DEFAULT.hardness);
    }
}
