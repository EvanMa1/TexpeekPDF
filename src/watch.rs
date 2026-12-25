//! File access for the viewer, on its own thread: reading PDFs to open them,
//! and noticing when the open PDF has been rewritten, e.g. by a LaTeX run.
//!
//! All file system calls happen on the watcher thread, so a slow or hung
//! network drive never holds up rendering, which works from memory.
//!
//! The watcher polls the file's modification time and length a few times a
//! second. Polling one file costs next to nothing, works the same on every
//! platform and file system, and copes with every way of replacing a file
//! (rewriting it in place, or writing a new one and renaming it).
//!
//! LaTeX writes the PDF over several seconds for a large document, so a
//! change is only loaded once the file has stopped changing for one poll
//! interval and ends with the `%%EOF` marker that PDF writers put last. A
//! version that fails those checks, or that MuPDF cannot open, is skipped
//! until the file changes again; the viewer keeps showing the last good one.

use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// How often the watched file is looked at.
pub const POLL_INTERVAL: Duration = Duration::from_millis(150);

/// How far from the end of a PDF its `%%EOF` marker may be.
const TAIL: usize = 1024;

/// How much of the end of a PDF tells versions apart when their stamps are
/// equal. It holds the trailer, whose `/ID` LaTeX engines change on every
/// run, and the cross-reference offsets.
const DIGEST_TAIL: usize = 4096;

/// Identifies one version of a file: its modification time and length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl Stamp {
    pub fn of(path: &Path) -> io::Result<Stamp> {
        let meta = fs::metadata(path)?;
        Ok(Stamp {
            modified: meta.modified().ok(),
            len: meta.len(),
        })
    }

    /// Whether a rewrite could leave this exact stamp behind: the file
    /// system keeps whole seconds (FAT keeps 2 s, rounded up) and the time
    /// is within a few seconds of now, so another LaTeX pass of the same
    /// length could still finish in the same time slot.
    fn may_hide_rewrites(&self, now: SystemTime) -> bool {
        let Some(m) = self.modified else {
            return false;
        };
        let whole_second = m
            .duration_since(SystemTime::UNIX_EPOCH)
            .is_ok_and(|d| d.subsec_nanos() == 0);
        let age = match now.duration_since(m) {
            Ok(d) => d,
            Err(e) => e.duration(), // FAT times can be ahead of the clock
        };
        whole_second && age <= Duration::from_secs(3)
    }
}

/// A digest of the end of a PDF, to tell apart versions with equal stamps.
pub fn tail_digest(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes[bytes.len().saturating_sub(DIGEST_TAIL)..].hash(&mut h);
    h.finish()
}

/// The end of a file, up to `n` bytes.
fn read_tail(path: &Path, n: usize) -> io::Result<Vec<u8>> {
    let mut f = File::open(path)?;
    let len = f.seek(SeekFrom::End(0))?;
    f.seek(SeekFrom::Start(len.saturating_sub(n as u64)))?;
    let mut tail = Vec::with_capacity(n);
    f.take(n as u64).read_to_end(&mut tail)?;
    Ok(tail)
}

/// Reads a whole file. Also returns its stamp, if the file did not change
/// while it was being read.
pub fn read_file(path: &Path) -> io::Result<(Vec<u8>, Option<Stamp>)> {
    let before = Stamp::of(path).ok();
    let bytes = fs::read(path)?;
    let after = Stamp::of(path).ok();
    let stamp = before.filter(|b| Some(*b) == after && b.len == bytes.len() as u64);
    Ok((bytes, stamp))
}

/// Whether `bytes` look like a completely written PDF: the `%%EOF` marker is
/// at the end, give or take some trailing whitespace or padding.
pub fn looks_complete(bytes: &[u8]) -> bool {
    let tail = &bytes[bytes.len().saturating_sub(TAIL)..];
    tail.windows(5).any(|w| w == b"%%EOF")
}

/// [`looks_complete`] for a file, reading only its end.
fn file_looks_complete(path: &Path) -> io::Result<bool> {
    Ok(looks_complete(&read_tail(path, TAIL)?))
}

/// The result of one [`Watch::poll`].
#[derive(Debug, PartialEq, Eq)]
pub enum Poll {
    /// Nothing new to load.
    Unchanged,
    /// The file changed and has stayed the same for a poll interval: load it.
    Ready(Stamp),
}

/// Decides when a changed file is worth loading.
#[derive(Debug, Default)]
pub struct Watch {
    /// The version on screen, if known.
    loaded: Option<Stamp>,
    /// A new version seen at the previous poll.
    candidate: Option<Stamp>,
    /// A version that could not be loaded. Not retried until the file
    /// changes again.
    rejected: Option<Stamp>,
}

