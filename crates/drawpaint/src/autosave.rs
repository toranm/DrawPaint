//! Periodic recovery copies of the open document.
//!
//! While there are unsaved changes, a copy of the document is written to a
//! recovery folder every few minutes. It is deleted when the document is
//! saved or closed normally, so a copy found at startup means the previous
//! run ended unexpectedly.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use dp_core::{Document, LayerId};
use serde::{Deserialize, Serialize};

const RECOVERY_EXTENSION: &str = "dpaint";
const INFO_EXTENSION: &str = "json";

/// What a recovery copy is a copy of.
#[derive(Debug, Serialize, Deserialize)]
struct RecoveryInfo {
    /// File the document was last saved to, if any.
    original: Option<PathBuf>,
}

/// A recovery copy left behind by a previous run.
#[derive(Debug, Clone, PartialEq)]
pub struct Recovery {
    pub file: PathBuf,
    pub original: Option<PathBuf>,
    pub saved_at: SystemTime,
}

impl Recovery {
    /// Deletes the copy and its description.
    pub fn discard(&self) {
        // Already gone is as good as deleted.
        let _ = std::fs::remove_file(&self.file);
        let _ = std::fs::remove_file(self.file.with_extension(INFO_EXTENSION));
    }
}

/// The per-user folder for recovery copies, if the system tells us where
/// user data lives.
pub fn default_dir() -> Option<PathBuf> {
    Some(data_dir()?.join("recovery"))
}

/// The per-user folder for everything DrawPaint keeps between or during
/// runs.
pub fn data_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
    };
    Some(base?.join("DrawPaint"))
}

/// Recovery copies found in `dir`, newest first.
pub fn pending(dir: &Path) -> Vec<Recovery> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<Recovery> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == RECOVERY_EXTENSION))
        .filter_map(|file| {
            let saved_at = std::fs::metadata(&file).and_then(|meta| meta.modified()).ok()?;
            let info = std::fs::read(file.with_extension(INFO_EXTENSION)).ok();
            let info: Option<RecoveryInfo> = info.and_then(|json| serde_json::from_slice(&json).ok());
            Some(Recovery { file, original: info.and_then(|info| info.original), saved_at })
        })
        .collect();
    found.sort_by_key(|recovery| std::cmp::Reverse(recovery.saved_at));
    found
}

/// Everything needed to write a document, detached from the GPU so the
/// writing can happen on another thread.
pub struct Snapshot {
    pub document: Document,
    /// Premultiplied RGBA8 pixels of every layer.
    pub layers: HashMap<LayerId, Vec<u8>>,
    /// The opaque flattened image.
    pub merged: Vec<u8>,
    pub original: Option<PathBuf>,
}

/// Writes recovery copies for one running session.
pub struct Autosave {
    file: PathBuf,
    interval: Duration,
    last: Instant,
    worker: Option<JoinHandle<()>>,
}

impl Autosave {
    /// `dir` is created on the first write. Each session writes to its own
    /// file, so two running windows do not overwrite each other.
    pub fn new(dir: &Path, interval: Duration) -> Self {
        let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let name = format!("{stamp}-{}.{RECOVERY_EXTENSION}", std::process::id());
        Self { file: dir.join(name), interval, last: Instant::now(), worker: None }
    }

    /// When the next copy is due.
    pub fn due_at(&self) -> Instant {
        self.last + self.interval
    }

    /// Makes the next copy due immediately.
    pub fn hurry(&mut self) {
        self.last = Instant::now().checked_sub(self.interval).unwrap_or(self.last);
    }

    /// Whether a copy can be started now: one is due and the previous one
    /// has finished writing.
    pub fn ready(&mut self) -> bool {
        if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            self.wait();
        }
        self.worker.is_none() && Instant::now() >= self.due_at()
    }

    /// Writes `snapshot` to the recovery file on a background thread.
    pub fn write(&mut self, mut snapshot: Snapshot) {
        self.wait();
        self.last = Instant::now();
        let file = self.file.clone();
        self.worker = Some(std::thread::spawn(move || {
            let result = (|| -> anyhow::Result<()> {
                if let Some(dir) = file.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                let info = RecoveryInfo { original: snapshot.original.take() };
                std::fs::write(file.with_extension(INFO_EXTENSION), serde_json::to_vec(&info)?)?;
                let layers = &mut snapshot.layers;
                dp_io::save_document(
                    &file,
                    &snapshot.document,
                    |id| layers.remove(&id).unwrap_or_default(),
                    &snapshot.merged,
                    // Recovery copies stay small: the timelapse is not kept.
                    &[],
                )?;
                Ok(())
            })();
            if let Err(error) = result {
                // Losing a recovery copy must never interrupt the painting.
                tracing::warn!("could not write the recovery copy: {error:#}");
            }
        }));
    }

    /// Blocks until the copy being written, if any, is complete.
    pub fn wait(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    /// Deletes this session's recovery copy: the document is safely saved,
    /// or deliberately discarded.
    pub fn clear(&mut self) {
        self.wait();
        self.last = Instant::now();
        Recovery { file: self.file.clone(), original: None, saved_at: SystemTime::now() }.discard();
    }
}

impl Drop for Autosave {
    fn drop(&mut self) {
        // Never leave a half-written file behind.
        self.wait();
    }
}
