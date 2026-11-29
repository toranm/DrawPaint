//! Keeps the user's brushes on disk and moves them in and out of brush
//! files.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use dp_brush::BrushLibrary;

/// Extension of a brush file.
pub const EXTENSION: &str = "dpbrush";
/// Largest brush file read. Real ones are a few kilobytes.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Reads a brush file into the library. Returns the position of the last
/// brush added, if any.
pub fn import(library: &mut BrushLibrary, path: &Path) -> anyhow::Result<Option<usize>> {
    let size = std::fs::metadata(path).with_context(|| format!("read {}", path.display()))?.len();
    anyhow::ensure!(size <= MAX_FILE_BYTES, "{} is too large to be a brush file", path.display());
    let json = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    Ok(library.import_json(&json)?)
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
}