impl Watch {
    /// Starts watching with `loaded` as the version on screen. If it is not
    /// known, the next stable version of the file is loaded.
    pub fn new(loaded: Option<Stamp>) -> Watch {
        Watch {
            loaded,
            ..Watch::default()
        }
    }

    /// Takes the file's current stamp, or None if it cannot be read, for
    /// example while it is being replaced.
    pub fn poll(&mut self, now: Option<Stamp>) -> Poll {
        if now.is_some() && (now == self.loaded || now == self.rejected) {
            self.candidate = None;
            return Poll::Unchanged;
        }
        // The file is in some other state now, so if it later looks like the
        // loaded or rejected version again, it has been rewritten since: on
        // FAT drives, whose times have a 2 s resolution, two LaTeX passes in
        // a row can leave files of the same length and time.
        self.loaded = None;
        self.rejected = None;
        let Some(now) = now else {
            self.candidate = None;
            return Poll::Unchanged;
        };
        if self.candidate == Some(now) {
            self.candidate = None;
            return Poll::Ready(now);
        }
        self.candidate = Some(now);
        Poll::Unchanged
    }

    /// Records that this version is being loaded, so it is not loaded again.
    /// `None` means the file changed while it was read, so the next stable
    /// version is loaded.
    pub fn loaded(&mut self, stamp: Option<Stamp>) {
        self.loaded = stamp;
        self.candidate = None;
    }

    /// Records that this version could not be loaded.
    pub fn rejected(&mut self, stamp: Stamp) {
        self.rejected = Some(stamp);
    }

    /// Whether `stamp` is the version on screen.
    fn is_loaded(&self, stamp: Stamp) -> bool {
        self.loaded == Some(stamp)
    }
}

/// Why a file was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// To open it.
    Open,
    /// The watched file changed and looks complete.
    Reload,
    /// The user asked for a reload; the file is read as it is.
    ForcedReload,
}

/// Commands for the watcher thread.
pub enum Command {
    /// Read `path` to open it as document `doc`.
    Open { doc: u64, path: PathBuf },
    /// Watch `path`, shown as document `doc`. `stamp` and `digest` (see
    /// [`tail_digest`]) identify the version shown.
    Watch {
        doc: u64,
        path: PathBuf,
        stamp: Option<Stamp>,
        digest: u64,
    },
    /// Read the watched file now, if it is still document `doc`.
    Reload { doc: u64 },
}

/// A file read by the watcher thread.
pub struct Loaded {
    pub doc: u64,
    pub path: PathBuf,
    pub purpose: Purpose,
    /// The file's contents and their stamp, if the file did not change
    /// while it was read.
    pub result: Result<(Vec<u8>, Option<Stamp>), String>,
}

/// Starts the watcher thread. It hands every file it reads to `deliver`,
/// and stops when that returns false or the returned sender is dropped.
pub fn spawn(deliver: impl FnMut(Loaded) -> bool + Send + 'static) -> Sender<Command> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("texpeek-files".into())
        .spawn(move || watcher_main(rx, deliver))
        .expect("failed to start the file thread");
    tx
}

/// The file being watched.
struct Target {
    doc: u64,
    path: PathBuf,
    watch: Watch,
    /// [`tail_digest`] of the version shown.
    digest: u64,
}

fn watcher_main(rx: Receiver<Command>, mut deliver: impl FnMut(Loaded) -> bool) {
    let mut target: Option<Target> = None;
    let mut next_poll = Instant::now();
    loop {
        let cmd = if target.is_some() {
            match rx.recv_timeout(next_poll.saturating_duration_since(Instant::now())) {
                Ok(cmd) => Some(cmd),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => return,
            }
        };
        let loaded = match cmd {
            Some(Command::Open { doc, path }) => {
                let result = read_file(&path).map_err(|e| e.to_string());
                Some(Loaded {
                    doc,
                    path,
                    purpose: Purpose::Open,
                    result,
                })
            }
            Some(Command::Watch {
                doc,
                path,
                stamp,
                digest,
            }) => {
                target = Some(Target {
                    doc,
                    path,
                    watch: Watch::new(stamp),
                    digest,
                });
                next_poll = Instant::now() + POLL_INTERVAL;
                None
            }
            Some(Command::Reload { doc }) => match target.as_mut().filter(|t| t.doc == doc) {
                Some(t) => {
                    let result = read_file(&t.path).map_err(|e| e.to_string());
                    if let Ok((bytes, stamp)) = &result {
                        t.watch.loaded(*stamp);
                        t.digest = tail_digest(bytes);
                    }
                    Some(Loaded {
                        doc,
                        path: t.path.clone(),
                        purpose: Purpose::ForcedReload,
                        result,
                    })
                }
                None => None,
            },
            None => None,
        };
        if let Some(l) = loaded
            && !deliver(l)
        {
            return;
        }
        if let Some(t) = target.as_mut()
            && Instant::now() >= next_poll
        {
            let changed = check(t);
            next_poll = Instant::now() + POLL_INTERVAL;
            if let Some(l) = changed
                && !deliver(l)
            {
                return;
            }
        }
    }
}

