//! What texpeek remembers between runs: where each document was being read,
//! the tabs that were open, and the view settings.
//!
//! It is kept in one small text file, `state.txt`, in the user's local
//! application data folder. A thread of its own writes it, a moment after
//! something changed and when texpeek closes. Several texpeek processes can
//! share the file: each writes under a lock, after reading the file again
//! and keeping what the others wrote meanwhile, if that is newer.
//!
//! The file is a header line, `texpeek-state` and the version, then a line
//! per setting and one per document, fields separated by tabs:
//!
//! ```text
//! page-color    green
//! day-color     white
//! custom-color  216  216  208
//! inverse-search  <command, if one is set>
//! restore-tabs  1
//! tab           <1 for the one shown, or else 0> <path>
//! file          <used> <page> <x> <y> <zoom or fit> <path>
//! ```
//!
//! The path is always the last field. A later version may add fields before
//! it, and lines of new kinds: this version keeps what it does not
//! understand as it is. It never writes a file whose header names a later
//! version.
//!
//! The first versions only knew light and dark pages, in a `dark-pages`
//! line. It is still written, for them, and read where there is no
//! `page-color` line: they keep that line, which they do not understand,
//! as it is.

use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::layout;
use crate::paper::{self, Paper};

/// How many documents are remembered, the most recently read ones.
const MAX_FILES: usize = 200;
/// How many tabs are.
const MAX_TABS: usize = 100;
/// How many lines a later version wrote are kept.
const MAX_OTHER_LINES: usize = 200;
/// How long after a setting changed the file is written: one that is
/// dragged, as a color or a width, changes many times a second.
const SETTING_DELAY: Duration = Duration::from_secs(1);
/// How long after a position changed the file is written. They come at a
/// slow pace, and one not written is lost if texpeek is killed.
const POSITION_DELAY: Duration = Duration::from_millis(20);
/// How long to wait before trying again after the file could not be written.
const RETRY_DELAY: Duration = Duration::from_secs(30);
/// How long closing texpeek waits for the file to be written.
const FLUSH_WAIT: Duration = Duration::from_secs(3);
/// How long to wait for another texpeek that is writing the file.
const LOCK_WAIT: Duration = Duration::from_secs(1);
/// How long looking up a position waits for the file to be read again.
const REFRESH_WAIT: Duration = Duration::from_millis(150);

const MAGIC: &str = "texpeek-state";
const VERSION: u32 = 1;
const FILE_NAME: &str = "state.txt";
const LOCK_NAME: &str = "state.lock";

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// The page color chosen.
    pub paper: Paper,
    /// The one to go back to when Night is switched off.
    pub day: Paper,
    /// The color of [`Paper::Custom`], kept while another one is chosen.
    pub custom: [u8; 3],
    /// Whether the outline sidebar is shown.
    pub outline: bool,
    /// Its width, in logical pixels.
    pub outline_width: f32,
    /// The command for inverse search set in the window, which counts for
    /// more than that of the command line.
    pub inverse: Option<String>,
    /// The tabs that were open are there again at the next start.
    pub restore: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            paper: Paper::White,
            day: Paper::White,
            custom: paper::DEFAULT_CUSTOM,
            outline: false,
            outline_width: 240.0,
            inverse: None,
            restore: true,
        }
    }
}

/// A change to one setting. Only the settings a texpeek changed are
/// written: those another one changed meanwhile stay as it left them.
#[derive(Clone, Debug, PartialEq)]
pub enum Setting {
    Paper(Paper),
    Day(Paper),
    Custom([u8; 3]),
    Outline(bool),
    OutlineWidth(f32),
    Inverse(Option<String>),
    Restore(bool),
}

impl Settings {
    pub fn apply(&mut self, change: Setting) {
        match change {
            Setting::Paper(paper) => self.paper = paper,
            Setting::Day(paper) => self.day = paper,
            Setting::Custom(color) => self.custom = color,
            Setting::Outline(on) => self.outline = on,
            Setting::OutlineWidth(w) => self.outline_width = w.clamp(80.0, 2000.0),
            Setting::Inverse(command) => self.inverse = command.as_deref().and_then(one_line),
            Setting::Restore(on) => self.restore = on,
        }
    }
}

/// A command as it can be written to the file, in one field of one line. An
/// empty one is none.
fn one_line(command: &str) -> Option<String> {
    let line = command.replace(char::is_control, " ");
    let line = line.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

/// Where a document was being read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    /// The point at the top left corner of the view.
    pub at: layout::Anchor,
    /// Logical pixels per point; None to fit the page width to the window.
    pub zoom: Option<f32>,
}

