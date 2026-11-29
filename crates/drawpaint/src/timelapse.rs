//! Records the timelapse of the open document: a small picture of the
//! canvas every time it changes, written to a working folder by a
//! background thread.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

/// Longest side of a recorded frame, in pixels.
const FRAME_SIDE: u32 = 1280;
/// Working folders older than this are leftovers of runs that crashed.
const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

enum Job {
    Frame {
        path: PathBuf,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    },
    /// Replies once every earlier job has been written.
    Flush(Sender<()>),
}

pub struct Recorder {
    dir: PathBuf,
    count: usize,
    last: Instant,
    pub interval: Duration,
    pub recording: bool,
    jobs: Option<Sender<Job>>,
    worker: Option<JoinHandle<()>>,
}

impl Recorder {
    /// Creates a recorder with its own working folder under `root`, first
    /// removing folders abandoned by earlier runs.
    pub fn new(root: &Path, interval: Duration) -> Self {
        remove_stale(root);
        let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let dir = root.join(format!("{stamp}-{}", std::process::id()));
        let (jobs, inbox) = mpsc::channel::<Job>();
        let worker = std::thread::spawn(move || {
            for job in inbox {
                match job {
                    Job::Frame { path, width, height, pixels } => {
                        let result = path
                            .parent()
                            .map_or(Ok(()), std::fs::create_dir_all)
                            .map_err(dp_io::IoError::from)
                            .and_then(|()| {
                                dp_io::timelapse::write_frame(&path, width, height, &pixels, FRAME_SIDE)
                            });
                        if let Err(error) = result {
                            // A missing frame is not worth interrupting the painting.
                            tracing::warn!("could not write a timelapse frame: {error}");
                        }
                    }
                    Job::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        });
        Self {
            dir,
            count: 0,
            last: Instant::now(),
            interval,
            recording: true,
            jobs: Some(jobs),
            worker: Some(worker),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Number of frames recorded so far.
    pub fn count(&self) -> usize {
        self.count
    }

    /// Continues after `count` frames already present in the working folder.
    pub fn resume_from(&mut self, count: usize) {
        self.count = count;
    }

    /// When the next frame may be taken.
    pub fn due_at(&self) -> Instant {
        self.last + self.interval
    }

    pub fn ready(&self) -> bool {
        self.recording && Instant::now() >= self.due_at()
    }

    /// Records an opaque RGBA8 picture of the canvas as the next frame.
    pub fn capture(&mut self, width: u32, height: u32, pixels: Vec<u8>) {
        let path = self.dir.join(dp_io::timelapse::frame_name(self.count));
        if let Some(jobs) = &self.jobs {
            if jobs.send(Job::Frame { path, width, height, pixels }).is_ok() {
                self.count += 1;
            }
        }
        self.last = Instant::now();
    }

    /// The recorded frames, in order, all fully written.
    pub fn frames(&mut self) -> Vec<PathBuf> {
        self.flush();
        dp_io::timelapse::frames_in(&self.dir)
    }

    /// Blocks until every captured frame is on disk.
    fn flush(&mut self) {
        let (done, wait) = mpsc::channel();
        if self.jobs.as_ref().is_some_and(|jobs| jobs.send(Job::Flush(done)).is_ok()) {
            let _ = wait.recv();
        }
    }

    /// Forgets every frame: the recording starts over.
    pub fn clear(&mut self) {
        self.flush();
        let _ = std::fs::remove_dir_all(&self.dir);
        self.count = 0;
        self.last = Instant::now();
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // Closing the channel ends the worker once it has drained it.
        self.jobs = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        // The working folder is scratch space; saved documents carry their
        // own copy of the frames.
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn remove_stale(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let age = entry.metadata().and_then(|meta| meta.modified()).ok().and_then(|at| at.elapsed().ok());
        if age.is_some_and(|age| age > STALE_AFTER) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}