/// Polls the watched file and reads it if a new version is ready.
fn check(t: &mut Target) -> Option<Loaded> {
    let now = Stamp::of(&t.path).ok();
    let stamp = match t.watch.poll(now) {
        Poll::Ready(stamp) => stamp,
        // Looks unchanged, but with whole-second times a rewrite of the same
        // length may have come and gone between two polls: compare the end
        // of the file while that is possible.
        Poll::Unchanged => match now {
            Some(s) if t.watch.is_loaded(s) && s.may_hide_rewrites(SystemTime::now()) => {
                match read_tail(&t.path, DIGEST_TAIL) {
                    Ok(tail) if looks_complete(&tail) && tail_digest(&tail) != t.digest => s,
                    _ => return None,
                }
            }
            _ => return None,
        },
    };
    // Check the end first, so a half-written file is not read in full.
    match file_looks_complete(&t.path) {
        Ok(true) => {}
        Ok(false) => {
            t.watch.rejected(stamp);
            return None;
        }
        // Unreadable for now, e.g. locked: try again at the next polls.
        Err(_) => return None,
    }
    match read_file(&t.path) {
        Ok((bytes, Some(stamp))) if looks_complete(&bytes) => {
            t.watch.loaded(Some(stamp));
            t.digest = tail_digest(&bytes);
            Some(Loaded {
                doc: t.doc,
                path: t.path.clone(),
                purpose: Purpose::Reload,
                result: Ok((bytes, Some(stamp))),
            })
        }
        Ok((_, Some(stamp))) => {
            t.watch.rejected(stamp);
            None
        }
        // Changed while it was read, or unreadable: try again.
        Ok((_, None)) | Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(len: u64) -> Stamp {
        Stamp {
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(len)),
            len,
        }
    }

    #[test]
    fn loads_a_change_once_it_is_stable() {
        let mut w = Watch::new(Some(stamp(1)));
        assert_eq!(w.poll(Some(stamp(1))), Poll::Unchanged);
        // LaTeX is writing: the file keeps changing.
        assert_eq!(w.poll(Some(stamp(2))), Poll::Unchanged);
        assert_eq!(w.poll(Some(stamp(3))), Poll::Unchanged);
        // Unchanged since the last poll: load it.
        assert_eq!(w.poll(Some(stamp(3))), Poll::Ready(stamp(3)));
        // The render thread starts a new watch for the loaded version.
        let mut w = Watch::new(Some(stamp(3)));
        assert_eq!(w.poll(Some(stamp(3))), Poll::Unchanged);
        assert_eq!(w.poll(Some(stamp(3))), Poll::Unchanged);
    }

    #[test]
    fn a_missing_file_restarts_the_wait() {
        let mut w = Watch::new(Some(stamp(1)));
        assert_eq!(w.poll(Some(stamp(2))), Poll::Unchanged);
        assert_eq!(w.poll(None), Poll::Unchanged);
        assert_eq!(w.poll(Some(stamp(2))), Poll::Unchanged);
        assert_eq!(w.poll(Some(stamp(2))), Poll::Ready(stamp(2)));
    }

    #[test]
    fn a_rejected_version_waits_for_the_next_change() {
        let mut w = Watch::new(Some(stamp(1)));
        w.poll(Some(stamp(2)));
        assert_eq!(w.poll(Some(stamp(2))), Poll::Ready(stamp(2)));
        w.rejected(stamp(2));
        for _ in 0..3 {
            assert_eq!(w.poll(Some(stamp(2))), Poll::Unchanged);
        }
        w.poll(Some(stamp(4)));
        assert_eq!(w.poll(Some(stamp(4))), Poll::Ready(stamp(4)));
    }

    #[test]
    fn a_rewrite_with_the_same_stamp_is_loaded() {
        // On FAT drives, times have a 2 s resolution: a second LaTeX pass
        // can leave a file with the same time and length as the first.
        let mut w = Watch::new(Some(stamp(7)));
        assert_eq!(w.poll(Some(stamp(0))), Poll::Unchanged); // truncated
        assert_eq!(w.poll(Some(stamp(7))), Poll::Unchanged);
        assert_eq!(w.poll(Some(stamp(7))), Poll::Ready(stamp(7)));
        w.loaded(Some(stamp(7)));
        assert_eq!(w.poll(Some(stamp(7))), Poll::Unchanged);
    }

    #[test]
    fn an_unknown_version_is_loaded_again() {
        // The file changed while it was being read at open time.
        let mut w = Watch::new(None);
        w.poll(Some(stamp(5)));
        assert_eq!(w.poll(Some(stamp(5))), Poll::Ready(stamp(5)));
    }

    #[test]
    fn detects_complete_pdfs() {
        assert!(looks_complete(b"%PDF-1.5\n...\nstartxref\n123\n%%EOF\n"));
        assert!(looks_complete(b"%PDF-1.5\n...%%EOF"));
        assert!(looks_complete(b"%PDF-1.5\n...%%EOF\r\n\0\0\0"));
        assert!(!looks_complete(b"%PDF-1.5\n1 0 obj\n<< /Type /Catalog"));
        assert!(!looks_complete(b""));
        // Only the end counts: an earlier marker belongs to an older revision.
        let mut partial = b"%PDF-1.5\n%%EOF\n".to_vec();
        partial.extend(std::iter::repeat_n(b'x', 4096));
        assert!(!looks_complete(&partial));
    }

    #[test]
    fn checks_only_the_end_of_a_file() {
        let dir = std::env::temp_dir().join(format!("texpeek-tail-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.pdf");
        let mut pdf = b"%PDF-1.5\n".to_vec();
        pdf.extend(std::iter::repeat_n(b'x', 100_000));
        fs::write(&path, &pdf).unwrap();
        assert!(!file_looks_complete(&path).unwrap());
        pdf.extend_from_slice(b"\nstartxref\n9\n%%EOF\n");
        fs::write(&path, &pdf).unwrap();
        assert!(file_looks_complete(&path).unwrap());
        fs::write(&path, b"%%EOF").unwrap();
        assert!(file_looks_complete(&path).unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn whole_second_times_near_now_may_hide_rewrites() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let at = |t: Duration| Stamp {
            modified: Some(SystemTime::UNIX_EPOCH + t),
            len: 10,
        };
        let secs = Duration::from_secs;
        assert!(at(secs(999_999)).may_hide_rewrites(now));
        assert!(at(secs(1_000_002)).may_hide_rewrites(now)); // FAT rounds up
        assert!(!at(secs(999_990)).may_hide_rewrites(now)); // too old
        assert!(!at(secs(999_999) + Duration::from_nanos(123_456)).may_hide_rewrites(now));
        let unknown = Stamp {
            modified: None,
            len: 10,
        };
        assert!(!unknown.may_hide_rewrites(now));
    }

    #[test]
    fn notices_a_rewrite_with_the_same_whole_second_stamp() {
        let dir = std::env::temp_dir().join(format!("texpeek-fat-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.pdf");
        // Two LaTeX passes: same length, different trailer, and like on FAT
        // the same whole-second time.
        let v1 = b"%PDF-1.5\n<< /ID [<aaaa>] >>\n%%EOF\n";
        let v2 = b"%PDF-1.5\n<< /ID [<bbbb>] >>\n%%EOF\n";
        let secs = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
        let write = |bytes: &[u8]| {
            fs::write(&path, bytes).unwrap();
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(time)
                .unwrap();
        };
        write(v1);
        let (tx, rx) = mpsc::channel();
        let files = spawn(move |l| tx.send(l).is_ok());
        files
            .send(Command::Watch {
                doc: 1,
                path: path.clone(),
                stamp: Some(Stamp::of(&path).unwrap()),
                digest: tail_digest(v1),
            })
            .unwrap();
        // The same version is not reloaded.
        assert!(rx.recv_timeout(Duration::from_millis(600)).is_err());
        write(v2);
        assert_eq!(Stamp::of(&path).unwrap().len, v1.len() as u64);
        let l = rx.recv_timeout(Duration::from_secs(2)).expect("reloaded");
        assert_eq!((l.doc, l.purpose), (1, Purpose::Reload));
        assert_eq!(l.result.unwrap().0, v2);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_a_file_with_its_stamp() {
        let dir = std::env::temp_dir().join(format!("texpeek-watch-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.pdf");
        fs::write(&path, b"%PDF-1.5\n%%EOF\n").unwrap();
        let (bytes, s) = read_file(&path).unwrap();
        assert_eq!(bytes.len(), 15);
        assert_eq!(s, Some(Stamp::of(&path).unwrap()));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The file thread ends when nobody can tell it anything any more, also
    /// while it watches a file.
    #[test]
    fn the_file_thread_ends_with_its_channel() {
        let alive = std::sync::Arc::new(());
        for watching in [false, true] {
            let held = alive.clone();
            let tx = spawn(move |_| {
                let _held = &held;
                true
            });
            if watching {
                tx.send(Command::Watch {
                    doc: 1,
                    path: std::env::temp_dir().join("texpeek-not-there.pdf"),
                    stamp: None,
                    digest: 0,
                })
                .unwrap();
            }
            drop(tx);
            let end = Instant::now() + Duration::from_secs(10);
            while std::sync::Arc::strong_count(&alive) > 1 && Instant::now() < end {
                thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(std::sync::Arc::strong_count(&alive), 1);
        }
    }
}