impl Position {
    /// Whether the two are the same for the reader: within half a point.
    pub fn same_as(&self, other: &Position) -> bool {
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        self.at.page == other.at.page
            && near(self.at.x_pt, other.at.x_pt)
            && near(self.at.y_pt, other.at.y_pt)
            && match (self.zoom, other.zoom) {
                (Some(a), Some(b)) => (a - b).abs() < 1e-4,
                (a, b) => a.is_none() && b.is_none(),
            }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct File {
    pub path: PathBuf,
    pub position: Position,
    /// When it was last read, in seconds since 1970.
    pub used: u64,
    /// Fields a later version wrote before the path, kept as they are.
    other: String,
}

impl File {
    pub fn new(path: PathBuf, position: Position, used: u64) -> File {
        File {
            path,
            position,
            used,
            other: String::new(),
        }
    }

    /// Keeps the fields a later version wrote in `old`, a record of the
    /// same document, when this one has none.
    fn keep_other(&mut self, old: &File) {
        if self.other.is_empty() {
            self.other.clone_from(&old.other);
        }
    }
}

/// The files that are open in tabs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tabs {
    pub files: Vec<PathBuf>,
    /// The place of the one shown among them.
    pub shown: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub settings: Settings,
    pub tabs: Tabs,
    /// By [`key`] of their path.
    pub files: HashMap<String, File>,
    /// Lines this version does not understand, kept as they are.
    other: Vec<String>,
}

/// What a state file turned out to hold.
#[derive(Debug)]
enum Contents {
    Missing,
    Parsed(State),
    /// Written by a later version: not to be touched.
    Later,
    /// Not a state file.
    Garbage,
    Unreadable(io::Error),
}

/// Seconds since 1970, now.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The text two absolute paths of the same file have in common: their
/// components, compared without case where file names ignore it.
pub fn key(path: &Path) -> String {
    let mut key = String::new();
    for c in path.components() {
        if matches!(c, std::path::Component::CurDir) {
            continue;
        }
        // Of a name that is not Unicode, `to_string_lossy` keeps too little:
        // two of them could look the same.
        let s = match c.as_os_str().to_str() {
            Some(s) => std::borrow::Cow::Borrowed(s),
            None => format!("{:?}", c.as_os_str()).into(),
        };
        // Windows has a second form of each path: `\\?\C:\main.pdf`, and
        // `\\?\UNC\server\share\main.pdf` for `\\server\share\main.pdf`.
        let s = match s.strip_prefix(r"\\?\") {
            Some(rest) if cfg!(windows) => match rest.strip_prefix(r"UNC\") {
                Some(share) => format!(r"\\{share}").into(),
                None => rest.to_owned().into(),
            },
            _ => s,
        };
        // Windows and macOS ignore case in file names by default.
        if cfg!(any(windows, target_os = "macos")) {
            key.push_str(&s.to_lowercase());
        } else {
            key.push_str(&s);
        }
        // Not in any component: components never contain a slash.
        key.push('/');
    }
    key
}

impl State {
    /// Reads the text of a state file.
    fn parse(text: &str) -> Contents {
        // Notepad and PowerShell may put a byte order mark in front.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut lines = text.lines();
        let header = lines.next().unwrap_or("").trim();
        let Some(rest) = header.strip_prefix(MAGIC) else {
            return Contents::Garbage;
        };
        // A later version may add something after the number.
        let version = rest.split_whitespace().next().unwrap_or("");
        match version.parse::<u32>() {
            Ok(VERSION) => {}
            Ok(v) if v > VERSION => return Contents::Later,
            _ => return Contents::Garbage,
        }
        let mut state = State::default();
        // What a `dark-pages` line says, and whether a `page-color` line,
        // which counts for more, was there.
        let (mut dark_pages, mut page_color) = (false, false);
        for line in lines {
            let line = line.trim_end_matches('\r');
            if line.trim().is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            let value = fields.get(1).copied().unwrap_or("");
            let s = &mut state.settings;
            match fields[0] {
                "dark-pages" => dark_pages = value == "1",
                "page-color" => {
                    if let Some(paper) = Paper::from_key(value.trim()) {
                        s.paper = paper;
                        page_color = true;
                    }
                }
                "day-color" => {
                    let paper = Paper::from_key(value.trim());
                    if let Some(paper) = paper.filter(|p| *p != Paper::Night) {
                        s.day = paper;
                    }
                }
                "custom-color" => {
                    let channel = |i: usize| fields.get(i)?.trim().parse::<u8>().ok();
                    if let (Some(r), Some(g), Some(b)) = (channel(1), channel(2), channel(3)) {
                        s.custom = [r, g, b];
                    }
                }
                "outline" => s.outline = value == "1",
                "outline-width" => {
                    if let Some(w) = value.parse::<f32>().ok().filter(|w| w.is_finite()) {
                        s.apply(Setting::OutlineWidth(w));
                    }
                }
                "inverse-search" => s.inverse = one_line(value),
                "restore-tabs" => s.restore = value != "0",
                "tab" => {
                    let path = fields.last().map(PathBuf::from);
                    let path = path.filter(|p| fields.len() > 2 && p.is_absolute());
                    let tabs = &mut state.tabs;
                    if let Some(path) = path.filter(|_| tabs.files.len() < MAX_TABS) {
                        if value == "1" {
                            tabs.shown = tabs.files.len();
                        }
                        tabs.files.push(path);
                    }
                }
                // A line that does not parse is dropped.
                "file" => {
                    if let Some(f) = parse_file(&fields) {
                        state.insert(f);
                    }
                }
                _ if state.other.len() < MAX_OTHER_LINES => state.other.push(line.to_string()),
                _ => {}
            }
        }
        if dark_pages && !page_color {
            state.settings.paper = Paper::Night;
        }
        Contents::Parsed(state)
    }

    /// The text of a state file.
    fn to_text(&self) -> String {
        let s = &self.settings;
        let [r, g, b] = s.custom;
        let mut text = format!(
            "{MAGIC}\t{VERSION}\ndark-pages\t{}\npage-color\t{}\nday-color\t{}\n\
             custom-color\t{r}\t{g}\t{b}\noutline\t{}\noutline-width\t{}\n",
            u8::from(s.paper.look(s.custom).dark),
            s.paper.key(),
            s.day.key(),
            u8::from(s.outline),
            s.outline_width
        );
        if let Some(command) = &s.inverse {
            text.push_str(&format!("inverse-search\t{command}\n"));
        }
        text.push_str(&format!("restore-tabs\t{}\n", u8::from(s.restore)));
        for (i, path) in self.tabs.files.iter().take(MAX_TABS).enumerate() {
            if let Some(path) = storable(path) {
                let shown = u8::from(i == self.tabs.shown);
                text.push_str(&format!("tab\t{shown}\t{path}\n"));
            }
        }
        let mut files: Vec<&File> = self.files.values().collect();
        files.sort_by(|a, b| b.used.cmp(&a.used).then_with(|| a.path.cmp(&b.path)));
        for f in files {
            let Some(path) = storable(&f.path) else {
                continue;
            };
            let p = &f.position;
            let zoom = p.zoom.map_or("fit".to_string(), |z| z.to_string());
            let other = if f.other.is_empty() {
                String::new()
            } else {
                format!("{}\t", f.other)
            };
            text.push_str(&format!(
                "file\t{}\t{}\t{}\t{}\t{zoom}\t{other}{path}\n",
                f.used, p.at.page, p.at.x_pt, p.at.y_pt
            ));
        }
        for line in &self.other {
            text.push_str(line);
            text.push('\n');
        }
        text
    }

