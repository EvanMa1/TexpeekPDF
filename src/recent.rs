//! The files read last, to be opened again: in the window with no document
//! and in the menu. Those that are gone are left out.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use egui::{Align2, FontId, Rect, ViewportId, pos2};

use crate::chrome::Chrome;
use crate::state::Store;

/// How many are listed, and how many are looked for: some may be gone.
const LISTED: usize = 12;
const LOOKED_FOR: usize = 24;
/// How long it may take to find out which are there. A network drive that
/// does not answer is given no more than this.
const WAIT: Duration = Duration::from_millis(500);
/// The list is made anew when it is shown again after this long.
const AGAIN: Duration = Duration::from_secs(1);

/// Those of `files` that are there. One of which that is not known after
/// `wait` is taken to be.
pub fn existing(files: Vec<PathBuf>, wait: Duration) -> Vec<PathBuf> {
    let until = Instant::now() + wait;
    let (tx, rx) = mpsc::channel();
    for (i, path) in files.iter().enumerate() {
        let (tx, path) = (tx.clone(), path.clone());
        // One for each: they can be on drives that take long.
        let _ = std::thread::Builder::new()
            .name("texpeek-files".into())
            .spawn(move || {
                let found = std::fs::metadata(path);
                let gone = found.is_err_and(|e| e.kind() == ErrorKind::NotFound);
                let _ = tx.send((i, gone));
            });
    }
    drop(tx);
    let mut gone = vec![false; files.len()];
    while let Ok((i, is_gone)) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        gone[i] = is_gone;
    }
    let files = files.into_iter().zip(gone);
    files.filter(|(_, gone)| !gone).map(|(f, _)| f).collect()
}

#[derive(Default)]
pub struct Recent {
    found: Arc<Mutex<Arc<Vec<PathBuf>>>>,
    is_looking: Arc<AtomicBool>,
    /// The files that were looked for last, and when the list was last shown.
    looked_for: Vec<PathBuf>,
    shown_at: Option<Instant>,
}

impl Recent {
    /// The list as it was when it was last looked for.
    pub fn known(&self) -> Arc<Vec<PathBuf>> {
        let found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&found)
    }

    /// The list, while it is shown in `window`, which is drawn again if it
    /// turns out to be another one.
    pub fn files(
        &mut self,
        store: &Store,
        ctx: &egui::Context,
        window: ViewportId,
    ) -> Arc<Vec<PathBuf>> {
        let files = store.recent(LOOKED_FOR);
        let before = self.shown_at.replace(Instant::now());
        let is_old = self.looked_for != files || before.is_none_or(|t| t.elapsed() > AGAIN);
        if is_old && !self.is_looking.swap(true, Ordering::Relaxed) {
            let (list, is_looking) = (Arc::clone(&self.found), Arc::clone(&self.is_looking));
            self.looked_for.clone_from(&files);
            let ctx = ctx.clone();
            let look = move || {
                let mut files = existing(files, WAIT);
                files.truncate(LISTED);
                let mut list = list.lock().unwrap_or_else(PoisonError::into_inner);
                if **list != files {
                    *list = Arc::new(files);
                    ctx.request_repaint_of(window);
                }
                is_looking.store(false, Ordering::Relaxed);
            };
            let thread = std::thread::Builder::new().name("texpeek-recent".into());
            if thread.spawn(look).is_err() {
                self.is_looking.store(false, Ordering::Relaxed);
            }
        }
        self.known()
    }
}

/// The name of the file `path`, and the folder it is in at the right of it as
/// far as there is room in `rect`. Returns whether something is left out.
pub fn paint(
    painter: &egui::Painter,
    rect: Rect,
    chrome: &Chrome,
    path: &Path,
    body: FontId,
) -> bool {
    let rect = rect.shrink2(egui::vec2(8.0, 0.0));
    let name = path.file_name().unwrap_or(path.as_os_str());
    let name = name.to_string_lossy().into_owned();
    let mut job = egui::text::LayoutJob::simple_singleline(name, body, chrome.text);
    job.wrap = egui::text::TextWrapping::truncate_at_width(0.75 * rect.width());
    let name = painter.layout_job(job);
    let mut is_cut = name.elided;
    let y = rect.center().y;
    let room = rect.width() - name.size().x - 16.0;
    painter.galley(
        pos2(rect.left(), y - name.size().y / 2.0),
        name,
        chrome.text,
    );
    let font = crate::chrome::small();
    let width = |s: &str| {
        let galley = painter.layout_no_wrap(s.to_owned(), font.clone(), chrome.text2);
        galley.size().x
    };
    let folder = path
        .parent()
        .and_then(|p| shortened(p, |s| width(s) <= room));
    is_cut |= folder.as_ref().is_none_or(|f| f.starts_with('…'));
    if let Some(folder) = folder {
        let at = pos2(rect.right(), y);
        painter.text(at, Align2::RIGHT_CENTER, folder, font, chrome.text2);
    }
    is_cut
}

/// A folder as text, without as many of the first parts as it takes for it
/// to fit. None if there is no room even for the last one.
fn shortened(folder: &Path, fits: impl Fn(&str) -> bool) -> Option<String> {
    let whole = folder.display().to_string();
    if fits(&whole) {
        return Some(whole);
    }
    let parts: Vec<String> = folder
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let end = |i: usize| {
        let rest = parts[i..].join(std::path::MAIN_SEPARATOR_STR);
        format!("…{}{rest}", std::path::MAIN_SEPARATOR)
    };
    (1..parts.len()).map(end).find(|s| fits(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_shortened_at_its_beginning() {
        let folder: PathBuf = ["work", "papers", "论文", "draft 3"].iter().collect();
        let short = |n: usize| {
            let text = shortened(&folder, |s| s.chars().count() <= n)?;
            Some(text.replace('\\', "/"))
        };
        assert_eq!(short(100).unwrap(), "work/papers/论文/draft 3");
        assert_eq!(short(20).unwrap(), "…/papers/论文/draft 3");
        assert_eq!(short(12).unwrap(), "…/论文/draft 3");
        assert_eq!(short(9).unwrap(), "…/draft 3");
        assert_eq!(short(5), None);
    }

    #[test]
    fn files_that_are_gone_are_left_out() {
        let dir = std::env::temp_dir().join(format!("texpeek-recent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let [a, b, c] = ["a.pdf", "b.pdf", "c/d.pdf"].map(|f| dir.join(f));
        std::fs::write(&a, "").unwrap();
        let all = vec![b.clone(), a.clone(), c, dir.clone()];
        let wait = Duration::from_secs(10);
        assert_eq!(existing(all, wait), [a, dir.clone()]);
        // It is not waited for: it can still be there.
        assert_eq!(existing(vec![b.clone()], Duration::ZERO), [b]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
