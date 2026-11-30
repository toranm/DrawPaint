//! Keeps the user's brushes on disk and moves them in and out of brush
//! files.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use dp_brush::BrushLibrary;

/// Extension of a brush file.
pub const EXTENSION: &str = "dpbrush";
/// Largest brush file read. One with every texture the user may add is
/// about nine megabytes.
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Reads a brush file into the library. Returns the position of the last
/// brush added, if any.
pub fn import(library: &mut BrushLibrary, path: &Path) -> anyhow::Result<Option<usize>> {
    let size = std::fs::metadata(path).with_context(|| format!("read {}", path.display()))?.len();
    anyhow::ensure!(size <= MAX_FILE_BYTES, "{} is too large to be a brush file", path.display());
    let json = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    Ok(library.import_json(&json)?)
}

/// Makes a brush tip or a paper out of an image, and returns its id.
pub fn import_texture(path: &Path, used_as: dp_brush::TextureUse) -> anyhow::Result<u64> {
    let gray_use = match used_as {
        dp_brush::TextureUse::Tip => dp_io::GrayUse::Tip,
        dp_brush::TextureUse::Paper => dp_io::GrayUse::Paper,
    };
    let pixels = dp_io::import_gray(path, dp_brush::TEXTURE_SIDE as u32, gray_use)
        .with_context(|| format!("open {}", path.display()))?;
    let name = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default();
    Ok(dp_brush::register_texture(name, used_as, pixels)?)
}

/// Writes `contents` to `path` so that a failure leaves the previous file.
pub fn write_atomically(path: &Path, contents: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    std::fs::write(&temporary, contents).with_context(|| format!("write {}", temporary.display()))?;
    std::fs::rename(&temporary, path).with_context(|| format!("replace {}", path.display()))
}

/// Writes one brush of the library to a brush file.
pub fn export(library: &BrushLibrary, index: usize, path: &Path) -> anyhow::Result<()> {
    let json = library.preset_json(index).context("no such brush")?;
    write_atomically(path, &json)
}

/// Loads the user's brushes saved by an earlier run, if any.
pub fn load(library: &mut BrushLibrary, file: &Path) {
    if !file.exists() {
        return;
    }
    if let Err(error) = import(library, file) {
        // The built-in brushes still work; losing custom ones silently
        // would be worse than saying so in the log.
        tracing::warn!("could not load the saved brushes: {error:#}");
    }
}

/// Saves the user's brushes for the next run.
pub fn store(library: &BrushLibrary, file: &Path) -> anyhow::Result<()> {
    write_atomically(file, &library.user_json())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dp_brush::BrushParams;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("drawpaint-brushes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn brushes_are_stored_loaded_exported_and_imported() {
        let dir = temp_dir("roundtrip");
        let file = dir.join("deep/brushes.json");
        let mut library = BrushLibrary::default();
        let index = library.add("Mío", BrushParams { size: 90.0, ..Default::default() }).unwrap();
        store(&library, &file).unwrap();

        let mut next_run = BrushLibrary::default();
        load(&mut next_run, &file);
        assert_eq!(next_run, library);

        let brush_file = dir.join("one.dpbrush");
        export(&library, index, &brush_file).unwrap();
        let mut other = BrushLibrary::default();
        assert_eq!(import(&mut other, &brush_file).unwrap(), Some(index));
        assert_eq!(other, library);
        assert!(export(&library, 9999, &brush_file).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bad_files_leave_the_library_alone() {
        let dir = temp_dir("bad");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("brushes.json");
        std::fs::write(&file, b"\xff\xfe not a brush file").unwrap();
        let mut library = BrushLibrary::default();
        load(&mut library, &file);
        assert_eq!(library, BrushLibrary::default());
        assert!(import(&mut library, &dir.join("missing.dpbrush")).is_err());
        // A missing file is simply a first run.
        load(&mut library, &dir.join("missing.json"));
        assert_eq!(library, BrushLibrary::default());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn an_image_becomes_a_tip_that_survives_to_the_next_run() {
        let dir = temp_dir("texture");
        std::fs::create_dir_all(&dir).unwrap();
        // A black diagonal band on white.
        let image = dir.join("Rama.png");
        let pixels: Vec<u8> = (0..32 * 32)
            .flat_map(|i| if (i % 32i32 - i / 32).abs() < 5 { [0, 0, 0, 255] } else { [255, 255, 255, 255] })
            .collect();
        dp_io::write_png(&image, 32, 32, &pixels).unwrap();
        let id = import_texture(&image, dp_brush::TextureUse::Tip).unwrap();
        assert!(dp_brush::texture_list().contains(&(id, "Rama".to_owned(), dp_brush::TextureUse::Tip)));
        assert!(import_texture(&dir.join("missing.png"), dp_brush::TextureUse::Tip).is_err());

        // The saved brushes carry the texture, and a brush that uses it
        // keeps it when they are loaded again.
        let mut library = BrushLibrary::default();
        let params = BrushParams { tip: dp_brush::BrushTip::Texture(id), ..Default::default() };
        let index = library.add("Ramas", params).unwrap();
        let file = dir.join("brushes.json");
        store(&library, &file).unwrap();
        assert!(std::fs::read_to_string(&file).unwrap().contains("\"Rama\""));
        let mut next_run = BrushLibrary::default();
        load(&mut next_run, &file);
        assert_eq!(next_run.presets()[index].params.tip, dp_brush::BrushTip::Texture(id));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