    /// Adds `file`, unless a newer record of it is there already.
    fn insert(&mut self, file: File) {
        let k = key(&file.path);
        if self.files.get(&k).is_none_or(|old| old.used <= file.used) {
            self.files.insert(k, file);
        }
    }

    #[cfg(test)]
    fn get(&self, path: &Path) -> Option<&File> {
        self.files.get(&key(path))
    }

    /// Forgets all but the [`MAX_FILES`] most recently read documents.
    fn prune(&mut self) {
        if self.files.len() <= MAX_FILES {
            return;
        }
        let mut used: Vec<(u64, String)> = self
            .files
            .iter()
            .map(|(k, f)| (f.used, k.clone()))
            .collect();
        used.sort_by(|a, b| b.cmp(a));
        for (_, k) in used.into_iter().skip(MAX_FILES) {
            self.files.remove(&k);
        }
    }
}

/// The path as it is written to the file, if it can be: as text, without
/// the tab and line breaks that separate the file's fields and lines.
fn storable(path: &Path) -> Option<&str> {
    let s = path.to_str()?;
    let ok = path.is_absolute() && !s.contains(['\t', '\n', '\r']);
    ok.then_some(s)
}

/// A `file` line, split at its tabs: `file`, five fields, maybe fields of a
/// later version, and the path.
fn parse_file(fields: &[&str]) -> Option<File> {
    let [_, used, page, x, y, zoom, rest @ ..] = fields else {
        return None;
    };
    let (path, other) = rest.split_last()?;
    let finite = |s: &str| s.parse::<f32>().ok().filter(|v| v.is_finite());
    let zoom = match *zoom {
        "fit" => None,
        z => Some(layout::clamp_zoom(finite(z)?)),
    };
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return None;
    }
    Some(File {
        path,
        position: Position {
            at: layout::Anchor {
                page: page.parse().ok()?,
                x_pt: finite(x)?,
                y_pt: finite(y)?,
            },
            zoom,
        },
        used: used.parse().ok()?,
        other: other.join("\t"),
    })
}

/// The folder `program` keeps its state in, if there is one.
fn state_dir(program: &str) -> Option<PathBuf> {
    let from = |var: &str| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if cfg!(windows) {
        // Local, not roaming: the positions are of files on this computer.
        from("LOCALAPPDATA")
            .or_else(|| from("APPDATA"))
            .map(|d| d.join(program))
    } else if cfg!(target_os = "macos") {
        from("HOME").map(|h| h.join("Library/Application Support").join(program))
    } else {
        from("XDG_STATE_HOME")
            .or_else(|| from("HOME").map(|h| h.join(".local/state")))
            .map(|d| d.join(program))
    }
}

fn read(path: &Path) -> Contents {
    match std::fs::read(path) {
        Ok(bytes) => State::parse(&String::from_utf8_lossy(&bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Contents::Missing,
        Err(e) => Contents::Unreadable(e),
    }
}

/// Writes `state` to `path` in one step: the file is either the old one or
/// the new one, never half written, even if the computer goes off.
fn write(path: &Path, state: &State) -> io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let result = std::fs::File::create(&tmp)
        .and_then(|mut f| {
            f.write_all(state.to_text().as_bytes())?;
            f.sync_all()
        })
        .and_then(|()| rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Renames `from` to `to`, trying again for a moment while another program
/// (on Windows, often a virus scanner) has one of them open.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    const SHARING_VIOLATION: i32 = 32;
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(e)
                if tries < 10
                    && (e.kind() == io::ErrorKind::PermissionDenied
                        || (cfg!(windows) && e.raw_os_error() == Some(SHARING_VIOLATION))) =>
            {
                tries += 1;
                thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

/// Takes the lock that keeps two texpeek processes from writing the state
/// file at once. It is held until the returned file is dropped.
fn lock(path: &Path) -> io::Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    let end = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < end => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "another texpeek is writing it",
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
    }
}

enum Msg {
    File(File),
    Setting(Setting),
    Tabs(Tabs),
    /// Write now if anything changed, then answer.
    Flush(Sender<()>),
}

/// The positions known to this texpeek: those it read at start, its own,
/// and those other texpeek processes wrote, as seen when it last wrote.
type Known = Arc<Mutex<HashMap<String, File>>>;

fn lock_known(known: &Known) -> MutexGuard<'_, HashMap<String, File>> {
    known.lock().unwrap_or_else(|e| e.into_inner())
}

/// How many times the file was asked to be read again, and how many of
/// those reads are done.
#[derive(Default)]
struct Reads {
    asked: u64,
    done: u64,
}

type ReadsDone = Arc<(Mutex<Reads>, Condvar)>;

/// Hands what is to be remembered to the thread that writes it.
pub struct Store {
    tx: Option<Sender<Msg>>,
    known: Known,
    /// The tabs that were open when it was read.
    tabs: Tabs,
    /// The thread that reads the file again, and how far it got.
    reader: Option<Sender<()>>,
    reads: ReadsDone,
}

impl Store {
    /// Reads the state file of `program` and starts the thread that writes
    /// it. Returns the settings it holds.
    pub fn open(program: &str) -> (Store, Settings) {
        match state_dir(program) {
            Some(dir) => Store::open_in(dir),
            None => (Store::in_memory(), Settings::default()),
        }
    }

    /// Remembers only until texpeek ends.
    pub fn in_memory() -> Store {
        Store {
            tx: None,
            known: Known::default(),
            tabs: Tabs::default(),
            reader: None,
            reads: ReadsDone::default(),
        }
    }

    pub fn open_in(dir: PathBuf) -> (Store, Settings) {
        let path = dir.join(FILE_NAME);
        let state = match read(&path) {
            Contents::Parsed(state) => state,
            _ => State::default(),
        };
        let known = Arc::new(Mutex::new(state.files));
        let (tx, rx) = mpsc::channel();
        let writer = Writer::new(dir, known.clone());
        let started = thread::Builder::new()
            .name("texpeek-state".into())
            .spawn(move || writer.run(rx));
        let tx = started.is_ok().then_some(tx);
        let reads = ReadsDone::default();
        let (reader, asks) = mpsc::channel();
        let (k, r) = (known.clone(), reads.clone());
        let started = thread::Builder::new()
            .name("texpeek-state-reader".into())
            .spawn(move || read_again(&path, &k, &r, &asks));
        let reader = started.is_ok().then_some(reader);
        let store = Store {
            tx,
            known,
            tabs: state.tabs,
            reader,
            reads,
        };
        (store, state.settings)
    }

    /// Where `path` was being read when it was last shown. If the file is
    /// being read again, waits a moment for that.
    pub fn position(&self, path: &Path) -> Option<Position> {
        let (reads, done) = &*self.reads;
        let reads = reads.lock().unwrap_or_else(|e| e.into_inner());
        let wait = done.wait_timeout_while(reads, REFRESH_WAIT, |r| r.done < r.asked);
        drop(wait);
        lock_known(&self.known).get(&key(path)).map(|f| f.position)
    }

    pub fn remember(&self, mut file: File) {
        let k = key(&file.path);
        let mut known = lock_known(&self.known);
        if let Some(old) = known.get(&k) {
            file.keep_other(old);
        }
        known.insert(k, file.clone());
        drop(known);
        self.send(Msg::File(file));
    }

    /// The `n` files that were read last, the last one first.
    pub fn recent(&self, n: usize) -> Vec<PathBuf> {
        let known = lock_known(&self.known);
        let mut files: Vec<(u64, &Path)> = known.values().map(|f| (f.used, &*f.path)).collect();
        files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        files.iter().take(n).map(|f| f.1.to_owned()).collect()
    }

    /// The tabs that were open when texpeek was last closed.
    pub fn tabs_before(&self) -> &Tabs {
        &self.tabs
    }

    pub fn set_tabs(&self, tabs: Tabs) {
        self.send(Msg::Tabs(tabs));
    }

    pub fn set(&self, change: Setting) {
        self.send(Msg::Setting(change));
    }

    /// Reads the file again for positions another texpeek wrote. Called
    /// when a document is about to be opened, so that it opens where it
    /// was last read by any texpeek: the file is read while it opens, by a
    /// thread of its own. Not by the one that writes it, which may be
    /// waiting for the lock, and not here: the file may be on a network
    /// drive that hangs.
    pub fn refresh(&self) {
        if let Some(reader) = &self.reader {
            let (reads, _) = &*self.reads;
            reads.lock().unwrap_or_else(|e| e.into_inner()).asked += 1;
            if reader.send(()).is_err() {
                reads.lock().unwrap_or_else(|e| e.into_inner()).asked -= 1;
            }
        }
    }

    fn send(&self, msg: Msg) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(msg);
        }
    }

    /// Writes what has not been written yet, waiting for it a moment.
    pub fn flush(&self) {
        if let Some(tx) = &self.tx {
            let (ack, done) = mpsc::channel();
            if tx.send(Msg::Flush(ack)).is_ok() {
                let _ = done.recv_timeout(FLUSH_WAIT);
            }
        }
    }
}

/// How a write went.
enum Saved {
    Done,
    /// Try again later.
    Later,
    /// A later version owns the file.
    Never,
}

/// The thread that writes the state file.
struct Writer {
    path: PathBuf,
    lock_path: PathBuf,
    known: Known,
    /// Records not written yet, by key.
    files: HashMap<String, File>,
    settings: Vec<Setting>,
    tabs: Option<Tabs>,
    /// Whether the file is a later version's, not to be written.
    later: bool,
}

impl Writer {
    fn new(dir: PathBuf, known: Known) -> Writer {
        Writer {
            path: dir.join(FILE_NAME),
            lock_path: dir.join(LOCK_NAME),
            known,
            files: HashMap::new(),
            settings: Vec::new(),
            tabs: None,
            later: false,
        }
    }

    fn run(mut self, rx: Receiver<Msg>) {
        // When to write what changed.
        let mut due: Option<Instant> = None;
        // Whether that is another try after a write that failed: changes
        // made meanwhile do not bring it forward.
        let mut retrying = false;
        let sooner = |due: Option<Instant>, retrying: bool, delay: Duration| match due {
            Some(when) if retrying => Some(when),
            Some(when) => Some(when.min(Instant::now() + delay)),
            None => Some(Instant::now() + delay),
        };
        loop {
            let msg = match due {
                Some(when) => rx.recv_timeout(when.saturating_duration_since(Instant::now())),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let mut ack = None;
            match msg {
                Ok(Msg::File(_) | Msg::Setting(_) | Msg::Tabs(_)) if self.later => continue,
                Ok(Msg::File(f)) => {
                    self.files.insert(key(&f.path), f);
                    due = sooner(due, retrying, POSITION_DELAY);
                    continue;
                }
                Ok(Msg::Setting(s)) => {
                    self.settings.push(s);
                    due = sooner(due, retrying, SETTING_DELAY);
                    continue;
                }
                Ok(Msg::Tabs(tabs)) => {
                    self.tabs = Some(tabs);
                    due = sooner(due, retrying, POSITION_DELAY);
                    continue;
                }
                Ok(Msg::Flush(a)) => ack = Some(a),
                Err(RecvTimeoutError::Timeout) => {}
                // texpeek is closing, and has flushed: a write started now
                // could be cut off half way when the process ends.
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if due.is_some() {
                let saved = self.save();
                retrying = matches!(saved, Saved::Later);
                due = match saved {
                    Saved::Done => None,
                    Saved::Later => Some(Instant::now() + RETRY_DELAY),
                    Saved::Never => {
                        self.later = true;
                        self.files.clear();
                        self.settings.clear();
                        self.tabs = None;
                        None
                    }
                };
            }
            if let Some(a) = ack {
                let _ = a.send(());
            }
        }
    }

    /// Reads the file, adds what changed and writes it back, under the lock.
    fn save(&mut self) -> Saved {
        let path = self.path.clone();
        let result = (|| -> io::Result<Saved> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let _lock = lock(&self.lock_path)?;
            remove_leftovers(&path);
            let mut state = match read(&path) {
                Contents::Missing => State::default(),
                Contents::Parsed(state) => state,
                Contents::Later => {
                    eprintln!(
                        "texpeek: {} is from a later texpeek; not changing it",
                        path.display()
                    );
                    return Ok(Saved::Never);
                }
                Contents::Garbage => {
                    // Keep it for whoever wants to look, and start afresh.
                    // If it cannot be put aside, it is not written over.
                    let mut bad = path.as_os_str().to_owned();
                    bad.push(format!(".{}.bad", now()));
                    rename(&path, Path::new(&bad))?;
                    State::default()
                }
                Contents::Unreadable(e) => return Err(e),
            };
            self.merge(&mut state);
            state.prune();
            write(&path, &state)?;
            self.files.clear();
            self.settings.clear();
            self.tabs = None;
            learn(&self.known, &state);
            Ok(Saved::Done)
        })();
        result.unwrap_or_else(|e| {
            eprintln!("texpeek: could not write {}: {e}", path.display());
            Saved::Later
        })
    }

    /// Adds what changed here to `state`, read from the file.
    fn merge(&self, state: &mut State) {
        let now = now();
        for (k, f) in &self.files {
            // Another texpeek may have read the document since. A record
            // from the future, though, was made while the clock was wrong.
            let replace = state
                .files
                .get(k)
                .is_none_or(|old| old.used <= f.used || old.used > now);
            if replace {
                let mut f = f.clone();
                // This version only keeps those fields: the ones in the
                // file are the latest.
                if let Some(old) = state.files.get(k) {
                    f.other.clone_from(&old.other);
                }
                state.files.insert(k.clone(), f);
            }
        }
        for s in &self.settings {
            state.settings.apply(s.clone());
        }
        if let Some(tabs) = &self.tabs {
            state.tabs.clone_from(tabs);
        }
    }
}

/// Makes the newer positions in `state`, read from the file, known here:
/// those other texpeek processes wrote. A record from the future, made
/// while the clock was wrong, is newer than none, and older than any.
fn learn(known: &Known, state: &State) {
    let now = now();
    let mut known = lock_known(known);
    for (k, f) in &state.files {
        let take = match known.get(k) {
            None => true,
            Some(old) => f.used <= now && (old.used < f.used || old.used > now),
        };
        if take {
            known.insert(k.clone(), f.clone());
        }
    }
}

/// The thread that reads the file again when asked to. The file is
/// replaced in one step: it is read without the lock.
fn read_again(path: &Path, known: &Known, reads: &ReadsDone, asks: &Receiver<()>) {
    let (count, done) = &**reads;
    while asks.recv().is_ok() {
        // One read answers every ask made before it starts.
        while asks.try_recv().is_ok() {}
        let asked = count.lock().unwrap_or_else(|e| e.into_inner()).asked;
        if let Contents::Parsed(state) = read(path) {
            learn(known, &state);
        }
        count.lock().unwrap_or_else(|e| e.into_inner()).done = asked;
        done.notify_all();
    }
}

/// Removes the temporary files of writes that were cut off: called with
/// the lock held, when no other write can be under way.
fn remove_leftovers(path: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return;
    };
    let mut prefix = name.to_owned();
    prefix.push(".");
    let prefix = prefix.to_string_lossy().into_owned();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&prefix) && name.ends_with(".tmp") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn abs(name: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(format!(r"C:\Users\Ann Lee\论文\{name}"))
        } else {
            PathBuf::from(format!("/home/ann lee/论文/{name}"))
        }
    }

    fn file(name: &str, page: usize, used: u64) -> File {
        File::new(
            abs(name),
            Position {
                at: layout::Anchor {
                    page,
                    x_pt: -10.0,
                    y_pt: 123.25,
                },
                zoom: if page.is_multiple_of(2) {
                    None
                } else {
                    Some(2.5)
                },
            },
            used,
        )
    }

    fn parsed(text: &str) -> State {
        match State::parse(text) {
            Contents::Parsed(s) => s,
            other => panic!("not parsed: {other:?}"),
        }
    }

    fn page_on_disk(dir: &Path, name: &str) -> Option<usize> {
        let Contents::Parsed(s) = read(&dir.join(FILE_NAME)) else {
            return None;
        };
        s.get(&abs(name)).map(|f| f.position.at.page)
    }

    #[test]
    fn state_survives_writing_and_reading() {
        let mut s = State {
            settings: Settings {
                paper: Paper::Night,
                day: Paper::Sepia,
                custom: [1, 20, 255],
                outline: true,
                outline_width: 312.5,
                inverse: Some(r#""C:\My Editor\e.exe" "%f" -line %l"#.to_owned()),
                restore: false,
            },
            tabs: Tabs {
                files: vec![abs("b c.pdf"), abs("a.pdf")],
                shown: 1,
            },
            ..State::default()
        };
        s.insert(file("a.pdf", 3, 100));
        s.insert(file("b c.pdf", 0, 200));
        let again = parsed(&s.to_text());
        assert_eq!(again, s);
        assert_eq!(again.get(&abs("a.pdf")).unwrap().position.zoom, Some(2.5));
        assert_eq!(again.get(&abs("b c.pdf")).unwrap().position.zoom, None);
        // With Windows line ends and a byte order mark too.
        let windows = format!("\u{feff}{}", s.to_text().replace('\n', "\r\n"));
        assert_eq!(parsed(&windows), s);
    }

    #[test]
    fn bad_lines_are_skipped_and_bad_files_recognized() {
        let p = abs("a.pdf");
        let p = p.display();
        let text = format!(
            "{MAGIC}\t1\nfile\t1\t2\t3\t4\tfit\trelative.pdf\nfile\tx\t2\t3\t4\tfit\t{p}\n\
             file\t1\t2\tNaN\t4\tfit\t{p}\nfile\t1\t2\n\noutline-width\tinf\n\
             dark-pages\t1\nfile\t5\t2\t3\t4\t1e9\t{p}\n\
             tab\t1\trelative.pdf\ntab\t{p}\ntab\ntab\t0\tnew\t{p}\n"
        );
        let s = parsed(&text);
        assert_eq!(s.settings.paper, Paper::Night);
        assert_eq!(s.settings.outline_width, Settings::default().outline_width);
        assert_eq!(s.files.len(), 1);
        assert_eq!((&s.tabs.files[..], s.tabs.shown), (&[abs("a.pdf")][..], 0));
        let f = s.get(&abs("a.pdf")).unwrap();
        assert_eq!(f.used, 5);
        assert_eq!(f.position.zoom, Some(layout::MAX_ZOOM));
        assert!(matches!(State::parse("dark-pages\t1\n"), Contents::Garbage));
        assert!(matches!(State::parse(""), Contents::Garbage));
        assert!(matches!(State::parse("\0\0\0\0"), Contents::Garbage));
        assert!(matches!(
            State::parse("texpeek-state\t2\nfile\t1\n"),
            Contents::Later
        ));
        assert!(matches!(
            State::parse("texpeek-state\t3\tsomething new\n"),
            Contents::Later
        ));
        assert!(matches!(
            State::parse("texpeek-state 1 more\n"),
            Contents::Parsed(_)
        ));
    }

    #[test]
    fn page_colors_are_remembered_and_older_files_understood() {
        // Each color, and the user's own beside it.
        for paper in Paper::PRESETS.into_iter().chain([Paper::Custom]) {
            let s = State {
                settings: Settings {
                    paper,
                    custom: [12, 34, 56],
                    ..Settings::default()
                },
                ..State::default()
            };
            assert_eq!(parsed(&s.to_text()), s);
        }
        // A file of a version that only knew dark pages.
        let old = |dark: u8| format!("{MAGIC}\t1\ndark-pages\t{dark}\noutline\t1\n");
        assert_eq!(parsed(&old(1)).settings.paper, Paper::Night);
        assert_eq!(parsed(&old(0)).settings.paper, Paper::White);
        assert_eq!(parsed(&old(1)).settings.custom, paper::DEFAULT_CUSTOM);
        // Such a version reads dark pages from what this one writes, for
        // Night and for a dark color of the user's own.
        let text = |paper, custom| {
            State {
                settings: Settings {
                    paper,
                    custom,
                    ..Settings::default()
                },
                ..State::default()
            }
            .to_text()
        };
        assert!(text(Paper::Night, [9, 9, 9]).contains("\ndark-pages\t1\n"));
        assert!(text(Paper::Custom, [9, 9, 9]).contains("\ndark-pages\t1\n"));
        assert!(text(Paper::Green, [9, 9, 9]).contains("\ndark-pages\t0\n"));
        // And where it has since switched dark pages on or off, the color
        // chosen here still counts: its line is the one this version reads.
        let mixed = format!("{MAGIC}\t1\ndark-pages\t1\noutline\t0\npage-color\tgreen\n");
        assert_eq!(parsed(&mixed).settings.paper, Paper::Green);
        // Lines that make no sense change nothing.
        let odd = format!(
            "{MAGIC}\t1\npage-color\tpurple\nday-color\tnight\ncustom-color\t300\t1\t1\ncustom-color\t1\t2\n"
        );
        assert_eq!(parsed(&odd).settings, Settings::default());
    }

    #[test]
    fn what_a_later_version_adds_is_kept() {
        let p = abs("a.pdf");
        let p = p.display();
        let text = format!(
            "{MAGIC}\t1\nnew-setting\tsomething\nfile\t7\t2\t3\t4\tfit\tnew\tfields\t{p}\n\
             bookmark\t{p}\t3\n"
        );
        let s = parsed(&text);
        let f = s.get(&abs("a.pdf")).unwrap();
        assert_eq!((f.used, f.position.at.page), (7, 2));
        let again = s.to_text();
        assert!(again.contains("new-setting\tsomething\n"));
        assert!(again.contains(&format!("\tfit\tnew\tfields\t{p}\n")));
        assert!(again.contains(&format!("bookmark\t{p}\t3\n")));
        assert_eq!(parsed(&again), s);
    }

    #[test]
    fn newer_records_win_and_old_ones_are_forgotten() {
        let mut s = State::default();
        s.insert(file("a.pdf", 1, 100));
        s.insert(file("a.pdf", 2, 50));
        assert_eq!(s.get(&abs("a.pdf")).unwrap().position.at.page, 1);
        s.insert(file("a.pdf", 3, 100));
        assert_eq!(s.get(&abs("a.pdf")).unwrap().position.at.page, 3);
        for i in 0..MAX_FILES as u64 + 5 {
            s.insert(file(&format!("{i}.pdf"), 0, 1000 + i));
        }
        s.prune();
        assert_eq!(s.files.len(), MAX_FILES);
        assert!(s.get(&abs("a.pdf")).is_none());
        assert!(s.get(&abs("4.pdf")).is_none());
        assert!(s.get(&abs("5.pdf")).is_some());
    }

    #[cfg(windows)]
    #[test]
    fn both_forms_of_a_path_are_one_file() {
        let same = |a: &str, b: &str| key(Path::new(a)) == key(Path::new(b));
        assert!(same(r"C:\Work\main.pdf", r"\\?\c:\work\main.pdf"));
        assert!(same(r"\\nas\tex\main.pdf", r"\\?\UNC\nas\tex\main.pdf"));
        assert!(!same(r"C:\work\main.pdf", r"\\?\D:\work\main.pdf"));
    }

    #[test]
    fn paths_are_compared_as_the_file_system_does() {
        let a = abs("Thesis.pdf");
        let b = abs("thesis.pdf");
        assert_eq!(key(&a) == key(&b), cfg!(any(windows, target_os = "macos")));
        let mut dotted = abs("x");
        dotted.pop();
        let dotted = dotted.join(".").join("Thesis.pdf");
        assert_eq!(key(&dotted), key(&a));
        // A path the file cannot hold is not written.
        let mut s = State::default();
        let mut odd = abs("x");
        odd.set_file_name("tab\there.pdf");
        s.insert(File {
            path: odd,
            ..file("x", 0, 1)
        });
        assert_eq!(parsed(&s.to_text()).files.len(), 0);
    }

    /// Linux allows any bytes in a file name.
    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_are_not_unicode_are_told_apart() {
        use std::os::unix::ffi::OsStrExt;
        let key_of = |name: &[u8]| key(&Path::new("/a").join(std::ffi::OsStr::from_bytes(name)));
        assert_ne!(key_of(b"\xD6.pdf"), key_of(b"\xDC.pdf"));
        assert_eq!(key_of(b"\xD6.pdf"), key_of(b"\xD6.pdf"));
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("texpeek-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("sub")
    }

    #[test]
    fn texpeeks_sharing_the_file_keep_each_others_records() {
        let dir = temp_dir("state");
        let (store, settings) = Store::open_in(dir.clone());
        assert_eq!(settings, Settings::default());
        store.remember(file("a.pdf", 1, 100));
        store.flush();
        assert_eq!(page_on_disk(&dir, "a.pdf"), Some(1));

        // Another texpeek writes b, a newer a, and turns on the sidebar.
        let (other, _) = Store::open_in(dir.clone());
        other.remember(file("b.pdf", 4, 300));
        other.remember(file("a.pdf", 7, 200));
        other.set(Setting::Outline(true));
        other.flush();
        // This one remembers an older a, a c, and turns on dark pages.
        store.remember(file("a.pdf", 2, 150));
        store.remember(file("c.pdf", 5, 160));
        store.set(Setting::Paper(Paper::Night));
        store.flush();
        assert_eq!(page_on_disk(&dir, "a.pdf"), Some(7));
        assert_eq!(page_on_disk(&dir, "b.pdf"), Some(4));
        assert_eq!(page_on_disk(&dir, "c.pdf"), Some(5));
        let Contents::Parsed(s) = read(&dir.join(FILE_NAME)) else {
            panic!()
        };
        assert!(s.settings.paper == Paper::Night && s.settings.outline);
        // What the other one wrote is known here now.
        assert_eq!(store.position(&abs("a.pdf")).unwrap().at.page, 7);
        assert_eq!(store.position(&abs("b.pdf")).unwrap().at.page, 4);
        // The other one changes a setting again; this one changes another:
        // each keeps its own.
        other.set(Setting::Outline(false));
        other.flush();
        store.set(Setting::OutlineWidth(300.0));
        store.flush();
        let Contents::Parsed(s) = read(&dir.join(FILE_NAME)) else {
            panic!()
        };
        assert!(s.settings.paper == Paper::Night && !s.settings.outline);
        assert_eq!(s.settings.outline_width, 300.0);
        // Nothing left behind but the file and its lock.
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, [LOCK_NAME, FILE_NAME]);
        drop((store, other));
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    /// The tabs are those of the last texpeek that has some to remember: one
    /// that only notes a position leaves them as they are.
    #[test]
    fn tabs_are_remembered() {
        let dir = temp_dir("tabs");
        let (store, settings) = Store::open_in(dir.clone());
        assert!(settings.restore);
        assert_eq!(store.tabs_before(), &Tabs::default());
        let tabs = Tabs {
            files: vec![abs("b.pdf"), abs("论文 1.pdf"), abs("a.pdf")],
            shown: 1,
        };
        store.set_tabs(tabs.clone());
        store.remember(file("a.pdf", 1, 100));
        store.remember(file("b.pdf", 1, 300));
        store.remember(file("c.pdf", 1, 200));
        store.flush();
        let (other, _) = Store::open_in(dir.clone());
        assert_eq!(other.tabs_before(), &tabs);
        assert_eq!(other.recent(2), [abs("b.pdf"), abs("c.pdf")]);
        other.set(Setting::Restore(false));
        other.flush();
        let (third, settings) = Store::open_in(dir.clone());
        assert_eq!(third.tabs_before(), &tabs);
        assert!(!settings.restore);
        third.set_tabs(Tabs::default());
        third.flush();
        let (last, _) = Store::open_in(dir.clone());
        assert_eq!(last.tabs_before(), &Tabs::default());
        drop((store, other, third, last));
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn positions_another_texpeek_wrote_are_learned() {
        let dir = temp_dir("refresh");
        let (store, _) = Store::open_in(dir.clone());
        let (other, _) = Store::open_in(dir.clone());
        other.remember(file("a.pdf", 9, now()));
        other.flush();
        assert_eq!(store.position(&abs("a.pdf")), None);
        store.refresh();
        assert_eq!(store.position(&abs("a.pdf")).unwrap().at.page, 9);
        drop((store, other));
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn one_texpeek_at_a_time_writes() {
        let dir = temp_dir("lock");
        std::fs::create_dir_all(&dir).unwrap();
        let held = lock(&dir.join(LOCK_NAME)).unwrap();
        let start = Instant::now();
        let e = lock(&dir.join(LOCK_NAME)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::WouldBlock);
        assert!(start.elapsed() >= LOCK_WAIT);
        // Writing waits for it, then tries again later.
        let (store, _) = Store::open_in(dir.clone());
        store.remember(file("a.pdf", 1, 100));
        store.flush();
        assert_eq!(page_on_disk(&dir, "a.pdf"), None);
        drop(held);
        store.flush();
        assert_eq!(page_on_disk(&dir, "a.pdf"), Some(1));
        drop(store);
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn what_a_later_version_adds_to_a_record_is_kept_when_it_moves() {
        let dir = temp_dir("other");
        std::fs::create_dir_all(&dir).unwrap();
        let p = abs("a.pdf");
        let p = p.display();
        let text = format!("{MAGIC}\t1\nfile\t7\t2\t3\t4\tfit\tnew\tfields\t{p}\n");
        std::fs::write(dir.join(FILE_NAME), text).unwrap();
        // Known from the start.
        let (store, _) = Store::open_in(dir.clone());
        store.remember(file("a.pdf", 5, 100));
        store.flush();
        let written = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        assert!(written.contains("file\t100\t5\t"), "{written}");
        assert!(
            written.contains(&format!("\tnew\tfields\t{p}\n")),
            "{written}"
        );
        drop(store);
        // Written by another texpeek meanwhile.
        let (store, _) = Store::open_in(dir.clone());
        let text = format!("{MAGIC}\t1\nfile\t7\t2\t3\t4\tfit\tmore\t{p}\n");
        std::fs::write(dir.join(FILE_NAME), text).unwrap();
        store.remember(file("a.pdf", 6, 200));
        store.flush();
        let written = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        assert!(written.contains("file\t200\t6\t"), "{written}");
        assert!(written.contains(&format!("\tmore\t{p}\n")), "{written}");
        drop(store);
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_record_from_the_future_gives_way_to_newer_ones() {
        let dir = temp_dir("future");
        let (writer, _) = Store::open_in(dir.clone());
        writer.remember(file("a.pdf", 40, now() + 3600));
        writer.flush();
        drop(writer);
        // Both start knowing the record from the future.
        let (p1, _) = Store::open_in(dir.clone());
        let (p2, _) = Store::open_in(dir.clone());
        assert_eq!(p1.position(&abs("a.pdf")).unwrap().at.page, 40);
        p2.remember(file("a.pdf", 80, now()));
        p2.flush();
        assert_eq!(page_on_disk(&dir, "a.pdf"), Some(80));
        p1.refresh();
        assert_eq!(p1.position(&abs("a.pdf")).unwrap().at.page, 80);
        drop((p1, p2));
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_clock_set_back_does_not_freeze_a_record() {
        let dir = temp_dir("clock");
        let (store, _) = Store::open_in(dir.clone());
        let later = now() + 3600;
        store.remember(file("a.pdf", 40, later));
        store.flush();
        // The clock is set back an hour.
        store.remember(file("a.pdf", 80, later - 3600));
        store.flush();
        assert_eq!(page_on_disk(&dir, "a.pdf"), Some(80));
        assert_eq!(store.position(&abs("a.pdf")).unwrap().at.page, 80);
        drop(store);
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn files_that_are_not_ours_to_write_are_left_alone() {
        // A later version's file is never written.
        let dir = temp_dir("later");
        std::fs::create_dir_all(&dir).unwrap();
        let later = format!("{MAGIC}\t2\nsomething\tnew\n");
        std::fs::write(dir.join(FILE_NAME), &later).unwrap();
        let (store, settings) = Store::open_in(dir.clone());
        assert_eq!(settings, Settings::default());
        store.remember(file("a.pdf", 1, 100));
        store.set(Setting::Paper(Paper::Green));
        store.flush();
        assert_eq!(std::fs::read_to_string(dir.join(FILE_NAME)).unwrap(), later);
        // It is still remembered while this texpeek runs.
        assert_eq!(store.position(&abs("a.pdf")).unwrap().at.page, 1);
        drop(store);
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();

        // Garbage is put aside, not lost; what a cut off write left behind
        // is removed.
        let dir = temp_dir("garbage");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME), b"\0\0\0\0").unwrap();
        std::fs::write(dir.join(format!("{FILE_NAME}.99999.tmp")), b"half").unwrap();
        let (store, _) = Store::open_in(dir.clone());
        store.remember(file("a.pdf", 3, 100));
        store.flush();
        assert_eq!(page_on_disk(&dir, "a.pdf"), Some(3));
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names.len(), 3, "{names:?}");
        assert_eq!(names[0], LOCK_NAME);
        assert_eq!(names[1], FILE_NAME);
        assert!(names[2].starts_with(&format!("{FILE_NAME}.")) && names[2].ends_with(".bad"));
        assert_eq!(std::fs::read(dir.join(&names[2])).unwrap(), b"\0\0\0\0");
        drop(store);
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }
}
