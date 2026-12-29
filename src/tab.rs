//! A document and how it is shown: toolbar, continuous page view, input
//! handling.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{
    Color32, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Stroke, Vec2, ViewportId, pos2, vec2,
};

use crate::app::{Action, Shared};
use crate::cache::TileCache;
use crate::chrome::{self, Chrome, Icon, IconButton, MENU_WIDTH, menu_item};
use crate::editor::Editor;
use crate::find::{self, Found};
use crate::home::Home;
use crate::layout::{self, Layout, PageSize};
use crate::mention::{self, Mention};
use crate::outline;
use crate::paper::Look;
use crate::platform;
use crate::recent;
use crate::refer;
use crate::render::{DocInfo, Reply, Request, Worker};
use crate::state;
use crate::synctex::{self, PageTransform, Query};
use crate::text::{self, Link, LinkTo, PageContent, Selection};
use crate::tiles::{self, PxRect, TileKey};
use crate::words::{Trouble, Words};

pub mod overlay;
mod pins;
mod preview;

use overlay::{OnPage, Over, Overlay};

/// Distance scrolled by one arrow-key press, in logical pixels.
const LINE_SCROLL: f32 = 48.0;
/// At most this many tiles are requested at once.
const MAX_WANTED: usize = 160;
/// How long a forward search result stays highlighted, then fades out.
const HIGHLIGHT_HOLD: Duration = Duration::from_millis(1500);
const HIGHLIGHT_FADE: Duration = Duration::from_millis(600);
/// How long a search result for a page the PDF does not have waits for the
/// rebuilt PDF before it is reported.
const MISMATCH_WAIT: Duration = Duration::from_secs(2);
/// A rebuilt document that comes in this soon after a forward search that
/// has shown nothing yet is searched again: the search can be asked for before
/// the new PDF is loaded, and the page may not be in the old one.
const FORWARD_REPEAT: Duration = Duration::from_secs(5);
/// How long a file takes to open before it is said that it is being loaded.
const LOADING_SHOWN: Duration = Duration::from_millis(250);
/// How long an error about something outside texpeek is shown.
const ERROR_SHOWN: Duration = Duration::from_secs(10);
/// How long a dark color is given to be drawn before the next one chosen
/// takes its place. That is longer than it takes: the pages stay as they are
/// until then, and would not change at all while a color is dragged about if
/// each began anew.
const LOOK_WAIT: Duration = Duration::from_secs(2);
/// How often the reading position is noted, to be remembered, while the
/// view is moving.
const NOTE_EVERY: Duration = Duration::from_secs(1);
/// In the window with no document: how high a row of the list of files is
/// and what is above the first, how far it is from what is above it, and how
/// many there are at most.
const RECENT_ROW: f32 = 30.0;
const RECENT_HEAD: f32 = 26.0;
const RECENT_GAP: f32 = 18.0;
const RECENT_SHOWN: usize = 8;
/// How long the view rests before its new position is noted.
const NOTE_REST: Duration = Duration::from_millis(100);
/// Room left above an outline entry's or a link's place when going to it,
/// in logical pixels: its heading starts right there.
const OUTLINE_ROOM: f32 = 12.0;
/// How many places are remembered to go back to.
const HISTORY: usize = 100;
/// The room the search bar takes at the top of the page view.
const FIND_ROOM: f32 = 52.0;
/// The text of at most this many pages is kept.
const MAX_PAGE_TEXTS: usize = 200;
/// A second click this soon after one that followed a link in the document was
/// meant for that link, as a double click. Clicks further apart go on from
/// there, as with the arrow for the next slide, which stays under the pointer.
const AFTER_LINK: Duration = Duration::from_millis(300);
/// How long after it a click may still count.
const EARLY: Duration = Duration::from_secs(3);
/// How long a double click waits to know whether it was on a link. It rarely
/// is, and a picture of very many points can keep the answer for seconds.
const DOUBLE_WAITS: Duration = Duration::from_millis(500);
/// The heights of the toolbar and of the strip that reports an error.
const TOOLBAR: f32 = 41.0;
const ERROR_BAR: f32 = 31.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ZoomMode {
    FitWidth,
    Fixed(f32),
}

pub struct Doc {
    id: u64,
    pub path: PathBuf,
    /// The title it gives itself.
    title: Option<String>,
    sizes: Vec<PageSize>,
    /// How SyncTeX positions map onto each page.
    sync: Vec<PageTransform>,
    /// Where these begin in the coordinates of the PDF.
    corners: Vec<(f32, f32)>,
    outline: Vec<outline::Entry>,
}

impl Doc {
    pub fn new(id: u64, path: PathBuf, info: DocInfo) -> Doc {
        Doc {
            id,
            path,
            title: info.title,
            sizes: info.page_sizes,
            sync: info.sync,
            corners: info.corners,
            outline: info.outline,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ErrorKind {
    /// A successful reload clears it.
    Reload,
    /// From a search or the editor: one that works clears it.
    Sync,
    /// Something outside texpeek that did not open, as a web page. It goes
    /// away by itself.
    Outside,
}

struct OpenError {
    /// File name and reason, for the toolbar.
    summary: String,
    /// Full path and reason, shown on hover.
    detail: String,
    kind: ErrorKind,
    /// When it goes away.
    until: Option<Instant>,
}

/// The boxes a forward search found, highlighted for a moment.
struct Highlight {
    page: usize,
    /// In points from the top left corner of the page.
    rects: Vec<Rect>,
    /// When the boxes were scrolled into view. Until then they stay: the
    /// tab may be in the background, or the window minimized.
    since: Option<Instant>,
}

impl Highlight {
    /// Opacity now, or None once faded out.
    fn alpha(&self, now: Instant) -> Option<f32> {
        let Some(since) = self.since else {
            return Some(1.0);
        };
        let t = now.saturating_duration_since(since);
        if t <= HIGHLIGHT_HOLD {
            return Some(1.0);
        }
        let fade = (t - HIGHLIGHT_HOLD).as_secs_f32() / HIGHLIGHT_FADE.as_secs_f32();
        (fade < 1.0).then_some(1.0 - fade)
    }
}

/// The picture of the pages that was on screen when a rebuilt document came
/// in, or another look was chosen. It stays, whole, until all that is in
/// view is rendered anew; that takes its place in one frame.
struct Held {
    doc: u64,
    sizes: Vec<PageSize>,
    lay: Layout,
    look: Look,
    zoom_mode: ZoomMode,
    /// The width of the view that `lay` is for.
    width: f32,
    /// The scroll offset in it, when that of the new pages was `from`, that
    /// of their first frame: the picture moves along with them.
    scroll: Vec2,
    from: Option<Vec2>,
    since: Instant,
    /// The tiles missing in it for good.
    broken: HashSet<TileKey>,
    /// What was marked on pages of a document that is not there any more.
    marks: Option<HeldMarks>,
}

struct HeldMarks {
    found: Option<Found>,
    selection: Option<(Selection, HashMap<usize, Arc<PageContent>>)>,
}

/// The search bar and what it found.
#[derive(Default)]
struct Find {
    open: bool,
    /// What is in the box.
    text: String,
    /// An input method is at work there: some of it is not a word yet, but the
    /// keys pressed for one.
    composing: bool,
    /// The search asked for: its number, the document and the words.
    asked: Option<(u64, u64, String)>,
    found: Found,
    /// Where the reader was when the search began, or the match last gone
    /// to: the page and the points down it. The first match from there on
    /// becomes the current one.
    origin: (usize, f32),
    /// How far right on the page that match is: a match in the same place
    /// is the one, not one before it in reading order.
    origin_x: Option<f32>,
    /// Give the box the keyboard on the next frame, its text selected.
    focus: bool,
    /// The search was repeated for a rebuilt document, or the bar opened
    /// with the words last searched for: the view stays where it is.
    quiet: bool,
    /// The current match was chosen without showing it: the next step goes
    /// to it, if it is not in view.
    unseen: bool,
    /// How many matches to go on, or back if negative, once the pages they
    /// are on have been searched.
    steps: i32,
    /// The next match was asked for since the search began: before any is
    /// known, that is the first one.
    awaited: bool,
    /// A match was scrolled to: note the scroll offset of the next frame.
    landed: bool,
    /// The scroll offset when the search began or last showed a match. The
    /// reader having moved on, a search for other words begins in view.
    view: Option<Vec2>,
}

impl Find {
    /// Notes whether an input method is at work in the box.
    fn compose(&mut self, edit: &egui::Response) {
        use egui::{Event, ImeEvent};
        edit.ctx.input(|i| {
            for event in &i.events {
                match event {
                    Event::Ime(ImeEvent::Preedit { text, .. }) => self.composing = !text.is_empty(),
                    Event::Ime(ImeEvent::Commit(_)) | Event::WindowFocused(false) => {
                        self.composing = false;
                    }
                    _ => {}
                }
            }
        });
        // What it leaves there are words then.
        self.composing &= edit.has_focus();
    }

    /// The next search starts from the current match, if there is one.
    fn start_at_match(&mut self) {
        if let Some(m) = self.found.current()
            && let Some(r) = self.found.rects(m).first()
        {
            self.origin = (m.0, r.top());
            self.origin_x = Some(r.left());
        }
    }
}

/// The places left by following a link or an outline entry, to go back to.
#[derive(Default)]
struct History {
    back: Vec<layout::Anchor>,
    forward: Vec<layout::Anchor>,
}

impl History {
    fn clear(&mut self) {
        self.back.clear();
        self.forward.clear();
    }
}

/// A link of the document shown: the page it is on and its number there.
type LinkId = (usize, usize);

/// What there is a card for, of the document shown.
#[derive(Clone, Debug, PartialEq)]
enum Source {
    Link(LinkId),
    /// A number in the text of a page that is that of something else.
    Mention(usize, Mention),
}

/// What the pointer rests on, and since when it does with the pages scrolled
/// to where they are.
struct Hover {
    on: Source,
    scroll: Vec2,
    since: Instant,
}

/// A forward search asked for, remembered to repeat it on a rebuild.
pub struct ForwardAsked {
    pub at: Instant,
    pub tex: PathBuf,
    pub line: u32,
    /// The result was shown: the search is not repeated then.
    pub shown: bool,
}

/// What a click was on. It tells what a second click at the same place is for,
/// soon enough after it to be a double click.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Clicked {
    /// The pages, but no link: the second asks for the source.
    Page,
    /// A link in the document, followed at this time.
    Link(Instant),
    /// Something else, such as a menu that closed with it, or a web address:
    /// the second was meant for that too, not for the pages below.
    Elsewhere,
    /// Nothing that a second is for: it was the second itself, or of another
    /// button. The next one starts anew.
    Done,
}

impl Clicked {
    fn on(link: &LinkTo, time: Instant) -> Clicked {
        match link {
            LinkTo::Place(_) => Clicked::Link(time),
            LinkTo::Uri(_) => Clicked::Elsewhere,
        }
    }
}

/// Where the page was double-clicked last: for the word there, if the PDF
/// has no source to go to.
struct Word {
    page: usize,
    /// Points from the top left corner of the page.
    at: Pos2,
    /// It is known that there is no source.
    wanted: bool,
}

/// A click on a page whose links are not known yet.
struct Early {
    page: usize,
    /// Points from the top left corner of the page.
    at: Pos2,
    scroll: Vec2,
    time: Instant,
    /// It was the second of two.
    second: bool,
}

/// A document and how it is shown.
pub struct Tab {
    /// Stays the same wherever the tab is moved to.
    pub id: u64,
    /// The file it is for, which stays the same too. `None` is the view
    /// texpeek starts with, there only while no file is open.
    pub path: Option<PathBuf>,
    /// What the tab is called: the file name, and the folder if another tab
    /// has a file of that name.
    pub label: String,
    /// The higher, the later it was last brought to the front.
    pub shown_at: u64,
    /// The window it is in, which its worker wakes.
    home: Home,
    worker: Worker,
    pub doc: Option<Doc>,
    /// Versions of `doc` shown before it was reloaded, oldest first: their
    /// tiles stand in for the new version's until those are rendered. One,
    /// or two while pages switch between light and dark.
    prev: Vec<Doc>,
    /// Reading position to restore once the reloaded document is laid out.
    reload_anchor: Option<layout::Anchor>,
    /// The latest open request, until the render thread answers it.
    pub loading: Option<u64>,
    /// Why the file could not be opened, if there is nothing to show.
    failed: Option<String>,
    /// When it was asked to be opened, and whether it has been drawn since.
    opened_at: Instant,
    drawn_once: bool,
    error: Option<OpenError>,
    /// A forward search result for the document being opened.
    pending_forward: Option<synctex::Forward>,
    pub last_forward: Option<ForwardAsked>,
    /// The editor that asked for the document last.
    pub editor: Editor,
    highlight: Option<Highlight>,
    /// Page and rectangle (in points) to scroll into view.
    scroll_to: Option<(usize, Rect)>,
    /// A search result for a page beyond the PDF's last: when to report it
    /// if no rebuilt PDF comes, and the error.
    mismatch: Option<(Instant, String)>,
    zoom_mode: ZoomMode,
    /// Layout of the last drawn frame.
    layout: Option<Layout>,
    /// Scroll offset and viewport size of the last drawn frame.
    scroll: Vec2,
    viewport: Vec2,
    /// Where the view of the pages is in the window.
    view: Rect,
    /// Scroll offset to apply when the page view is next shown.
    pending_scroll: Option<Vec2>,
    /// Point in the viewport that stays fixed through the next zoom change.
    zoom_focus: Option<Vec2>,
    page_text: String,
    last_want: Vec<TileKey>,
    received: Vec<TileKey>,
    /// How the pages are drawn. It follows the color chosen, one that has
    /// to be rendered after the other (see [`Tab::update_look`]).
    pages_look: Look,
    /// The look the pages had before, and since when they are being
    /// switched from it: until they are drawn, its tiles stand in.
    leaving: Option<(Look, Instant)>,
    /// What is on screen in place of pages that are not rendered yet.
    held: Option<Held>,
    /// Tiles of `doc` that cannot be rendered.
    broken: HashSet<TileKey>,
    /// The position last handed to `store`, and when it was looked at.
    noted: Option<(PathBuf, state::Position)>,
    /// The position last seen, and since when it is that.
    seen: Option<(state::Position, Instant)>,
    noted_at: Instant,
    sidebar: outline::Sidebar,
    /// The outline entry last clicked, and the scroll offset it led to:
    /// it stays highlighted until the view moves.
    picked: Option<(usize, Option<Vec2>)>,
    /// Some annotations are left out of the pages: see [`Tab::hide`].
    hides: bool,
    /// The page whose right column was gone to, for as long as it is read.
    right_on: Option<usize>,
    /// The links and the text of pages of `doc`, as far as they are known,
    /// and the pages they were asked for.
    links: HashMap<usize, Vec<Link>>,
    pages: HashMap<usize, Arc<PageContent>>,
    pages_asked: HashSet<usize>,
    /// What the pages of the document are called, if that was asked for: its
    /// number, and the answer.
    labels: Option<(u64, Vec<String>)>,
    /// How many pictures of parts of pages were asked for, and those that
    /// have come: see [`Tab::ask_picture`].
    pictures_asked: u64,
    pub pictures: Vec<(u64, Option<egui::ColorImage>)>,
    selection: Option<Selection>,
    /// The selection is being dragged out.
    selecting: bool,
    /// The drag has been away from the edges of the view: at an edge, it
    /// moves the pages now.
    drag_scrolls: bool,
    /// The selection is to be copied once the text of its pages is known.
    copy_pending: bool,
    find: Find,
    /// Page and rectangle (in points) of a match to scroll into view.
    reveal: Option<(usize, Rect)>,
    history: History,
    hover: Option<Hover>,
    preview: Option<preview::Preview>,
    /// What the pointer was on when its card was closed.
    quiet: Option<Source>,
    /// Whether the pointer was on a card in the last frame.
    was_on_card: bool,
    /// The cards that stay.
    pins: Vec<pins::Pin>,
    /// The mouse was for the program that shows the pages, not for them: see
    /// [`Tab::ask_overlay`].
    is_taken: bool,
    /// What the last click was on.
    clicked: Clicked,
    /// The last click, until it is known whether it was on a link.
    early: Option<Early>,
    word: Option<Word>,
    /// How often the source was asked for.
    #[cfg(test)]
    pub sources_asked: usize,
    /// How many web addresses were opened.
    #[cfg(test)]
    pub addresses_opened: usize,
    /// Source of numbers for searches and previews.
    next_id: u64,
}

impl Tab {
    pub fn new(sh: &Shared) -> Tab {
        let home = Home::new(sh.ctx.clone(), sh.window, sh.asleep.clone());
        let worker = Worker::spawn(home.clone(), sh.ids.clone());
        Tab {
            id: worker.new_doc_id(),
            path: None,
            label: String::new(),
            shown_at: 0,
            home,
            worker,
            doc: None,
            prev: Vec::new(),
            reload_anchor: None,
            loading: None,
            failed: None,
            opened_at: Instant::now(),
            drawn_once: false,
            error: None,
            pending_forward: None,
            last_forward: None,
            editor: Editor::default(),
            highlight: None,
            scroll_to: None,
            mismatch: None,
            zoom_mode: ZoomMode::FitWidth,
            layout: None,
            scroll: Vec2::ZERO,
            viewport: Vec2::ZERO,
            view: Rect::NOTHING,
            pending_scroll: None,
            zoom_focus: None,
            page_text: String::new(),
            last_want: Vec::new(),
            received: Vec::new(),
            pages_look: sh.look(),
            leaving: None,
            held: None,
            broken: HashSet::new(),
            noted: None,
            seen: None,
            noted_at: Instant::now(),
            sidebar: outline::Sidebar::default(),
            picked: None,
            hides: false,
            right_on: None,
            links: HashMap::new(),
            pages: HashMap::new(),
            pages_asked: HashSet::new(),
            labels: None,
            pictures_asked: 0,
            pictures: Vec::new(),
            selection: None,
            selecting: false,
            drag_scrolls: false,
            copy_pending: false,
            find: Find::default(),
            reveal: None,
            history: History::default(),
            hover: None,
            preview: None,
            quiet: None,
            was_on_card: false,
            pins: Vec::new(),
            is_taken: false,
            clicked: Clicked::Elsewhere,
            early: None,
            word: None,
            #[cfg(test)]
            sources_asked: 0,
            #[cfg(test)]
            addresses_opened: 0,
            next_id: 1,
        }
    }

    /// The numbers of the document and of the versions of it before that
    /// are still used.
    pub fn docs(&self) -> impl Iterator<Item = u64> {
        let versions = self.doc.iter().chain(&self.prev).map(|d| d.id);
        versions.chain(self.docs_of_pins())
    }

    /// The tab is in another window from now on: the one `sh` is about.
    pub fn move_to_window(&mut self, sh: &Shared) {
        self.home.move_to(sh.window, sh.asleep.clone());
        self.show_pins_anew();
    }

    /// The window the tab is in is not there yet, or not for long.
    pub fn without_window(&self) {
        self.home.move_to(ViewportId::ROOT, Default::default());
    }

    /// Does what the time has come for, in a tab shown or not.
    pub fn tick(&mut self, sh: &mut Shared) {
        let ctx = &sh.ctx.clone();
        let now = Instant::now();
        // A click that waits for the links counts unless the reader has gone
        // on since. Here, as the keys are not taken yet.
        let goes_on = ctx.input_for(sh.window, |i| {
            use egui::Event::{Key, Text};
            let key = |e: &egui::Event| matches!(e, Key { pressed: true, .. } | Text(_));
            i.pointer.any_pressed() || i.events.iter().any(key)
        });
        self.early.take_if(|e| goes_on && !e.second);
        if let Some(until) = self.error.as_ref().and_then(|e| e.until) {
            if until <= now {
                self.error = None;
            } else {
                sh.repaint_after(until - now);
            }
        }
        if let Some(h) = &self.highlight {
            match (h.alpha(now), h.since) {
                (None, _) => self.highlight = None,
                // Shown: wait for the fade, then draw each step of it.
                (Some(_), Some(since)) => {
                    let fade = since + HIGHLIGHT_HOLD;
                    sh.repaint_after(
                        fade.saturating_duration_since(now)
                            .max(Duration::from_millis(16)),
                    );
                }
                // Drawn with the next frame.
                (Some(_), None) => {}
            }
        }
        if let Some((when, _)) = &self.mismatch {
            if *when <= now {
                if let Some((_, e)) = self.mismatch.take() {
                    self.sync_error(sh, &e);
                }
            } else {
                sh.repaint_after(*when - now);
            }
        }
    }

    /// The toolbar, and below it the document, with what another program has
    /// on its pages.
    pub fn ui(
        &mut self,
        sh: &mut Shared,
        ui: &mut egui::Ui,
        chrome: &Chrome,
        overlay: Option<&mut dyn Overlay>,
    ) {
        let ctx = &sh.ctx.clone();
        egui::Panel::top(("texpeek", "toolbar"))
            .exact_size(TOOLBAR)
            .frame(
                egui::Frame::NONE
                    .fill(chrome.bar)
                    .inner_margin(egui::Margin::symmetric(8, 0)),
            )
            .show(ui, |ui| self.toolbar(sh, ui, chrome));
        if let Some(error) = self.error.take() {
            let (fill, line, _) = chrome.error();
            egui::Panel::top(("texpeek", "error"))
                .exact_size(ERROR_BAR)
                .show_separator_line(false)
                .frame(
                    egui::Frame::NONE
                        .fill(fill)
                        .inner_margin(egui::Margin::symmetric(14, 0)),
                )
                .show(ui, |ui| {
                    let rect = ui.max_rect().expand2(vec2(14.0, 0.0));
                    ui.painter()
                        .hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, line));
                    self.error_bar(ui, chrome, &error);
                });
            self.error = Some(error);
        }
        if sh.has_sidebar && sh.settings.outline && self.doc.is_some() {
            let shown = egui::Panel::left(("texpeek", "outline"))
                .resizable(true)
                .default_size(sh.settings.outline_width)
                .size_range(120.0..=800.0)
                .frame(
                    egui::Frame::NONE
                        .fill(chrome.side)
                        .inner_margin(egui::Margin::symmetric(6, 0)),
                )
                .show(ui, |ui| self.outline_ui(ui, chrome, sh.words, true));
            // Only a width the user dragged the panel to is remembered, not
            // one it has for another reason, as in a window too narrow.
            let width = shown.response.rect.width();
            let dragged = ctx.input(|i| i.pointer.any_down() || i.pointer.any_released());
            if dragged && (width - sh.settings.outline_width).abs() >= 1.0 {
                sh.settings.outline_width = width;
                sh.store.set(state::Setting::OutlineWidth(width));
            }
        }
        self.update_look(sh);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| self.document_view(sh, ui, chrome, overlay));
    }

    /// Whether this is the tab of `path`.
    pub fn is_for(&self, path: &Path) -> bool {
        self.path.as_ref().is_some_and(|p| same_file(p, path))
    }

    /// Whether there is something to show: the document, or that it could
    /// not be opened.
    pub fn is_ready(&self) -> bool {
        self.doc.is_some() || self.failed.is_some()
    }

    /// Why the file could not be opened, if there is nothing to show.
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// The title that the document gives itself.
    pub fn title(&self) -> Option<&str> {
        self.doc.as_ref()?.title.as_deref()
    }

    /// How many pages it has.
    pub fn pages(&self) -> usize {
        self.doc.as_ref().map_or(0, |d| d.sizes.len())
    }

    /// Whether tiles were missing in the last frame.
    #[cfg(test)]
    pub fn waits(&self) -> bool {
        !self.last_want.is_empty()
    }

    /// Whether the pages on screen are not those of the document yet.
    #[cfg(test)]
    pub fn holds(&self) -> bool {
        self.held.is_some()
    }

    /// Takes the tiles asked for to be broken.
    #[cfg(test)]
    pub fn break_tiles(&mut self) {
        self.broken.extend(&self.last_want);
    }

    #[cfg(test)]
    pub fn outline_titles(&self) -> Vec<&str> {
        let entries = self.doc.as_ref().map(|d| &d.outline[..]);
        let titles = entries.into_iter().flatten().map(|e| &*e.title);
        titles.collect()
    }

    /// The scroll offset.
    #[cfg(test)]
    pub fn place(&self) -> Vec2 {
        self.scroll
    }

    #[cfg(test)]
    pub fn show_error(&mut self, sh: &mut Shared) {
        self.report(sh, ErrorKind::Outside, "an error".into(), None);
    }

    /// Whether the result of a forward search is marked.
    #[cfg(test)]
    pub fn is_marked(&self) -> bool {
        self.marked_at().is_some()
    }

    /// How far below the top of the view that is.
    #[cfg(test)]
    pub fn marked_at(&self) -> Option<f32> {
        let (mark, lay) = (self.highlight.as_ref()?, self.layout.as_ref()?);
        let top = mark.rects.iter().map(|r| r.top()).fold(f32::MAX, f32::min);
        Some(lay.pages[mark.page].y + top * lay.zoom - self.scroll.y)
    }

    /// The card of a link that is open, on screen.
    #[cfg(test)]
    pub fn card_shown(&self) -> Option<Rect> {
        self.preview.as_ref().and_then(preview::Preview::rect)
    }

    /// The page in it.
    #[cfg(test)]
    pub fn card_page(&self) -> Option<usize> {
        self.preview.as_ref().and_then(preview::Preview::page)
    }

    #[cfg(test)]
    pub fn pins(&self) -> &[pins::Pin] {
        &self.pins
    }

    /// How far the page in it is scrolled.
    #[cfg(test)]
    pub fn card_offset(&self) -> Option<Vec2> {
        self.preview.as_ref().map(|p| p.offset)
    }

    #[cfg(test)]
    pub fn has_selection(&self) -> bool {
        self.selection.is_some()
    }

    /// Whether an error is reported.
    #[cfg(test)]
    pub fn has_error(&self) -> bool {
        self.error.is_some()
    }

    /// Where on page `page` the first match of `words` is, from the corner
    /// of the view on.
    #[cfg(test)]
    pub fn words_at(&self, page: usize, words: &str) -> Option<Vec2> {
        let found = text::find(&self.pages.get(&page)?.lines, words, 1);
        let at = found.first()?.first()?.center();
        let lay = self.layout.as_ref()?;
        let corner = vec2(lay.pages[page].x, lay.pages[page].y) - self.scroll;
        Some(corner + at.to_vec2() * lay.zoom)
    }

    /// The text selected.
    #[cfg(test)]
    pub fn selected_text(&self) -> Option<String> {
        self.selection?.text(&self.pages)
    }

    /// The box around them, in points on the page.
    #[cfg(test)]
    pub fn rect_of(&self, page: usize, words: &str) -> Option<Rect> {
        let found = text::find(&self.pages.get(&page)?.lines, words, 1);
        found.first()?.first().copied()
    }

    /// Where the last letter of them is.
    #[cfg(test)]
    pub fn end_of_words(&self, page: usize, words: &str) -> Option<Vec2> {
        let found = text::find(&self.pages.get(&page)?.lines, words, 1);
        let at = found.first()?.last()?.right_center() - vec2(2.0, 0.0);
        let lay = self.layout.as_ref()?;
        let corner = vec2(lay.pages[page].x, lay.pages[page].y) - self.scroll;
        Some(corner + at.to_vec2() * lay.zoom)
    }

    /// Takes away the text of a page, as if it had not come yet.
    #[cfg(test)]
    pub fn take_page(&mut self, page: usize) {
        self.pages.remove(&page).unwrap();
        self.pages_asked.remove(&page);
    }

    /// The end of the selection that moves.
    #[cfg(test)]
    pub fn selected_to(&self) -> Option<(usize, crate::text::Cursor)> {
        self.selection.map(|s| s.focus)
    }

    #[cfg(test)]
    pub fn view_size(&self) -> Vec2 {
        self.viewport
    }

    #[cfg(test)]
    pub fn finds(&self) -> bool {
        self.find.open
    }

    /// Whether the search has been through the whole document.
    #[cfg(test)]
    pub fn has_searched(&self) -> bool {
        self.find.found.done
    }

    /// The words that were last searched for.
    #[cfg(test)]
    pub fn searched_for(&self) -> &str {
        self.find.asked.as_ref().map_or("", |(_, _, text)| text)
    }

    /// Where on page `page` the link to the place or address `name` is, from
    /// the corner of the view on.
    #[cfg(test)]
    pub fn link_to(&self, page: usize, name: &str) -> Option<Vec2> {
        let links = self.links.get(&page)?;
        let leads = |to: &LinkTo| matches!(to, LinkTo::Uri(uri) if uri == name);
        let link = links.iter().find(|l| l.name == name || leads(&l.to))?;
        let lay = self.layout.as_ref()?;
        let corner = vec2(lay.pages[page].x, lay.pages[page].y) - self.scroll;
        Some(corner + link.rect.center().to_vec2() * lay.zoom)
    }

    /// Takes away the links of a page, as if they had not come yet.
    #[cfg(test)]
    pub fn take_links(&mut self, page: usize) -> Vec<Link> {
        self.links.remove(&page).unwrap()
    }

    #[cfg(test)]
    pub fn give_links(&mut self, page: usize, links: Vec<Link>) {
        self.links.insert(page, links);
    }

    /// Whether the last click is dealt with.
    #[cfg(test)]
    pub fn has_decided(&self) -> bool {
        self.early.is_none()
    }

    #[cfg(test)]
    pub fn asks_for(&self, page: usize) -> bool {
        self.pages_asked.contains(&page)
    }

    #[cfg(test)]
    pub fn knows_page(&self, page: usize) -> bool {
        self.pages.contains_key(&page)
    }

    /// The zoom, or `None` while pages are as wide as the view.
    #[cfg(test)]
    pub fn fixed_zoom(&self) -> Option<f32> {
        match self.zoom_mode {
            ZoomMode::Fixed(zoom) => Some(zoom),
            ZoomMode::FitWidth => None,
        }
    }

    /// Another tab is shown from now on.
    pub fn leave(&mut self, sh: &mut Shared) {
        self.note_position(sh, true);
        // Nothing more is to be rendered. What is missing is asked for
        // again when the tab is back.
        if let Some(doc) = &self.doc {
            self.worker.send(Request::Want {
                doc: doc.id,
                keys: Vec::new(),
                received: std::mem::take(&mut self.received),
            });
        }
        self.last_want.clear();
        // The mouse button is let go of in the other tab.
        self.selecting = false;
        self.drag_scrolls = false;
        self.selection.take_if(|s| s.is_empty());
        self.hover = None;
        self.preview = None;
        self.early = None;
        self.word = None;
        self.zoom_focus = None;
        // The text of a long document that was scrolled through is large.
        if !self.copy_pending {
            let selected = self.selection.map(|s| s.pages());
            let keep = |p: &usize| selected.as_ref().is_some_and(|s| s.contains(p));
            self.links.retain(|p, _| keep(p));
            self.pages.retain(|p, _| keep(p));
            self.pages_asked.retain(keep);
        }
    }

    /// The tab is shown from now on.
    pub fn enter(&mut self, sh: &Shared) {
        // The page color may be another by now. Of this tab nothing is on
        // screen that the old one would have to stay for.
        self.pages_look = sh.look();
        self.leaving = None;
        let same = self.pages_look.rendered_dark();
        self.held.take_if(|h| h.look.rendered_dark() != same);
        self.show_pins_anew();
    }

    /// Asks for the source of a point of the page view (in content
    /// coordinates of layout `lay`), to open it in the editor. The answer can
    /// be that there is none: see [`Tab::select_word`].
    fn inverse_search(&mut self, sh: &mut Shared, lay: &Layout, at: Vec2) {
        let Some(doc) = &self.doc else { return };
        let page = lay.page_at_y(at.y);
        let Some(r) = lay.pages.get(page) else { return };
        let on_page = (r.x..=r.x + r.w).contains(&at.x) && (r.y..=r.y + r.h).contains(&at.y);
        let to_tex = doc.sync.get(page).and_then(|t| t.invert());
        if let (true, Some(t)) = (on_page, to_tex) {
            #[cfg(test)]
            (self.sources_asked += 1);
            let at = pos2((at.x - r.x) / lay.zoom, (at.y - r.y) / lay.zoom);
            self.word = Some(Word {
                page,
                at,
                wanted: false,
            });
            let (x, y) = t.apply(at.x, at.y);
            sh.searcher.send(Query::Inverse {
                pdf: doc.path.clone(),
                page,
                x,
                y,
            });
        }
    }

    /// The PDF has no source to go to: selects the word that was
    /// double-clicked, now or once the text of its page is known.
    pub fn select_word(&mut self) {
        let Some(word) = &mut self.word else { return };
        word.wanted = true;
        let page = word.page;
        let Some(content) = self.pages.get(&page) else {
            return;
        };
        if let Some((from, to)) = content.word_at(word.at) {
            self.selection = Some(Selection {
                anchor: (page, from),
                focus: (page, to),
            });
        }
    }

    /// Clears the error of a search or of the editor: another one worked.
    /// That the document shown failed to reload stays.
    pub fn clear_sync_error(&mut self) {
        if self
            .error
            .as_ref()
            .is_some_and(|e| e.kind != ErrorKind::Reload)
        {
            self.error = None;
        }
    }

    pub fn clear_outside_error(&mut self) {
        self.error.take_if(|e| e.kind == ErrorKind::Outside);
    }

    pub fn sync_error(&mut self, sh: &mut Shared, e: &str) {
        self.report(sh, ErrorKind::Sync, format!("SyncTeX: {e}"), None);
    }

    /// Shows an error about something other than the document itself, unless
    /// the document failed to load: that matters more. `about` is the PDF
    /// it is about, if not this tab's.
    pub fn report(&mut self, sh: &mut Shared, kind: ErrorKind, text: String, about: Option<&Path>) {
        let reload_failed = self
            .error
            .as_ref()
            .is_some_and(|e| e.kind == ErrorKind::Reload);
        // Without a PDF there is no search in it either.
        if reload_failed || (self.failed.is_some() && kind == ErrorKind::Sync) {
            return;
        }
        let Some(pdf) = about.or(self.path.as_deref()) else {
            return;
        };
        let detail = if pdf.as_os_str().is_empty() {
            // Not about a file: a page on the web.
            text.clone()
        } else {
            format!("{text}\n({})", pdf.display())
        };
        self.error = Some(OpenError {
            detail,
            summary: text,
            kind,
            until: (kind == ErrorKind::Outside).then(|| Instant::now() + ERROR_SHOWN),
        });
        self.fonts_for_error(sh);
    }

    fn fonts_for_error(&self, sh: &mut Shared) {
        if let Some(e) = &self.error {
            let ctx = &sh.ctx.clone();
            sh.cjk.ensure_for(ctx, &e.detail);
        }
    }

    /// A forward search was answered.
    pub fn forward_found(&mut self, sh: &mut Shared, result: Result<synctex::Forward, String>) {
        match result {
            // It waits for the document.
            Ok(found) if self.loading.is_some() => self.pending_forward = Some(found),
            Ok(found) => self.show_forward(sh, &found),
            Err(e) => {
                // The older result is not what was asked for last.
                self.pending_forward = None;
                self.sync_error(sh, &e);
            }
        }
    }

    /// Whether the wheel turns the pages when the pointer is at `p`.
    pub fn is_on_pages(&self, p: Pos2) -> bool {
        self.doc.is_some() && self.view.contains(p) && !self.is_on_card(p)
    }

    /// Scrolls to and highlights a forward search result.
    fn show_forward(&mut self, sh: &Shared, found: &synctex::Forward) {
        let Some(doc) = &self.doc else { return };
        let page = found.page;
        if page >= doc.sizes.len() {
            // The SyncTeX file is newer than the PDF shown: the new PDF is
            // likely on its way, and the search is repeated in it. Report
            // the mismatch only if it does not come.
            let e = format!(
                "the SyncTeX file does not match the PDF (page {})",
                page + 1
            );
            self.mismatch = Some((Instant::now() + MISMATCH_WAIT, e));
            sh.repaint_after(MISMATCH_WAIT);
            return;
        }
        let t = doc
            .sync
            .get(page)
            .copied()
            .unwrap_or(PageTransform::IDENTITY);
        let size = doc.sizes[page];
        self.mismatch = None;
        self.clear_sync_error();
        let page_rect = Rect::from_min_size(Pos2::ZERO, vec2(size.w, size.h));
        let rects: Vec<Rect> = found
            .rects
            .iter()
            .map(|r| {
                let (x0, y0, x1, y1) = t.rect(*r);
                Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
            })
            .filter(|r| r.is_finite() && r.intersects(page_rect))
            .map(|r| r.intersect(page_rect))
            .collect();
        let target = rects
            .iter()
            .copied()
            .reduce(|a, b| a.union(b))
            .unwrap_or(Rect::from_min_size(Pos2::ZERO, vec2(size.w, 0.0)));
        self.scroll_to = Some((page, target));
        self.early = None;
        self.highlight = Some(Highlight {
            page,
            rects,
            since: None,
        });
    }

    /// Opens `path`, which this tab is for from now on.
    pub fn open(&mut self, sh: &mut Shared, path: PathBuf) {
        let ctx = &sh.ctx.clone();
        // The title, the folder in it and the hints come from the path.
        sh.cjk.ensure_for(ctx, &path.to_string_lossy());
        let doc = self.worker.new_doc_id();
        self.path = Some(path.clone());
        self.loading = Some(doc);
        self.opened_at = Instant::now();
        self.worker.send(Request::Open { doc, path });
        // Another texpeek may have shown it since this one started.
        sh.store.refresh();
    }

    /// The tab is for `path`, which is only opened once it is shown.
    pub fn put_off(&mut self, sh: &mut Shared, path: PathBuf) {
        let ctx = &sh.ctx.clone();
        sh.cjk.ensure_for(ctx, &path.to_string_lossy());
        self.path = Some(path);
    }

    pub fn is_put_off(&self) -> bool {
        self.path.is_some() && !self.is_ready() && self.loading.is_none()
    }

    /// Whether the file is known not to bring texpeek down: it has been drawn
    /// once, or it was opened by the texpeek before.
    pub fn is_sound(&self) -> bool {
        self.drawn_once || self.failed.is_some() || self.is_put_off()
    }

    /// Opens the file again if it could not be opened. It is opened by
    /// itself once it changes, but not if that was not the reason.
    pub fn retry(&mut self, sh: &mut Shared) {
        if self.doc.is_none()
            && self.loading.is_none()
            && let Some(path) = self.path.clone()
        {
            self.open(sh, path);
        }
    }

    /// Repeats a forward search, now that there is another version.
    fn search_again(&self, sh: &Shared, asked: &ForwardAsked) {
        if let Some(pdf) = &self.path {
            sh.searcher.send(Query::Forward {
                pdf: pdf.clone(),
                tex: asked.tex.clone(),
                line: asked.line,
            });
        }
    }

    pub fn process_replies(&mut self, sh: &mut Shared) {
        let ctx = &sh.ctx.clone();
        while let Some(reply) = self.worker.try_recv() {
            match reply {
                Reply::Opened { doc, path, info } => {
                    // A file that could not be opened may be opened by
                    // itself while it is being opened again: two versions
                    // come then, one after the other.
                    if self.loading == Some(doc) {
                        self.loading = None;
                    }
                    let was_failed = self.failed.take().is_some();
                    // An error of a search in it can come first.
                    self.error.take_if(|e| e.kind == ErrorKind::Reload);
                    self.mismatch = None;
                    // A search result waits for the last version.
                    let pending = match self.loading {
                        None => self.pending_forward.take(),
                        Some(_) => None,
                    };
                    // Remember where the version before was being read.
                    self.note_position(sh, true);
                    self.noted = None;
                    sh.fonts_for(ctx, &info.outline);
                    self.sidebar.set_entries(&info.outline, false);
                    self.picked = None;
                    let restore = sh.store.position(&path);
                    let gone: Vec<u64> = self.docs().filter(|&id| id != doc).collect();
                    sh.cache.forget_docs(&gone);
                    self.doc = Some(Doc::new(doc, path, info));
                    self.forget_pages();
                    self.pins.clear();
                    self.history.clear();
                    self.find.origin = restore
                        .as_ref()
                        .map_or((0, 0.0), |p| (p.at.page, p.at.y_pt.max(0.0)));
                    self.find.origin_x = None;
                    self.find.landed = true;
                    self.find.quiet = true;
                    self.highlight = None;
                    self.scroll_to = None;
                    self.reveal = None;
                    self.prev.clear();
                    self.reload_anchor = None;
                    self.leaving = None;
                    self.held = None;
                    self.broken.clear();
                    self.layout = None;
                    self.pending_scroll = Some(Vec2::ZERO);
                    // Where it was being read when it was last shown. A search
                    // result moves on from there.
                    if let Some(p) = restore {
                        self.zoom_mode = p.zoom.map_or(ZoomMode::FitWidth, ZoomMode::Fixed);
                        self.reload_anchor = Some(p.at);
                    }
                    self.last_want.clear();
                    self.received.clear();
                    if let Some(found) = pending {
                        self.show_forward(sh, &found);
                        // The search bar goes on from there too.
                        if let Some((page, target)) = self.scroll_to {
                            self.find.origin = (page, target.top());
                        }
                    } else if was_failed
                        && self.loading.is_none()
                        && let Some(f) = &self.last_forward
                        && !f.shown
                    {
                        // It was still being written when the editor asked
                        // for a forward search.
                        self.search_again(sh, f);
                    }
                }
                Reply::Reloaded { old, doc, info } => {
                    if self.doc.as_ref().is_none_or(|d| d.id != old) {
                        continue;
                    }
                    self.hold();
                    self.hold_marks();
                    let Some(old_doc) = self.doc.take() else {
                        continue;
                    };
                    // Keep the point at the top left of the view where it is.
                    // Before the first frame, the view is still to go where
                    // the document was last read.
                    if self.reload_anchor.is_none()
                        && let Some(l) = &self.layout
                    {
                        // Where a jump just made is about to lead, if any.
                        let at = self.pending_scroll.unwrap_or(self.scroll);
                        let (x, y) = l.clamp_scroll(at.x, at.y, self.viewport.x, self.viewport.y);
                        self.reload_anchor = l.anchor_at(x, y);
                    }
                    self.broken.clear();
                    sh.fonts_for(ctx, &info.outline);
                    self.sidebar.set_entries(&info.outline, true);
                    self.picked = None;
                    self.doc = Some(Doc::new(doc, old_doc.path.clone(), info));
                    // The rebuilt document's text may be anywhere else. A
                    // search is repeated in it, from the match it was at.
                    self.forget_pages();
                    self.find.start_at_match();
                    self.find.quiet = true;
                    self.mismatch = None;
                    // If an earlier reload is still being drawn, its stand-in
                    // is what is on screen: keep that one, not this version,
                    // which may not have a single tile yet. While pages
                    // switch colors, though, this version may be the only
                    // one with tiles in the new colors: keep it too.
                    let mut gone = Vec::new();
                    if self.prev.is_empty() {
                        self.prev.push(old_doc);
                    } else if self.leaving.is_some() {
                        gone.extend(self.prev.drain(1..).map(|d| d.id));
                        self.prev.push(old_doc);
                    } else {
                        gone.push(old_doc.id);
                    }
                    self.forget_docs(sh, &gone);
                    self.find_pins_again();
                    if self
                        .error
                        .as_ref()
                        .is_some_and(|e| e.kind == ErrorKind::Reload)
                    {
                        self.error = None;
                    }
                    self.last_want.clear();
                    // A forward search asked for before this version was
                    // loaded may have had nothing to show: search again in
                    // it. One that has shown its place is done with: a build
                    // leaves the pages where they are, and marks nothing.
                    if let Some(f) = &self.last_forward
                        && f.at.elapsed() < FORWARD_REPEAT
                        && !f.shown
                    {
                        self.search_again(sh, f);
                    }
                }
                Reply::ReloadFailed { doc, error } => {
                    if self.doc.as_ref().is_some_and(|d| d.id == doc) {
                        self.reload_failed(sh, &error);
                    }
                }
                Reply::OpenFailed { doc, error } => {
                    if self.loading != Some(doc) {
                        continue;
                    }
                    self.loading = None;
                    if self.doc.is_some() {
                        // An earlier version did open.
                        if let Some(found) = self.pending_forward.take() {
                            self.show_forward(sh, &found);
                        }
                        self.reload_failed(sh, &error);
                    } else {
                        self.pending_forward = None;
                        self.error.take_if(|e| e.kind == ErrorKind::Sync);
                        let error = error.say(sh.words);
                        sh.cjk.ensure_for(ctx, &error);
                        self.failed = Some(error);
                    }
                }
                Reply::Tile { key, texture } => {
                    self.received.push(key);
                    if self.doc.as_ref().map(|d| d.id) == Some(key.doc) {
                        let [w, h] = texture.resolution();
                        sh.cache.insert(key, texture, w * h * 4, sh.frame);
                    }
                }
                Reply::Broken { key } => {
                    if self.doc.as_ref().map(|d| d.id) == Some(key.doc) {
                        self.broken.insert(key);
                    }
                }
                Reply::Content { doc, page, content } => {
                    if self.doc.as_ref().map(|d| d.id) == Some(doc) {
                        self.pages.insert(page as usize, content);
                        let page = page as usize;
                        if self
                            .word
                            .as_ref()
                            .is_some_and(|w| w.wanted && w.page == page)
                        {
                            self.select_word();
                        }
                        if self.copy_pending {
                            self.copy_selection(ctx);
                        }
                    }
                }
                Reply::Labels { doc, labels } => {
                    if self.labels.as_ref().is_some_and(|(d, _)| *d == doc) {
                        self.labels = Some((doc, labels));
                    }
                }
                Reply::Picture { id, picture } => self.pictures.push((id, picture)),
                Reply::Links { doc, page, links } => {
                    if self.doc.as_ref().map(|d| d.id) == Some(doc) {
                        self.links.insert(page as usize, links);
                    }
                }
                Reply::Found { id, page, hits } => {
                    if self.find.asked.as_ref().is_some_and(|a| a.0 == id) {
                        self.find.found.add(page as usize, hits);
                        self.choose_match(false);
                        self.make_steps();
                    }
                }
                Reply::SearchDone { id } => {
                    if self.find.asked.as_ref().is_some_and(|a| a.0 == id) {
                        self.find.found.done = true;
                        self.choose_match(true);
                        self.make_steps();
                    }
                }
                Reply::Refer { id, to, found } => {
                    if let Some(p) = self.preview.as_mut().filter(|p| p.id == id) {
                        p.found(to, found);
                    } else {
                        self.found_again(sh, id, to, found);
                    }
                }
            }
        }
    }

    /// That the file changed and could not be read again.
    fn reload_failed(&mut self, sh: &mut Shared, error: &Trouble) {
        let Some(path) = &self.path else { return };
        let (error, could_not_reload) = (error.say(sh.words), sh.words.could_not_reload);
        self.error = Some(OpenError {
            summary: could_not_reload(&display_name(path), &format!(" {error}")),
            detail: could_not_reload(&path.display().to_string(), &format!("\n{error}")),
            kind: ErrorKind::Reload,
            until: None,
        });
        self.fonts_for_error(sh);
    }

    /// What the window is called while this tab is shown.
    pub fn window_title(&self) -> String {
        let title = self.doc.as_ref().and_then(|d| d.title.as_ref());
        match (&self.path, title) {
            (None, _) => "texpeek".to_owned(),
            (Some(_), Some(t)) => format!("{} - {t} - texpeek", self.label),
            (Some(_), None) => format!("{} - texpeek", self.label),
        }
    }

    /// Where the document shown is being read, once its view has settled.
    fn position(&self) -> Option<(PathBuf, state::Position)> {
        let doc = self.doc.as_ref()?;
        let lay = self.layout.as_ref()?;
        if self.reload_anchor.is_some() || self.pending_scroll.is_some() {
            return None;
        }
        let at = lay.anchor_at(self.scroll.x, self.scroll.y)?;
        let zoom = match self.zoom_mode {
            ZoomMode::FitWidth => None,
            ZoomMode::Fixed(z) => Some(z),
        };
        Some((doc.path.clone(), state::Position { at, zoom }))
    }

    /// Hands the reading position to the store if it changed: with `now`
    /// right away, else once the view rests, or every [`NOTE_EVERY`] while
    /// it moves. Returns how long a changed position that was held back has
    /// to wait: without a frame then, it would stay unnoted until the next
    /// input, and be lost if texpeek were killed meanwhile.
    pub fn note_position(&mut self, sh: &mut Shared, now: bool) -> Option<Duration> {
        let (path, position) = self.position()?;
        let since = match self.seen {
            Some((old, since)) if old.same_as(&position) => since,
            _ => {
                let now = Instant::now();
                self.seen = Some((position, now));
                now
            }
        };
        let unchanged = self
            .noted
            .as_ref()
            .is_some_and(|(p, old)| same_file(p, &path) && old.same_as(&position));
        if unchanged {
            return None;
        }
        if !now && let Some(wait) = note_wait(self.noted_at.elapsed(), since.elapsed()) {
            return Some(wait);
        }
        self.noted_at = Instant::now();
        let file = state::File::new(path.clone(), position, state::now());
        sh.store.remember(file);
        self.noted = Some((path, position));
        None
    }

    /// Has the pages follow the color chosen. Light colors only tint the
    /// tiles there are, and are shown at once. For dark ones the tiles are
    /// rendered anew. While one's own color is dragged through many of
    /// them, each is finished before the next is begun, or none would ever
    /// be seen.
    fn update_look(&mut self, sh: &mut Shared) {
        let ctx = &sh.ctx.clone();
        let now = Instant::now();
        let wanted = sh.look();
        let (next, leaving, wait) = next_look(
            wanted,
            self.pages_look,
            self.leaving,
            now,
            self.doc.is_some(),
        );
        if self.leaving.is_none() && leaving.is_some() {
            self.hold();
        }
        (self.pages_look, self.leaving) = (next, leaving);
        if let Some(wait) = wait {
            ctx.request_repaint_after(wait);
        }
    }

    /// Has the pages stay as they are on screen until those that are to take
    /// their place are rendered. A picture that stays already goes on
    /// staying.
    fn hold(&mut self) {
        if self.held.is_some() || !self.prev.is_empty() {
            return;
        }
        let (Some(doc), Some(lay)) = (&self.doc, &self.layout) else {
            return;
        };
        self.held = Some(Held {
            doc: doc.id,
            sizes: doc.sizes.clone(),
            lay: lay.clone(),
            look: self.pages_look,
            zoom_mode: self.zoom_mode,
            width: self.view.width(),
            scroll: self.scroll,
            from: None,
            since: Instant::now(),
            broken: self.broken.clone(),
            marks: None,
        });
    }

    /// The document is about to be replaced: what is marked in it stays on
    /// the picture held, and the offsets are those of another layout next.
    fn hold_marks(&mut self) {
        let Some(held) = &mut self.held else { return };
        if let Some(from) = held.from.take() {
            held.scroll += self.scroll - from;
        }
        if held.marks.is_none() {
            held.marks = Some(HeldMarks {
                found: self.find.open.then(|| self.find.found.clone()),
                selection: self.selection.map(|s| (s, self.pages.clone())),
            });
        }
    }

    /// Forgets the text, the links and what was selected or pointed at:
    /// they belong to a document that is not shown any more.
    fn forget_pages(&mut self) {
        self.links.clear();
        self.pages.clear();
        self.pages_asked.clear();
        self.selection = None;
        self.selecting = false;
        self.copy_pending = false;
        self.hover = None;
        self.preview = None;
        self.early = None;
        self.word = None;
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Scrolls to a place in the document: near the top of the view, and
    /// across only as far as it takes to have the place in view.
    fn go_to(&mut self, t: outline::Target) {
        let Some(l) = &self.layout else { return };
        let Some(r) = l.pages.get(t.page) else { return };
        let y = match t.y {
            // Not under the search bar.
            Some(y) if self.find.open => r.y + y * l.zoom - FIND_ROOM,
            Some(y) => r.y + y * l.zoom - OUTLINE_ROOM,
            None => l.page_scroll_y(t.page),
        };
        let mut x = self.scroll.x;
        if let Some(tx) = t.x {
            let at = r.x + tx * l.zoom;
            let in_view = (x + OUTLINE_ROOM..x + self.viewport.x * 0.75).contains(&at);
            if !in_view {
                x = at - 2.0 * OUTLINE_ROOM;
            }
        }
        self.pending_scroll = Some(vec2(x, y));
        self.right_on = outline::is_right(&t, r.w / l.zoom).then_some(t.page);
    }

    /// The place at the top left of the view, to come back to.
    fn here(&self) -> Option<layout::Anchor> {
        self.layout
            .as_ref()?
            .anchor_at(self.scroll.x, self.scroll.y)
    }

    /// Remembers where the view is, before it jumps somewhere else.
    fn note_jump(&mut self) {
        let Some(here) = self.here() else { return };
        if self.history.back.last() != Some(&here) {
            self.history.back.push(here);
            if self.history.back.len() > HISTORY {
                self.history.back.remove(0);
            }
        }
        self.history.forward.clear();
    }

    /// Goes back to where the last jump started, or forward again.
    fn go_back(&mut self, back: bool) {
        let here = self.here();
        let h = &mut self.history;
        let (from, to) = if back {
            (&mut h.back, &mut h.forward)
        } else {
            (&mut h.forward, &mut h.back)
        };
        // A jump that led nowhere else, as a second click on the same entry
        // of the outline, is not one to go back over.
        while here.is_some_and(|h| from.last().is_some_and(|a| near(a, &h))) {
            from.pop();
        }
        if let Some(place) = from.pop() {
            to.extend(here);
            // Applied when the next frame is laid out.
            self.reload_anchor = Some(place);
            self.picked = None;
            self.right_on = None;
        }
    }

    /// Goes where a link leads.
    fn follow(&mut self, sh: &mut Shared, to: &LinkTo) {
        match to {
            LinkTo::Place(target) => {
                self.clear_outside_error();
                self.note_jump();
                self.go_to(*target);
            }
            LinkTo::Uri(uri) => {
                #[cfg(test)]
                (self.addresses_opened += 1);
                if let Some(address) = platform::web_address(uri) {
                    if let Some(pdf) = self.path.as_ref().filter(|_| !cfg!(test)) {
                        let open = move || platform::open_in_browser(&address);
                        sh.open_outside(pdf, uri.clone(), open);
                    }
                } else {
                    let e = (sh.words.only_addresses)(uri, &sh.program);
                    self.report(sh, ErrorKind::Outside, e, None);
                }
            }
        }
    }

    /// Puts the selected text on the clipboard. If the text of one of its
    /// pages is not known yet, asks for it and copies when it comes.
    fn copy_selection(&mut self, ctx: &egui::Context) {
        self.copy_pending = false;
        let (Some(s), Some(doc)) = (self.selection, &self.doc) else {
            return;
        };
        // Built once, when all of it is there: it may be of many pages.
        let known = s.pages().all(|p| self.pages.contains_key(&p));
        match known.then(|| s.text(&self.pages)).flatten() {
            Some(text) if !text.is_empty() => ctx.copy_text(text),
            Some(_) => {}
            None => {
                self.copy_pending = true;
                for page in s.pages() {
                    if !self.pages.contains_key(&page) && self.pages_asked.insert(page) {
                        self.worker.send(Request::Content {
                            doc: doc.id,
                            page: page as u32,
                        });
                    }
                }
            }
        }
    }

    /// Opens the search bar, or gives it the keyboard again. The words last
    /// searched for are marked, and the view stays where it is.
    fn open_find(&mut self) {
        if !self.find.open {
            self.find.open = true;
            self.find.asked = None;
            self.find.quiet = true;
            self.set_find_origin();
        }
        self.find.focus = true;
    }

    fn close_find(&mut self) {
        self.find.open = false;
        self.find.composing = false;
        self.find.found = Found::default();
        if let (Some(doc), Some(_)) = (&self.doc, self.find.asked.take()) {
            // Ends a search still under way.
            self.worker.send(Request::Search {
                doc: doc.id,
                id: 0,
                needle: String::new(),
                from: 0,
            });
        }
    }

    /// A search starts from the top of what is in view.
    fn set_find_origin(&mut self) {
        let at = self.here().map_or((0, 0.0), |a| (a.page, a.y_pt.max(0.0)));
        self.find.origin = at;
        self.find.origin_x = None;
        self.find.view = Some(self.scroll);
    }

    /// Asks for the search the bar calls for, if it is not the one asked
    /// for already.
    fn update_find(&mut self) {
        let Some(doc) = self.doc.as_ref().map(|d| d.id) else {
            return;
        };
        let asked = self
            .find
            .asked
            .as_ref()
            .is_some_and(|(_, d, text)| *d == doc && *text == self.find.text);
        if !self.find.open || self.find.composing || asked {
            return;
        }
        // Typed further: the first match is looked for from where the
        // search began, not from the match the shorter words led to. Unless
        // the reader has moved on since.
        let moved = |v: Vec2| (v - self.scroll).length() > 1.0;
        if !self.find.quiet && self.find.view.is_some_and(moved) {
            self.set_find_origin();
        }
        let id = self.next_id();
        let needle = self.find.text.clone();
        self.find.found = Found::default();
        self.find.found.from = self.find.origin.0;
        // Searched again in the rebuilt document, a match not shown yet is
        // still not.
        self.find.unseen &= self.find.quiet;
        self.find.steps = 0;
        self.find.awaited = false;
        self.find.found.done = needle.is_empty();
        self.worker.send(Request::Search {
            doc,
            id,
            needle: needle.clone(),
            from: self.find.origin.0 as u32,
        });
        self.find.asked = Some((id, doc, needle));
    }

    /// Makes the first match from where the search began the current one,
    /// once it is known, and shows it. With `wrap`, the search is over:
    /// with no match from there on, the document's first is taken.
    fn choose_match(&mut self, wrap: bool) {
        let (page, y) = self.find.origin;
        // In the document rebuilt, the match that is nearest to where the
        // current one was; in a search for more words, the same one.
        let reach = if self.find.quiet { f32::INFINITY } else { 2.0 };
        let near = self
            .find
            .origin_x
            .is_some_and(|x| self.find.found.choose_near(page, pos2(x, y), reach));
        if !near && !self.find.found.choose_from(page, y, wrap) {
            return;
        }
        if self.find.quiet {
            self.find.unseen |= !near;
            if near {
                // Its place in the rebuilt document.
                self.find.start_at_match();
            }
        } else {
            self.show_match();
        }
    }

    /// Whether the current match is in view: whether showing it would leave
    /// the view where it is.
    fn match_in_view(&self) -> bool {
        let (Some(m), Some(l)) = (self.find.found.current(), &self.layout) else {
            return false;
        };
        let (Some(p), Some(r)) = (l.pages.get(m.0), self.find.found.around(m)) else {
            return false;
        };
        let (x, y) = scroll_into_view(*p, l.zoom, r, self.scroll, self.viewport, FIND_ROOM);
        let (x, y) = l.clamp_scroll(x, y, self.viewport.x, self.viewport.y);
        (vec2(x, y) - self.scroll).length() < 1.0
    }

    /// Scrolls the current match into view.
    fn show_match(&mut self) {
        if let Some(m) = self.find.found.current()
            && let Some(around) = self.find.found.around(m)
        {
            self.reveal = Some((m.0, around));
        }
    }

    /// Goes to the next match, or the one before.
    fn step_match(&mut self, forward: bool) {
        // In the matches of the words in the box, which can be new.
        self.update_find();
        let unseen = std::mem::take(&mut self.find.unseen);
        let first = !std::mem::replace(&mut self.find.awaited, true);
        // Searched again in the rebuilt document, the match it was at has
        // been seen, and is not the one to go to.
        let seen = self.find.quiet && !unseen && self.find.origin_x.is_some();
        self.find.quiet = false;
        if forward && first && !seen && self.find.found.current().is_none() && !self.find.found.done
        {
            // None is known yet. The first one is to be shown when it is.
            return;
        }
        if unseen && forward && !self.match_in_view() {
            self.find.start_at_match();
            self.show_match();
            return;
        }
        let step = if forward { 1 } else { -1 };
        self.find.steps = (self.find.steps + step).clamp(-99, 99);
        self.make_steps();
    }

    /// Goes on to the matches asked for, as far as the search has come.
    fn make_steps(&mut self) {
        let mut moved = false;
        while self.find.steps != 0 && self.find.found.sure(self.find.steps > 0) {
            moved |= self.find.found.step(self.find.steps > 0).is_some();
            self.find.steps -= self.find.steps.signum();
        }
        if moved {
            self.find.start_at_match();
            self.show_match();
        }
    }

    /// Whether the document has an outline, once it is open.
    pub fn has_outline(&self) -> Option<bool> {
        self.doc.as_ref().map(|d| !d.outline.is_empty())
    }

    /// The outline in all of `ui`, with a caption or without.
    pub fn outline_ui(
        &mut self,
        ui: &mut egui::Ui,
        chrome: &Chrome,
        words: &Words,
        has_caption: bool,
    ) {
        // A panel is as wide as what is in it: without this, the few words
        // shown for a document without an outline would narrow it.
        ui.take_available_width();
        let Some(doc) = &self.doc else { return };
        // The entry clicked, until the view moves; else the one being read.
        let picked = self.picked.and_then(|(i, at)| match at {
            Some(at) => ((at - self.scroll).length() < 1.0).then_some(i),
            None => Some(i),
        });
        if picked.is_none() {
            self.picked = None;
        }
        let current = picked.or_else(|| {
            let l = self.layout.as_ref()?;
            let probe = l.reading_y(self.scroll.y, self.viewport.y);
            let a = l.anchor_at(self.scroll.x, probe)?;
            let r = l.pages[a.page];
            // At the end of the page, both columns have been read. Before, it
            // is the right one if little is seen of the left one.
            let right = probe >= r.bottom()
                || self.scroll.x > r.x + r.w / 4.0
                || self.right_on == Some(a.page);
            outline::current(&doc.outline, a.page, a.y_pt, right)
        });
        let clicked = ui
            .push_id(("texpeek", self.id), |ui| {
                let (list, entries) = (&mut self.sidebar, &doc.outline);
                if has_caption {
                    list.show(ui, chrome, words, entries, current)
                } else {
                    list.list(ui, chrome, words, entries, current)
                }
            })
            .inner;
        if let Some((i, target)) = clicked {
            self.note_jump();
            self.go_to(target);
            self.picked = Some((i, None));
        }
    }

    fn current_zoom(&self) -> f32 {
        self.layout.as_ref().map_or(layout::ZOOM_100, |l| l.zoom)
    }

    /// The page being read (0-based). Scrolled to the end, that is the last
    /// page, even when it is too short to reach far up the view.
    pub fn current_page(&self) -> usize {
        let Some(l) = &self.layout else {
            return 0;
        };
        l.page_at_y(l.reading_y(self.scroll.y, self.viewport.y))
    }

    fn set_zoom(&mut self, mode: ZoomMode, focus: Option<Vec2>) {
        self.zoom_mode = match mode {
            ZoomMode::Fixed(z) => ZoomMode::Fixed(layout::clamp_zoom(z)),
            m => m,
        };
        self.zoom_focus = focus;
    }

    fn go_to_page(&mut self, page: usize) {
        if let Some(l) = &self.layout {
            let page = page.min(l.pages.len().saturating_sub(1));
            self.pending_scroll = Some(vec2(self.scroll.x, l.page_scroll_y(page)));
        }
    }

    /// The keys for the document, wherever the keyboard is.
    pub fn handle_global_input(&mut self, sh: &mut Shared) {
        let ctx = &sh.ctx.clone();
        if self.doc.is_some() && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::G)) {
            ctx.memory_mut(|m| m.request_focus(page_box_id()));
        }
        if sh.has_sidebar
            && self.doc.is_some()
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F9))
        {
            sh.toggle_outline();
        }
        let reload = ctx.input_mut(|i| {
            i.consume_key(Modifiers::NONE, Key::F5) || i.consume_key(Modifiers::COMMAND, Key::R)
        });
        if reload && let Some(doc) = &self.doc {
            self.error = None;
            self.worker.send(Request::Reload { doc: doc.id });
        } else if reload {
            self.retry(sh);
        }
        if self.doc.is_none() {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            self.open_find();
        }
        // Back and forward: Alt with the arrows, or the mouse's own buttons.
        let (back, forward) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::ALT, Key::ArrowLeft)
                    || i.pointer.button_pressed(PointerButton::Extra1),
                i.consume_key(Modifiers::ALT, Key::ArrowRight)
                    || i.pointer.button_pressed(PointerButton::Extra2),
            )
        });
        if back {
            self.go_back(true);
        } else if forward {
            self.go_back(false);
        }
        // F3 goes on to the next match wherever the keyboard is; Enter does
        // in the search box (see `find_bar`). With the bar closed, it opens
        // it again on the words last searched for.
        let (next, prev) = ctx.input_mut(|i| {
            let prev = i.consume_key(Modifiers::SHIFT, Key::F3);
            (i.consume_key(Modifiers::NONE, Key::F3), prev)
        });
        if (next || prev) && !self.find.open {
            self.open_find();
            self.find.quiet = false;
            // This asked for the first match: another press, before any is
            // known, is for the next one.
            self.update_find();
            self.find.awaited = true;
        } else if prev {
            self.step_match(false);
        } else if next {
            self.step_match(true);
        }
        if !ctx.egui_wants_keyboard_input()
            && !sh.keys_taken
            && self.preview.is_some()
            && ctx.input(|i| i.key_pressed(Key::Escape))
            && self.close_card()
        {
            ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        }
        // Copying what is selected on the pages, unless a text box has the
        // keyboard: it copies its own.
        if !ctx.egui_wants_keyboard_input() {
            let copy = ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)));
            if copy {
                self.copy_selection(ctx);
            }
            if self.selection.is_some()
                && !self.find.open
                && !sh.keys_taken
                && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
            {
                self.selection = None;
            }
        }
    }

    fn toolbar(&mut self, sh: &mut Shared, ui: &mut egui::Ui, chrome: &Chrome) {
        let bar = ui.max_rect();
        ui.expand_to_include_rect(bar);
        let count = self.doc.as_ref().map(|d| d.sizes.len());
        if let Some(path) = &self.path {
            // The bar itself, behind what is on it.
            let mut folder = false;
            ui.interact(bar, egui::Id::unique("toolbar-menu"), Sense::CLICK)
                .context_menu(|ui| {
                    ui.set_width(MENU_WIDTH);
                    folder = folder_item(ui, chrome, sh.words);
                });
            if folder {
                sh.show_in_folder(path);
            }
        }
        // In a narrow window the zoom figure goes first, then the buttons
        // one can do without.
        let (figure, history, zoom_buttons) = (
            bar.width() >= 600.0,
            bar.width() >= 440.0,
            bar.width() >= 360.0,
        );
        let across = |layout: egui::Layout| egui::UiBuilder::new().max_rect(bar).layout(layout);

        let left = &mut ui.new_child(across(egui::Layout::left_to_right(egui::Align::Center)));
        if sh.bar_start > 0.0 {
            left.add_space(sh.bar_start);
        }
        if sh.has_sidebar
            && count.is_some()
            && IconButton::new(chrome, Icon::Sidebar, sh.words.show_outline)
                .on(sh.settings.outline)
                .show(left)
                .clicked()
        {
            sh.toggle_outline();
        }
        if sh.opens
            && IconButton::new(chrome, Icon::Open, "Open a PDF (Ctrl+O)")
                .show(left)
                .clicked()
        {
            sh.asked.push(Action::OpenDialog);
        }
        if count.is_some() && history {
            if sh.has_sidebar || sh.opens {
                chrome::divider(left, chrome);
            }
            let can = !self.history.back.is_empty();
            if IconButton::new(chrome, Icon::Back, sh.words.back)
                .enabled(can)
                .show(left)
                .clicked()
            {
                self.go_back(true);
            }
            let can = !self.history.forward.is_empty();
            if IconButton::new(chrome, Icon::Forward, sh.words.forward)
                .enabled(can)
                .show(left)
                .clicked()
            {
                self.go_back(false);
            }
        }
        if sh.loading {
            left.add(egui::Spinner::new().size(14.0).color(chrome.text2));
        }
        let left_end = left.min_rect().right();

        // The page number comes before the buttons on the right: these are
        // there as far as there is room beside it.
        let of = count.map(|count| {
            let of = format!("/ {count}");
            ui.painter()
                .layout_no_wrap(of, chrome::small(), chrome.text2)
        });
        let number = |of: &egui::Galley| PAGE_BOX.x + 6.0 + of.size().x;
        let taken = left_end + of.as_ref().map_or(0.0, |of| number(of) + 16.0);
        let fits = |right: &egui::Ui, width: f32| right.cursor().right() - width >= taken;

        let right = &mut ui.new_child(across(egui::Layout::right_to_left(egui::Align::Center)));
        if fits(right, 28.0) {
            sh.colors_button(right, chrome);
        }
        if count.is_some() {
            if fits(right, 28.0)
                && IconButton::new(chrome, Icon::Search, sh.words.find)
                    .on(self.find.open)
                    .show(right)
                    .clicked()
            {
                if self.find.open {
                    self.close_find();
                } else {
                    self.open_find();
                }
            }
            let zoom = self.current_zoom();
            let center = Some(self.viewport / 2.0);
            let fit = self.zoom_mode == ZoomMode::FitWidth;
            let fit_button = fits(right, 9.0 + 4.0 + 28.0);
            if fit_button {
                chrome::divider(right, chrome);
            }
            if fit_button
                && IconButton::new(chrome, Icon::Fit, sh.words.fit_width)
                    .on(fit)
                    .show(right)
                    .clicked()
            {
                let mode = if fit {
                    ZoomMode::Fixed(zoom)
                } else {
                    ZoomMode::FitWidth
                };
                self.set_zoom(mode, Some(vec2(self.viewport.x / 2.0, 0.0)));
            }
            let figure = figure && fits(right, 28.0 + 4.0 + 44.0 + 4.0 + 28.0);
            let zoom_buttons = zoom_buttons && fits(right, 28.0 + 4.0 + 28.0);
            if zoom_buttons
                && IconButton::new(chrome, Icon::Plus, sh.words.zoom_in)
                    .show(right)
                    .clicked()
            {
                self.set_zoom(ZoomMode::Fixed(layout::step_zoom(zoom, 1)), center);
            }
            if figure {
                let (rect, _) = right.allocate_exact_size(vec2(44.0, 18.0), Sense::hover());
                right.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    format!("{:.0}%", layout::zoom_to_percent(zoom)),
                    chrome::small(),
                    chrome.text,
                );
            }
            if zoom_buttons
                && IconButton::new(chrome, Icon::Minus, sh.words.zoom_out)
                    .show(right)
                    .clicked()
            {
                self.set_zoom(ZoomMode::Fixed(layout::step_zoom(zoom, -1)), center);
            }
        }
        let right_start = right.min_rect().left();

        // The page number, in the middle of the bar where there is room,
        // else in the middle of what room there is.
        if let Some(of) = of {
            let width = number(&of);
            let (min, max) = (left_end + 8.0, right_start - 8.0 - width);
            let x = (bar.center().x - width / 2.0).min(max).max(min);
            let field = Rect::from_min_size(pos2(x, bar.center().y - PAGE_BOX.y / 2.0), PAGE_BOX);
            let at = pos2(field.right() + 6.0, bar.center().y - of.size().y / 2.0);
            ui.painter().galley(at, of, chrome.text2);
            self.page_box(ui, chrome, sh.words, field);
        }
    }

    /// The box that shows the page being read and takes one to go to.
    fn page_box(&mut self, ui: &mut egui::Ui, chrome: &Chrome, words: &Words, field: Rect) {
        ui.painter().rect_filled(field, 6.0, chrome.field);
        let resp = ui.put(
            field,
            egui::TextEdit::singleline(&mut self.page_text)
                .id(page_box_id())
                .frame(egui::Frame::NONE)
                .margin(egui::Margin::ZERO)
                .align(egui::Align2::CENTER_CENTER)
                .font(chrome::small())
                .text_color(chrome.text),
        );
        if resp.has_focus() {
            ui.painter().rect_stroke(
                field,
                6.0,
                Stroke::new(1.0, chrome.accent),
                egui::StrokeKind::Inside,
            );
        }
        let resp = resp.on_hover_text(words.go_to_page);
        if resp.gained_focus() {
            // Select the old number so typing replaces it.
            let id = page_box_id();
            let mut state = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
            let all = egui::text::CCursorRange::select_all_str(&self.page_text);
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), id);
        }
        if resp.lost_focus()
            && ui.input(|i| i.key_pressed(Key::Enter))
            && let Ok(n) = self.page_text.trim().parse::<usize>()
        {
            self.note_jump();
            self.go_to_page(n.max(1) - 1);
        }
        if !resp.has_focus() {
            self.page_text = (self.current_page() + 1).to_string();
        }
    }

    /// The strip under the toolbar that reports what went wrong.
    fn error_bar(&self, ui: &mut egui::Ui, chrome: &Chrome, error: &OpenError) {
        let rect = ui.max_rect();
        let response = ui.allocate_rect(rect, Sense::hover());
        let (_, _, color) = chrome.error();
        let y = rect.center().y;
        chrome::paint_icon(
            ui.painter(),
            Icon::Alert,
            pos2(rect.left() + 7.0, y),
            14.0,
            color,
        );
        let mut job =
            egui::text::LayoutJob::simple_singleline(error.summary.clone(), chrome::small(), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 22.0).max(0.0));
        let galley = ui.painter().layout_job(job);
        let at = pos2(rect.left() + 22.0, y - galley.size().y / 2.0);
        ui.painter().galley(at, galley, color);
        // One hint with all of it: the strip may have cut it short.
        chrome::hint(response, &error.detail);
    }

    /// The search bar, over the top right corner of the page view `view`.
    fn find_bar(&mut self, sh: &mut Shared, chrome: &Chrome, view: Rect) {
        let ctx = &sh.ctx.clone();
        let width = 312.0_f32.min(view.width() - 24.0).max(120.0);
        let at = pos2(view.right() - 16.0 - width, view.top() + 8.0);
        let pop = chrome.pop();
        let mut close = false;
        let mut step = None;
        egui::Area::new(egui::Id::unique("find-bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(at.max(view.min))
            .show(ctx, |ui| {
                let frame = chrome.popup_frame(8, 0).inner_margin(egui::Margin {
                    left: 10,
                    right: 4,
                    top: 4,
                    bottom: 4,
                });
                frame.show(ui, |ui| {
                    ui.set_width(width - 16.0);
                    ui.set_height(26.0);
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let (icon, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                        chrome::paint_icon(
                            ui.painter(),
                            Icon::Search,
                            icon.center(),
                            14.0,
                            chrome.text2,
                        );
                        ui.add_space(6.0);
                        // What comes after the box, to leave room for it.
                        let searching = !self.find.found.done;
                        let asked = self.find.asked.as_ref();
                        let count = if asked.is_some_and(|(_, _, text)| !text.is_empty()) {
                            find::count_text(&self.find.found, searching, sh.words)
                        } else {
                            String::new()
                        };
                        let count =
                            ui.painter()
                                .layout_no_wrap(count, chrome::small(), chrome.text2);
                        let after = count.size().x + 4.0 + 9.0 + 3.0 * 26.0 + 5.0 * 2.0;
                        let id = egui::Id::unique(("find-box", self.id));
                        let selected = selected_in(ui.ctx(), id);
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.find.text)
                                .id(id)
                                .frame(egui::Frame::NONE)
                                .margin(egui::Margin::ZERO)
                                .hint_text(sh.words.find_what)
                                .desired_width((ui.available_width() - after).max(40.0)),
                        );
                        if std::mem::take(&mut self.find.focus) {
                            edit.request_focus();
                            let mut state = egui::text_edit::TextEditState::load(ui.ctx(), id)
                                .unwrap_or_default();
                            let all = egui::text::CCursorRange::select_all_str(&self.find.text);
                            state.cursor.set_char_range(Some(all));
                            state.store(ui.ctx(), id);
                        }
                        let had_menu = edit_menu(ui, chrome, sh.words, &edit, selected);
                        self.find.compose(&edit);
                        if edit.changed() {
                            self.find.quiet = false;
                            sh.cjk.ensure_for(ui.ctx(), &self.find.text);
                        }
                        // Enter leaves the box: go to the next match, or
                        // with Shift to the one before, and stay in it.
                        if edit.lost_focus() {
                            // Shift as it was when Enter went down: both
                            // may be pressed and let go within one frame.
                            let (enter, escape) = ui.input(|i| {
                                let enter = i.events.iter().find_map(|e| match e {
                                    egui::Event::Key {
                                        key: Key::Enter,
                                        pressed: true,
                                        modifiers,
                                        ..
                                    } => Some(modifiers.shift),
                                    _ => None,
                                });
                                (enter, i.key_pressed(Key::Escape))
                            });
                            if let Some(shift) = enter {
                                step = Some(!shift);
                                edit.request_focus();
                            } else if escape && !had_menu {
                                close = true;
                            }
                        }
                        let (rect, _) = ui
                            .allocate_exact_size(vec2(count.size().x + 4.0, 18.0), Sense::hover());
                        let at = pos2(rect.left(), rect.center().y - count.size().y / 2.0);
                        ui.painter().galley(at, count, chrome.text2);
                        chrome::divider(ui, chrome);
                        let some = self.find.found.total() > 0;
                        let button = |icon, tip| IconButton::new(chrome, icon, tip).small(pop);
                        if button(Icon::Up, sh.words.previous_match)
                            .enabled(some)
                            .show(ui)
                            .clicked()
                        {
                            step = Some(false);
                        }
                        if button(Icon::Down, sh.words.next_match)
                            .enabled(some)
                            .show(ui)
                            .clicked()
                        {
                            step = Some(true);
                        }
                        if button(Icon::Close, sh.words.close_find).show(ui).clicked() {
                            close = true;
                        }
                    });
                });
            });
        // Esc closes it also when the keyboard is on the pages.
        if !ctx.egui_wants_keyboard_input()
            && !sh.keys_taken
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            close = true;
        }
        if close {
            self.close_find();
            return;
        }
        if let Some(forward) = step {
            self.step_match(forward);
        }
        self.update_find();
        if !self.find.found.done {
            // The count is updated as pages are searched.
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Zoom from Ctrl + mouse wheel, pinch, and keyboard shortcuts.
    fn handle_zoom_input(&mut self, sh: &Shared, ctx: &egui::Context, view: Rect) {
        let zoom = self.current_zoom();
        let wheel = ctx.input(|i| i.zoom_delta());
        if wheel != 1.0 && !sh.no_zoom {
            let pointer = ctx.input(|i| i.pointer.hover_pos());
            if pointer.is_some_and(|p| self.is_on_card(p)) {
                return;
            }
            if let Some(p) = pointer.filter(|p| view.contains(*p)) {
                self.set_zoom(ZoomMode::Fixed(zoom * wheel), Some(p - view.min));
                return;
            }
        }
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let center = Some(view.size() / 2.0);
        let (zoom_in, zoom_out, fit, actual) = ctx.input_mut(|i| {
            let zoom_in = i.consume_key(Modifiers::COMMAND, Key::Equals)
                | i.consume_key(Modifiers::COMMAND, Key::Plus)
                | i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Equals);
            let zoom_out = i.consume_key(Modifiers::COMMAND, Key::Minus);
            let fit = i.consume_key(Modifiers::COMMAND, Key::Num0);
            let actual = i.consume_key(Modifiers::COMMAND, Key::Num1);
            (zoom_in, zoom_out, fit, actual)
        });
        if zoom_in {
            self.set_zoom(ZoomMode::Fixed(layout::step_zoom(zoom, 1)), center);
        } else if zoom_out {
            self.set_zoom(ZoomMode::Fixed(layout::step_zoom(zoom, -1)), center);
        } else if fit {
            self.set_zoom(ZoomMode::FitWidth, Some(vec2(view.width() / 2.0, 0.0)));
        } else if actual {
            self.set_zoom(ZoomMode::Fixed(layout::ZOOM_100), center);
        }
    }

    /// The view of a file that could not be opened.
    fn failed_view(
        &self,
        ui: &mut egui::Ui,
        chrome: &Chrome,
        words: &Words,
        path: &Path,
        why: &str,
    ) {
        let view = ui.max_rect();
        let width = (view.width() - 48.0).clamp(100.0, 460.0);
        let name = display_name(path);
        let body = egui::TextStyle::Body.resolve(ui.style());
        let lines = [
            (
                (words.could_not_open)(&name),
                egui::TextStyle::Heading.resolve(ui.style()),
                chrome.text,
            ),
            (why.to_owned(), body.clone(), chrome.text2),
            (words.shown_when_ready.to_owned(), body, chrome.text2),
        ];
        let lines = lines.map(|(text, font, color)| {
            let mut job = egui::text::LayoutJob::simple(text, font, color, width);
            job.halign = egui::Align::Center;
            // A long name has no spaces to break it at.
            job.wrap.break_anywhere = false;
            ui.painter().layout_job(job)
        });
        const GAP: f32 = 10.0;
        let height = lines.iter().map(|l| l.size().y + GAP).sum::<f32>() - GAP;
        let mut y = (view.center().y - height / 2.0).max(view.top() + GAP);
        for line in lines {
            let h = line.size().y;
            let at = pos2(view.center().x, y);
            ui.painter().galley(at, line, chrome.text);
            y += h + GAP;
        }
        let hint = ui.allocate_rect(view, Sense::hover());
        hint.widget_info(|| {
            let text = (words.could_not_open_as)(&name, why);
            egui::WidgetInfo::labeled(egui::Role::Label, true, text)
        });
    }

    /// The window with no document: where to drop one, and a button.
    fn empty_view(&mut self, sh: &mut Shared, ui: &mut egui::Ui, chrome: &Chrome) {
        if let (Some(why), Some(path)) = (&self.failed, &self.path) {
            self.failed_view(ui, chrome, sh.words, path, why);
            return;
        }
        let view = ui.max_rect();
        if self.loading.is_some() || self.is_put_off() {
            // Most are there before that can be read.
            let rest = LOADING_SHOWN.saturating_sub(self.opened_at.elapsed());
            if !rest.is_zero() {
                ui.ctx().request_repaint_after(rest);
                return;
            }
            ui.painter().text(
                view.center(),
                egui::Align2::CENTER_CENTER,
                sh.words.loading,
                egui::TextStyle::Body.resolve(ui.style()),
                chrome.text2,
            );
            return;
        }
        let size = vec2(400.0_f32.min(view.width() - 32.0).max(200.0), 218.0);
        // Below it the files read last, as many as there is room for.
        let files = sh.recent.files(&sh.store, ui.ctx(), sh.window);
        let room = view.height() - size.y - RECENT_GAP - RECENT_HEAD - 16.0;
        let n = (room / RECENT_ROW).max(0.0) as usize;
        let files = &files[..files.len().min(n).min(RECENT_SHOWN)];
        let height = match files.len() {
            0 => 0.0,
            n => RECENT_GAP + RECENT_HEAD + RECENT_ROW * n as f32,
        };
        let middle = view.center() - vec2(0.0, height / 2.0);
        let card = Rect::from_center_size(middle, size);
        let list = Rect::from_min_size(
            pos2(card.left(), card.bottom() + RECENT_GAP),
            vec2(card.width(), height - RECENT_GAP),
        );
        if !files.is_empty() {
            recent_list(sh, ui, chrome, list, files);
        }
        let dash = chrome::mix(chrome.text2, chrome.canvas, 0.55);
        // A dashed outline with rounded corners.
        let outline: Vec<Pos2> = rounded_outline(card, 12.0);
        ui.painter().extend(egui::Shape::dashed_line(
            &outline,
            Stroke::new(1.5, dash),
            5.0,
            4.0,
        ));
        let x = card.center().x;
        chrome::paint_icon(
            ui.painter(),
            Icon::Page,
            pos2(x, card.top() + 62.0),
            44.0,
            chrome.text2,
        );
        ui.painter().text(
            pos2(x, card.top() + 111.0),
            egui::Align2::CENTER_CENTER,
            "Drop a PDF here",
            egui::TextStyle::Heading.resolve(ui.style()),
            chrome.text,
        );
        ui.painter().text(
            pos2(x, card.top() + 135.0),
            egui::Align2::CENTER_CENTER,
            "or press Ctrl+O to open one",
            egui::TextStyle::Body.resolve(ui.style()),
            chrome.text2,
        );
        let button = Rect::from_center_size(pos2(x, card.top() + 166.0), vec2(112.0, 32.0));
        let response = ui.allocate_rect(button, Sense::click());
        let fill = if response.is_pointer_button_down_on() {
            chrome::mix(chrome.text, chrome.accent, 0.2)
        } else if response.hovered() {
            chrome::mix(chrome.text, chrome.accent, 0.1)
        } else {
            chrome.accent
        };
        ui.painter().rect_filled(button, 6.0, fill);
        // White on the light look's blue; dark on the dark look's light blue.
        let on_accent = if chrome.dark {
            chrome.bar
        } else {
            Color32::WHITE
        };
        ui.painter().text(
            button.center(),
            egui::Align2::CENTER_CENTER,
            "Open PDF…",
            egui::TextStyle::Button.resolve(ui.style()),
            on_accent,
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Open PDF…"));
        if response.clicked() {
            sh.asked.push(Action::OpenDialog);
        }
    }

    /// The pages, and what is around them.
    fn document_view(
        &mut self,
        sh: &mut Shared,
        ui: &mut egui::Ui,
        chrome: &Chrome,
        mut overlay: Option<&mut dyn Overlay>,
    ) {
        let view = ui.max_rect();
        let Some(doc) = self.doc.as_ref() else {
            ui.painter().rect_filled(view, 0.0, chrome.canvas);
            self.empty_view(sh, ui, chrome);
            return;
        };
        // Its color is known once it is known which pages are shown.
        let background = ui.painter().add(egui::Shape::Noop);
        let canvas_of = |look: Look| match look.dark {
            // Darker than the pages, so that their edges show.
            true => chrome::NIGHT_CANVAS,
            false => chrome.canvas,
        };
        let (doc_id, sizes) = (doc.id, doc.sizes.clone());
        let ctx = ui.ctx().clone();
        self.handle_zoom_input(sh, &ctx, view);

        // The layout for this frame. When the zoom or the window width
        // changes, keep the document point under the focus where it was.
        let zoom = match self.zoom_mode {
            ZoomMode::FitWidth => layout::fit_width_zoom(&sizes, view.width()),
            ZoomMode::Fixed(z) => z,
        };
        let lay = Layout::new(&sizes, zoom, view.width());
        if let Some(a) = self.reload_anchor.take() {
            // The document was reloaded: same page, same spot on it. If the
            // page is gone, go to the last one.
            let last = lay.pages.len().saturating_sub(1);
            let a = layout::Anchor {
                page: a.page.min(last),
                ..a
            };
            if let Some((x, y)) = lay.pos_of(a) {
                self.pending_scroll = Some(vec2(x, y));
            }
        }
        if let Some(old) = &self.layout {
            let changed =
                (old.zoom - lay.zoom).abs() > 1e-6 || (old.content_w - lay.content_w).abs() > 0.5;
            if changed && self.pending_scroll.is_none() {
                let focus = self.zoom_focus.unwrap_or(vec2(self.viewport.x / 2.0, 0.0));
                let anchor = old.anchor_at(self.scroll.x + focus.x, self.scroll.y + focus.y);
                if let Some((x, y)) = anchor.and_then(|a| lay.pos_of(a)) {
                    let (x, y) =
                        lay.clamp_scroll(x - focus.x, y - focus.y, view.width(), view.height());
                    self.pending_scroll = Some(vec2(x, y));
                }
            }
        }
        self.zoom_focus = None;

        if let Some((page, target)) = self.scroll_to.take() {
            if let Some(p) = lay.pages.get(page) {
                let base = self.pending_scroll.unwrap_or(self.scroll);
                let top = if self.find.open { FIND_ROOM } else { 0.0 };
                let (x, y) = scroll_into_view(*p, lay.zoom, target, base, view.size(), top);
                self.pending_scroll = Some(vec2(x, y));
                if let Some(f) = &mut self.last_forward {
                    f.shown = true;
                }
            }
            if let Some(h) = &mut self.highlight {
                h.since = Some(Instant::now());
            }
        }
        if let Some((page, target)) = self.reveal.take()
            && let Some(p) = lay.pages.get(page)
        {
            // A match under the search bar is not in view.
            let base = self.pending_scroll.unwrap_or(self.scroll);
            let top = if self.find.open { FIND_ROOM } else { 0.0 };
            let (x, y) = scroll_into_view(*p, lay.zoom, target, base, view.size(), top);
            self.pending_scroll = Some(vec2(x, y));
            self.find.landed = true;
        }

        if !ctx.egui_wants_keyboard_input() && !sh.keys_taken {
            let base = self.pending_scroll.unwrap_or(self.scroll);
            if let Some(target) = keyboard_scroll(&ctx, &lay, base, view.size()) {
                self.pending_scroll = Some(target);
            }
        }
        let to = self.pending_scroll.unwrap_or(self.scroll);
        let (_, top) = lay.clamp_scroll(to.x, to.y, view.width(), view.height());
        self.ask_for_pages(doc_id, &lay, top..top + view.height());

        let look = self.pages_look;
        let mut held = self.held.take().filter(|h| {
            // Not at another zoom: it would be blurred.
            h.zoom_mode == self.zoom_mode && (h.width - view.width()).abs() < 0.5
        });
        if let Some(h) = &mut held
            && h.look.rendered_dark() == look.rendered_dark()
        {
            // The same tiles, of which only the tint is another.
            h.look = look;
        }
        // The scroll bar is drawn on the area around the pages, which can
        // be dark in the light look.
        let canvas = canvas_of(held.as_ref().map_or(look, |h| h.look));
        color_scroll_bars(ui, chrome.thumb(canvas));
        if self.find.open {
            // The marks of the matches are to be seen through it.
            let scroll = &mut ui.spacing_mut().scroll;
            scroll.active_background_opacity = 0.0;
            scroll.interact_background_opacity = 0.0;
            scroll.active_handle_opacity = 1.0;
            scroll.floating_width = 4.0;
        }

        let mut area = egui::ScrollArea::both()
            .auto_shrink(false)
            .id_salt(("pages", self.id));
        if let Some(offset) = self.pending_scroll.take() {
            let (x, y) = lay.clamp_scroll(offset.x, offset.y, view.width(), view.height());
            area = area.scroll_offset(vec2(x, y));
        }
        let ppp = ctx.pixels_per_point();
        let frame = sh.frame;
        let cache = &mut sh.cache;
        let prev: Vec<(u64, &[PageSize])> = self
            .prev
            .iter()
            .map(|p| (p.id, p.sizes.as_slice()))
            .collect();
        let now = Instant::now();
        let highlight = self
            .highlight
            .as_ref()
            .and_then(|h| Some((h.page, h.rects.as_slice(), h.alpha(now)?)));
        // What a search found in the new document is not in the old one.
        let is_newer = |held: &Held| {
            let newer = |h: &Highlight| h.since.is_none_or(|s| s >= held.since);
            held.marks.is_some() && self.highlight.as_ref().is_some_and(newer)
        };
        let is_newer = held.as_ref().is_some_and(is_newer);
        let previewed = self.preview.as_ref();
        let pointed_at = previewed.map(|p| &p.source);
        let pointed_at = pointed_at.or(self.hover.as_ref().map(|h| &h.on));
        let pointed_at = pointed_at.and_then(|source| match source {
            Source::Link((page, i)) => Some((*page, self.links.get(page)?.get(*i)?.rect)),
            // It is only known to be one once there is a card for it.
            Source::Mention(page, m) => previewed
                .is_some_and(|p| p.is_shown())
                .then_some((*page, m.rect)),
        });
        let marks = Marks {
            highlight,
            found: self.find.open.then_some(&self.find.found),
            selection: self.selection.as_ref().map(|s| (s, &self.pages)),
            link: pointed_at,
            accent: chrome.accent,
        };
        let held_marks = held.as_ref().and_then(|h| h.marks.as_ref());
        let held_marks = held_marks.map(|m| Marks {
            highlight: highlight.filter(|_| !is_newer),
            found: m.found.as_ref(),
            selection: m.selection.as_ref().map(|(s, pages)| (s, pages)),
            link: None,
            accent: chrome.accent,
        });
        let stand_ins = StandIns {
            prev: &prev,
            leaving: self.leaving.map(|(look, _)| look),
        };
        let broken = &self.broken;
        let output = area.show_viewport(ui, |ui, viewport| {
            // Clicks and drags only: the page must not take the keyboard
            // focus, which the keys that scroll it would then not reach. The
            // name keeps a click or drag that goes on while the strip of an
            // error comes or goes.
            let (_, rect) = ui.allocate_space(vec2(lay.content_w, lay.content_h));
            let id = egui::Id::unique(("page-view", self.id));
            let response = ui.interact(rect, id, Sense::CLICK | Sense::DRAG);
            let painter = ui.painter();
            let pages = Pages {
                doc: doc_id,
                sizes: &sizes,
                look,
                lay: &lay,
                viewport,
                origin: rect.min,
                ppp,
            };
            let complete = pages.are_drawn(cache, frame, broken);
            let old = held.as_ref().filter(|_| !complete).and_then(|h| {
                let old = h.pages(viewport, rect.min, ppp)?;
                old.are_drawn(cache, frame, &h.broken).then_some(old)
            });
            let doc = self.doc.as_ref();
            let over = overlay.as_mut().zip(doc);
            let over = over.map(|(overlay, doc)| Over {
                overlay: &mut **overlay,
                doc,
            });
            match &old {
                Some(old) => {
                    let marks = held_marks.as_ref().unwrap_or(&marks);
                    let none = StandIns::default();
                    paint_pages(painter, cache, frame, old, &none, marks, over);
                }
                None => paint_pages(painter, cache, frame, &pages, &stand_ins, &marks, over),
            }
            let hold = old.is_some();
            let want = wanted(cache, frame, &pages, hold);
            // Where the matches are marked: over the pages, under the bar.
            let under_bar = painter.add(egui::Shape::Noop);
            let painted = (want, complete, hold, viewport.min.to_vec2());
            ((painted, under_bar), response, rect.min)
        });
        let before = (self.scroll, self.viewport);
        self.scroll = output.state.clamped_offset();
        self.viewport = output.inner_rect.size();
        self.view = output.inner_rect;
        let zoomed = |l: &Layout| (l.zoom - lay.zoom).abs() > 1e-6;
        if before != (self.scroll, self.viewport) || self.layout.as_ref().is_none_or(zoomed) {
            // The toolbar and the outline, drawn before the pages, show
            // the page, the zoom and the entry of the view before this
            // one. Nothing else may bring another frame after a jump.
            ctx.request_repaint();
        }
        if let Some((_, at @ None)) = &mut self.picked {
            *at = Some(self.scroll);
        }
        let page = self.current_page();
        self.right_on.take_if(|p| *p != page);
        if std::mem::take(&mut self.find.landed) {
            self.find.view = Some(self.scroll);
        }
        let (((mut want, complete, hold, at), under_bar), response, origin) = output.inner;
        let was_held = held.is_some();
        self.held = held.filter(|_| hold);
        let shown = self.held.as_ref().map_or(look, |h| h.look);
        let canvas = canvas_of(shown);
        let fill = egui::Shape::rect_filled(view, 0.0, canvas);
        ui.painter().set(background, fill);
        if was_held && !hold {
            // The scroll bar has the color for the picture before.
            ctx.request_repaint();
        }
        if let Some(held) = &mut self.held {
            held.from.get_or_insert(at);
            if is_newer && let Some(h) = &mut self.highlight {
                // It is shown with the new pages, for as long as ever.
                h.since = Some(now);
            }
        }
        if self.find.open {
            let marks = self.held.as_ref().and_then(|h| h.marks.as_ref());
            let found = marks.and_then(|m| m.found.as_ref());
            let found = found.unwrap_or(&self.find.found);
            let lay = self.held.as_ref().map_or(&lay, |h| &h.lay);
            mark_on_bar(ui.painter(), under_bar, found, lay, view, canvas);
        }
        let inner = output.inner_rect;
        let taken = overlay.is_some_and(|o| self.ask_overlay(o, &lay, &response, origin));
        let mut first = match taken {
            true => {
                let busy = ctx.input(|i| i.pointer.any_down()) || response.context_menu_opened();
                self.preview(sh, chrome, &lay, None, busy, origin, inner)
            }
            false => self.pointer(sh, chrome, &lay, &response, origin, inner),
        };
        first.extend(self.show_pins(sh, chrome, output.inner_rect));
        if !first.is_empty() {
            want.retain(|k| !first.contains(k));
            want.splice(..0, first);
            want.truncate(MAX_WANTED);
        }
        self.layout = Some(lay);

        if complete {
            self.drawn_once = true;
            self.leaving = None;
            if sh.look() != self.pages_look {
                // On to the color chosen meanwhile.
                ctx.request_repaint();
            }
        }
        if complete && !self.prev.is_empty() {
            // The reloaded version is fully drawn; the old ones are not needed.
            let gone: Vec<u64> = self.prev.drain(..).map(|d| d.id).collect();
            self.forget_docs(sh, &gone);
        }
        if want != self.last_want || !self.received.is_empty() {
            self.worker.send(Request::Want {
                doc: doc_id,
                keys: want.clone(),
                received: std::mem::take(&mut self.received),
            });
            self.last_want = want;
        }
        if self.find.open {
            self.find_bar(sh, chrome, view);
        }
    }

    /// Asks for the links and the text of the pages in `view` and next to
    /// them, to point at and to select. This is before their tiles are asked
    /// for, also after a jump: the links come first then.
    fn ask_for_pages(&mut self, doc: u64, lay: &Layout, view: Range<f32>) {
        let visible = lay.visible_range(view.start, view.end);
        let near = visible.start.saturating_sub(1)..(visible.end + 1).min(lay.pages.len());
        for page in near.clone() {
            if self.pages_asked.insert(page) {
                self.worker.send(Request::Content {
                    doc,
                    page: page as u32,
                });
            }
        }
        if self.pages.len() > MAX_PAGE_TEXTS {
            // Keep what is near and what the selection reaches over.
            let selected = self.selection.map(|s| s.pages());
            let keep =
                |p: &usize| near.contains(p) || selected.as_ref().is_some_and(|s| s.contains(p));
            self.links.retain(|p, _| keep(p));
            self.pages.retain(|p, _| keep(p));
            self.pages_asked.retain(keep);
        }
    }

    /// The number at a place of a page that is that of something else, where
    /// there is no link for it.
    fn mention_at(&self, page: usize, at: Pos2) -> Option<Mention> {
        let links = self.links.get(&page)?;
        let found = mention::at(self.pages.get(&page)?, at)?;
        // The link can be on the number, and not on the brackets around it.
        let is_linked = links.iter().any(|l| l.rect.intersects(found.rect));
        (!is_linked).then_some(found)
    }

    /// What the pointer does on the pages: follows links, selects text,
    /// asks the editor for the source. `origin` is where the content's
    /// top left corner is on screen, `view` the part of the window the
    /// pages are shown in. Returns the tiles to draw for what is shown of
    /// another page.
    fn pointer(
        &mut self,
        sh: &mut Shared,
        chrome: &Chrome,
        lay: &Layout,
        response: &egui::Response,
        origin: Pos2,
        view: Rect,
    ) -> Vec<TileKey> {
        let ctx = &sh.ctx.clone();
        // The page under a point of the screen, the point on it in points,
        // and whether it is on the page or only next to it.
        let on_page = |p: Pos2| -> Option<(usize, Pos2, bool)> {
            let at = p - origin;
            let page = lay.page_at_y(at.y);
            let r = lay.pages.get(page)?;
            let pt = pos2((at.x - r.x) / lay.zoom, (at.y - r.y) / lay.zoom);
            let inside = (0.0..=r.w).contains(&(at.x - r.x)) && (0.0..=r.h).contains(&(at.y - r.y));
            Some((page, pt, inside))
        };
        let cursor_at = |pages: &HashMap<usize, Arc<PageContent>>, p: Pos2| {
            let (page, pt, _) = on_page(p)?;
            Some((page, pages.get(&page)?.cursor_at(pt)?))
        };

        // What is under the pointer. A finger is gone from where it tapped.
        let tapped = response
            .interact_pointer_pos()
            .filter(|_| response.clicked());
        let pointer = response
            .hover_pos()
            .or(tapped)
            .filter(|p| !self.is_on_card(*p));
        let under = pointer.and_then(on_page);
        let (mut link, mut text) = (None, false);
        if let Some((page, pt, true)) = under {
            let links = self.links.get(&page);
            link = links.and_then(|l| Some((page, text::link_at(l, pt)?)));
            text = self.pages.get(&page).is_some_and(|c| c.text_at(pt, 2.0));
        }

        // Dragging selects text; on a touch screen it moves the pages.
        let touch = ctx.input(|i| i.any_touches());
        if response.drag_started_by(PointerButton::Primary) && !touch {
            let start = ctx.input(|i| i.pointer.press_origin());
            if let Some(at) = start.and_then(|p| cursor_at(&self.pages, p)) {
                self.word = None;
                self.selection = Some(Selection {
                    anchor: at,
                    focus: at,
                });
                self.selecting = true;
                self.drag_scrolls = false;
            }
        }
        if response.dragged_by(PointerButton::Primary) {
            let pointer = response.interact_pointer_pos();
            if touch {
                self.pending_scroll = Some(self.scroll - response.drag_delta());
            } else if let (true, Some(p)) = (self.selecting, pointer) {
                if let (Some(at), Some(s)) = (cursor_at(&self.pages, p), &mut self.selection) {
                    s.focus = at;
                }
                // Near the top or bottom edge, or past it, the pages move.
                // Not while a line at the edge is selected: only once the
                // pointer has been further in, or is outside.
                let past =
                    (view.top() + 24.0 - p.y).max(0.0) - (p.y - view.bottom() + 24.0).max(0.0);
                self.drag_scrolls |= past == 0.0 || past.abs() > 24.0;
                if past != 0.0 && self.drag_scrolls {
                    let step = -past.clamp(-80.0, 80.0) * 0.4;
                    self.pending_scroll = Some(self.scroll + vec2(0.0, step));
                    ctx.request_repaint();
                }
            }
        }
        if response.drag_stopped() {
            self.selecting = false;
            self.selection.take_if(|s| s.is_empty());
        }

        // What a click was for on a page whose links were not known.
        if let Some(e) = self.early.take_if(|e| {
            let waited = e.second && e.time.elapsed() >= DOUBLE_WAITS;
            waited || self.links.contains_key(&e.page)
        }) && let Some(r) = lay.pages.get(e.page)
            && self.scroll == e.scroll
            && e.time.elapsed() < EARLY
        {
            let links = self.links.get(&e.page);
            let link = links.and_then(|l| l.get(text::link_at(l, e.at)?));
            if let Some(to) = link.map(|l| l.to.clone()) {
                self.clicked = Clicked::on(&to, e.time);
                self.follow(sh, &to);
            } else if e.second {
                self.inverse_search(sh, lay, vec2(r.x, r.y) + e.at.to_vec2() * lay.zoom);
            }
        }

        // A click follows a link, or drops the selection. The second of two
        // asks the editor for the source there, if both were on the pages.
        // egui counts the clicks at one place, whatever they were on and of
        // whichever button; of three in a row the last is not a double click
        // to it.
        let again = response.double_clicked() || response.triple_clicked();
        let (primary, other, both) = ctx.input(|i| {
            let both = releases(&i.events) > 1;
            (i.pointer.primary_clicked(), i.pointer.any_click(), both)
        });
        let before = match self.clicked {
            // A slow frame has them both.
            _ if again && both && link.is_none() => Clicked::Page,
            _ if again && both => Clicked::Done,
            before => before,
        };
        if response.clicked() {
            let waits = self.early.take();
            let unknown = under.filter(|u| u.2 && !self.links.contains_key(&u.0));
            let early = unknown.map(|(page, at, _)| Early {
                page,
                at,
                scroll: self.scroll,
                time: Instant::now(),
                second: false,
            });
            self.clicked = match before {
                Clicked::Page if again && link.is_none() => {
                    if let Some(e) = early {
                        self.early = Some(Early { second: true, ..e });
                    } else if let Some(p) = response.interact_pointer_pos() {
                        self.inverse_search(sh, lay, p - origin);
                    }
                    Clicked::Done
                }
                Clicked::Link(at) if again && at.elapsed() < AFTER_LINK => before,
                // Clicks on from slide to slide end where there is no arrow
                // any more: they do not ask for the source of that place.
                Clicked::Link(_) if again && link.is_none() => {
                    self.selection = None;
                    self.word = None;
                    self.early = early;
                    before
                }
                Clicked::Elsewhere if again => {
                    self.selection = None;
                    self.word = None;
                    Clicked::Done
                }
                _ => {
                    let link = link.and_then(|(p, i)| self.links.get(&p)?.get(i));
                    if let Some(to) = link.map(|l| l.to.clone()) {
                        self.hover = None;
                        self.follow(sh, &to);
                        Clicked::on(&to, Instant::now())
                    } else {
                        // The third of three leaves the first two alone.
                        if !again || self.word.is_none() {
                            self.selection = None;
                            self.word = None;
                        }
                        let double = waits.filter(|e| again && e.second);
                        self.early = double.or(early);
                        Clicked::Page
                    }
                }
            };
        } else if primary {
            (self.clicked, self.early) = (Clicked::Elsewhere, None);
        } else if other {
            (self.clicked, self.early) = (Clicked::Done, None);
        }
        if let Some(e) = self.early.as_ref().filter(|e| e.second) {
            ctx.request_repaint_after(DOUBLE_WAITS.saturating_sub(e.time.elapsed()));
        }

        // The menu of a right click.
        let has_selection = self.selection.is_some_and(|s| !s.is_empty());
        let (mut copy, mut folder) = (false, false);
        response.context_menu(|ui| {
            ui.set_width(MENU_WIDTH);
            if has_selection {
                copy = menu_item(ui, chrome, sh.words.copy, "Ctrl+C");
            }
            folder = folder_item(ui, chrome, sh.words);
        });
        if folder && let Some(path) = &self.path {
            sh.show_in_folder(path);
        }
        if copy {
            self.copy_selection(ctx);
        }

        if self.selecting || (text && link.is_none()) {
            ctx.set_cursor_icon(egui::CursorIcon::Text);
        } else if link.is_some() {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        let busy =
            self.selecting || ctx.input(|i| i.pointer.any_down()) || response.context_menu_opened();
        let source = match (link, under) {
            (Some(link), _) => Some(Source::Link(link)),
            (None, Some((page, pt, true))) if text => {
                self.mention_at(page, pt).map(|m| Source::Mention(page, m))
            }
            _ => None,
        };
        self.preview(sh, chrome, lay, source, busy, origin, view)
    }
}

/// The list of the files read last, in the window with no document.
fn recent_list(sh: &mut Shared, ui: &mut egui::Ui, chrome: &Chrome, rect: Rect, files: &[PathBuf]) {
    let caption = chrome::caption(ui, "RECENT FILES", chrome.text2);
    let (head, rows) = rect.split_top_bottom_at_y(rect.top() + RECENT_HEAD);
    let at = pos2(head.left() + 8.0, head.center().y - caption.size().y / 2.0);
    ui.painter().galley(at, caption, chrome.text2);
    let body = egui::TextStyle::Body.resolve(ui.style());
    for (i, path) in files.iter().enumerate() {
        let name = path.display().to_string();
        sh.cjk.ensure_for(ui.ctx(), &name);
        let corner = rows.min + vec2(0.0, RECENT_ROW * i as f32);
        let row = Rect::from_min_size(corner, vec2(rows.width(), RECENT_ROW));
        let response = ui.interact(row, egui::Id::unique(("recent", i)), Sense::click());
        let fill = if response.is_pointer_button_down_on() {
            Some(chrome.pressed(chrome.canvas))
        } else if response.hovered() || response.has_focus() {
            Some(chrome.hover(chrome.canvas))
        } else {
            None
        };
        if let Some(fill) = fill {
            ui.painter().rect_filled(row, 6.0, fill);
        }
        let is_cut = recent::paint(ui.painter(), row, chrome, path, body.clone());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if response.clicked() {
            sh.asked.push(Action::Open(vec![path.clone()]));
        }
        if is_cut {
            chrome::hint(response, &name);
        }
    }
}

/// Where the matches of a search are marked along a scroll bar as high as
/// the view, `height`: how far down it, each place once however many there
/// are, and where the current match is.
fn places_on_bar(found: &Found, lay: &Layout, height: f32) -> (BTreeSet<i32>, Option<f32>) {
    // What is shown of the pages has the same place on the bar.
    let scale = height / lay.content_h.max(height);
    let place = |page: usize, r: Rect| {
        let p = lay.pages.get(page)?;
        Some((p.y + r.center().y * lay.zoom) * scale)
    };
    let mut places = BTreeSet::new();
    let mut current = None;
    for (m, r) in found.all() {
        let Some(y) = place(m.0, r) else { continue };
        if found.current() == Some(m) {
            current = Some(y);
        }
        places.insert(y.round() as i32);
    }
    (places, current)
}

/// Marks the matches of a search along the scroll bar of the pages, at the
/// right edge of `view`; `canvas` is the color around the pages.
fn mark_on_bar(
    painter: &egui::Painter,
    under_bar: egui::layers::ShapeIdx,
    found: &Found,
    lay: &Layout,
    view: Rect,
    canvas: Color32,
) {
    let (places, current) = places_on_bar(found, lay, view.height());
    let dark = crate::paper::luminance([canvas.r(), canvas.g(), canvas.b()]) < 0.2;
    let (mark, strong) = if dark {
        (rgb([214, 164, 60]), rgb([255, 138, 42]))
    } else {
        (rgb([224, 160, 20]), rgb([214, 84, 0]))
    };
    let bar = |y: f32, width: f32, height: f32| {
        let y = (view.top() + y).clamp(view.top() + height / 2.0, view.bottom() - height / 2.0);
        let center = pos2(view.right() - width / 2.0, y);
        Rect::from_center_size(center, vec2(width, height))
    };
    let marks = places
        .into_iter()
        .map(|y| egui::Shape::rect_filled(bar(y as f32, 8.0, 2.0), 0.0, mark));
    painter.set(under_bar, egui::Shape::Vec(marks.collect()));
    if let Some(y) = current {
        let bar = bar(y, 12.0, 5.0);
        painter.rect_filled(bar.expand(1.0), 1.0, canvas);
        painter.rect_filled(bar, 1.0, strong);
    }
}

/// Whether two places are the same to the reader: within half a point.
fn near(a: &layout::Anchor, b: &layout::Anchor) -> bool {
    a.page == b.page && (a.x_pt - b.x_pt).abs() < 0.5 && (a.y_pt - b.y_pt).abs() < 0.5
}

/// How the pages are to be drawn when the color chosen has the look
/// `wanted`: the look, the one it replaces while its tiles are rendered,
/// with the time that began, and when to ask again. `now` they are drawn in
/// `drawn`, `leaving` being the look before while that is not finished.
/// Without a document there is nothing to `render`.
fn next_look(
    wanted: Look,
    drawn: Look,
    leaving: Option<(Look, Instant)>,
    now: Instant,
    render: bool,
) -> (Look, Option<(Look, Instant)>, Option<Duration>) {
    let same_tiles = |a: Look, b: Look| a.rendered_dark() == b.rendered_dark();
    if !render {
        return (wanted, None, None);
    }
    if same_tiles(wanted, drawn) {
        return (wanted, leaving, None);
    }
    match leaving {
        None => (wanted, Some((drawn, now)), None),
        // Back to the one before: its tiles are still there.
        Some((old, _)) if same_tiles(wanted, old) => (wanted, None, None),
        Some((_, since)) if wanted.dark && drawn.dark && since + LOOK_WAIT > now => {
            (drawn, leaving, Some(since + LOOK_WAIT - now))
        }
        Some((old, _)) => (wanted, Some((old, now)), None),
    }
}

/// How long a changed reading position waits to be noted, the last one
/// having been noted `since_last` ago and the view having been at this one
/// for `rested`: None to note it now.
fn note_wait(since_last: Duration, rested: Duration) -> Option<Duration> {
    let wait = NOTE_REST
        .saturating_sub(rested)
        .min(NOTE_EVERY.saturating_sub(since_last));
    (!wait.is_zero()).then_some(wait)
}

/// What is selected in the text box `id`, if anything is.
fn selected_in(ctx: &egui::Context, id: egui::Id) -> Option<egui::text::CCursorRange> {
    let state = egui::text_edit::TextEditState::load(ctx, id)?;
    state.cursor.char_range().filter(|r| !r.is_empty())
}

/// The menu of a right click in the text box `edit`, where `selected` was
/// selected before. Returns whether it was open: then Escape was for it.
fn edit_menu(
    ui: &mut egui::Ui,
    chrome: &Chrome,
    words: &Words,
    edit: &egui::Response,
    selected: Option<egui::text::CCursorRange>,
) -> bool {
    use egui::{PointerButton, ViewportCommand};
    let ctx = &ui.ctx().clone();
    // For egui, a press of any button in the box selects anew, and one
    // elsewhere, as in the menu, takes the keyboard from it.
    let is_open = edit.context_menu_opened();
    let left = is_open && edit.lost_focus();
    let pressed = edit.contains_pointer()
        && ctx.input(|i| {
            let button = PointerButton::Secondary;
            i.pointer.button_down(button) || i.pointer.button_released(button)
        });
    if left {
        edit.request_focus();
    }
    if (left || pressed)
        && selected.is_some()
        && let Some(mut state) = egui::text_edit::TextEditState::load(ctx, edit.id)
    {
        state.cursor.set_char_range(selected);
        state.store(ctx, edit.id);
        ctx.request_repaint();
    }
    edit.context_menu(|ui| {
        ui.set_width(MENU_WIDTH);
        // The box does the rest, as if the keys had been pressed.
        let mut item = |label, keys, command| {
            if menu_item(ui, chrome, label, keys) {
                ctx.send_viewport_cmd(command);
            }
        };
        if selected.is_some() {
            item(words.cut, "Ctrl+X", ViewportCommand::RequestCut);
            item(words.copy, "Ctrl+C", ViewportCommand::RequestCopy);
        }
        item(words.paste, "Ctrl+V", ViewportCommand::RequestPaste);
    });
    is_open
}

/// The row that shows the document's file in the file manager.
fn folder_item(ui: &mut egui::Ui, chrome: &Chrome, words: &Words) -> bool {
    menu_item(ui, chrome, words.open_folder, "")
}

/// The size of the box that takes a page number.
const PAGE_BOX: Vec2 = vec2(44.0, 26.0);

fn page_box_id() -> egui::Id {
    egui::Id::unique("page-box")
}

/// Whether two absolute paths name the same file, comparing them as text:
/// no file system access on the GUI thread.
pub fn same_file(a: &Path, b: &Path) -> bool {
    state::key(a) == state::key(b)
}

/// How often the left button was let go.
fn releases(events: &[egui::Event]) -> usize {
    let button = PointerButton::Primary;
    let up = |e: &&egui::Event| matches!(e, egui::Event::PointerButton { pressed: false, button: b, .. } if *b == button);
    events.iter().filter(up).count()
}

/// Scroll offset that brings `target` (points on page `page`) into view
/// from offset `base`: unchanged if it is in view already, otherwise with
/// the target a third of the way down the view and centred across it.
/// The top `covered` logical pixels of the view do not count as in view:
/// something lies over them.
fn scroll_into_view(
    page: layout::PageRect,
    zoom: f32,
    target: Rect,
    base: Vec2,
    view: Vec2,
    covered: f32,
) -> (f32, f32) {
    const MARGIN: f32 = 24.0;
    let t = Rect::from_min_max(
        pos2(page.x + target.min.x * zoom, page.y + target.min.y * zoom),
        pos2(page.x + target.max.x * zoom, page.y + target.max.y * zoom),
    );
    let (mut x, mut y) = (base.x, base.y);
    let top = MARGIN.max(covered);
    let fits_y = t.height() + top + MARGIN <= view.y;
    if t.top() < base.y + top || t.bottom() > base.y + view.y - MARGIN {
        y = if fits_y {
            t.top() - (view.y / 3.0).max(top).min(view.y - t.height() - MARGIN)
        } else {
            t.top() - top
        };
    }
    if t.left() < base.x || t.right() > base.x + view.x {
        x = if t.width() + 2.0 * MARGIN <= view.x {
            t.center().x - view.x / 2.0
        } else {
            t.left() - MARGIN
        };
    }
    (x, y)
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// New scroll offset for navigation keys, if one was pressed.
fn keyboard_scroll(ctx: &egui::Context, lay: &Layout, base: Vec2, view: Vec2) -> Option<Vec2> {
    let page_step = (view.y - LINE_SCROLL).max(LINE_SCROLL);
    // The page whose top edge is at or just above the top of the viewport.
    let top_page = lay.page_at_y(base.y + layout::MARGIN + 1.0);
    let top_y = lay.page_scroll_y(top_page);
    ctx.input_mut(|i| {
        let none = Modifiers::NONE;
        let mut y = None;
        let mut x = None;
        // Shift+Space is tested before Space: egui ignores an extra Shift
        // when matching modifiers, so consume_key(NONE, Space) matches it too.
        if i.consume_key(none, Key::ArrowDown) || i.consume_key(none, Key::J) {
            y = Some(base.y + LINE_SCROLL);
        } else if i.consume_key(none, Key::ArrowUp) || i.consume_key(none, Key::K) {
            y = Some(base.y - LINE_SCROLL);
        } else if i.consume_key(none, Key::ArrowRight) || i.consume_key(none, Key::L) {
            x = Some(base.x + LINE_SCROLL);
        } else if i.consume_key(none, Key::ArrowLeft) || i.consume_key(none, Key::H) {
            x = Some(base.x - LINE_SCROLL);
        } else if i.consume_key(Modifiers::SHIFT, Key::Space) || i.consume_key(none, Key::PageUp) {
            y = Some(base.y - page_step);
        } else if i.consume_key(none, Key::PageDown) || i.consume_key(none, Key::Space) {
            y = Some(base.y + page_step);
        } else if i.consume_key(none, Key::Home) || i.consume_key(Modifiers::COMMAND, Key::Home) {
            y = Some(0.0);
        } else if i.consume_key(none, Key::End) || i.consume_key(Modifiers::COMMAND, Key::End) {
            y = Some(lay.content_h);
        } else if i.consume_key(none, Key::N) {
            y = Some(if top_page + 1 < lay.pages.len() {
                lay.page_scroll_y(top_page + 1)
            } else {
                lay.content_h // already on the last page: go to its end
            });
        } else if i.consume_key(none, Key::P) {
            // If the top page is partly scrolled past, go to its top first.
            let prev = if top_y < base.y - 1.0 {
                top_page
            } else {
                top_page.saturating_sub(1)
            };
            y = Some(lay.page_scroll_y(prev));
        }
        if x.is_none() && y.is_none() {
            return None;
        }
        let (x, y) = lay.clamp_scroll(x.unwrap_or(base.x), y.unwrap_or(base.y), view.x, view.y);
        Some(vec2(x, y))
    })
}

/// The points of a rectangle's outline with rounded corners, closed.
fn rounded_outline(rect: Rect, radius: f32) -> Vec<Pos2> {
    let corners = [
        (rect.right_top() + vec2(-radius, radius), -90.0_f32),
        (rect.right_bottom() + vec2(-radius, -radius), 0.0),
        (rect.left_bottom() + vec2(radius, -radius), 90.0),
        (rect.left_top() + vec2(radius, radius), 180.0),
    ];
    let mut points = Vec::new();
    for (center, start) in corners {
        for i in 0..=6 {
            let a = (start + 15.0 * i as f32).to_radians();
            points.push(center + radius * vec2(a.cos(), a.sin()));
        }
    }
    points.extend(points.first().copied());
    points
}

/// The pages of a document that are in view, and how they are drawn.
struct Pages<'a> {
    doc: u64,
    sizes: &'a [PageSize],
    look: Look,
    lay: &'a Layout,
    /// The visible part of the content, in its coordinates.
    viewport: Rect,
    /// Where content (0, 0) is on screen.
    origin: Pos2,
    ppp: f32,
}

impl Pages<'_> {
    /// The view, on screen.
    fn screen(&self) -> Rect {
        self.viewport.translate(self.origin.to_vec2())
    }

    fn geometry(&self, page: usize) -> PageGeom {
        let (_, scale) = device_scale(self.lay.zoom, self.ppp);
        PageGeom::new(self.lay, self.sizes, page, self.origin, scale, self.ppp)
    }

    /// The tiles, at the scale of the screen, of the part of a page that is
    /// in `area` of the screen.
    fn tiles_of(&self, page: usize, geo: &PageGeom, area: Rect) -> Vec<TileKey> {
        let (scale, _) = device_scale(self.lay.zoom, self.ppp);
        let tiles = tiles::tiles_in(geo.w, geo.h, geo.px_rect_of(area));
        let key = |(tx, ty)| TileKey {
            doc: self.doc,
            page: page as u32,
            scale,
            tx,
            ty,
            dark: self.look.rendered_dark(),
        };
        tiles.into_iter().map(key).collect()
    }

    /// All tiles in view.
    fn tiles(&self) -> impl Iterator<Item = TileKey> {
        let (top, bottom) = (self.viewport.top(), self.viewport.bottom());
        let pages = self.lay.visible_range(top, bottom);
        pages.flat_map(|page| self.tiles_of(page, &self.geometry(page), self.screen()))
    }

    /// Whether all of them are there, but for those that are `broken`. They
    /// are kept in the cache then, also if this frame does not draw them.
    fn are_drawn(
        &self,
        cache: &mut TileCache<egui::TextureHandle>,
        frame: u64,
        broken: &HashSet<TileKey>,
    ) -> bool {
        let missing = |k: &TileKey| cache.get(k, frame).is_none() && !broken.contains(k);
        // All are looked up, none is left out.
        self.tiles().filter(missing).count() == 0
    }
}

impl Held {
    /// The picture, moved as far as the new pages have been since; None if
    /// it does not reach that far. The new pages are seen through
    /// `viewport`, their content (0, 0) being at `origin`.
    fn pages(&self, viewport: Rect, origin: Pos2, ppp: f32) -> Option<Pages<'_>> {
        let at = viewport.min.to_vec2();
        let moved = at - self.from.unwrap_or(at);
        let scroll = self.scroll + moved;
        let (x, y) =
            (self.lay).clamp_scroll(scroll.x, scroll.y, viewport.width(), viewport.height());
        let ends = (scroll - vec2(x, y)).length() > 0.5;
        (!ends || moved == Vec2::ZERO).then(|| Pages {
            doc: self.doc,
            sizes: &self.sizes,
            look: self.look,
            lay: &self.lay,
            viewport: Rect::from_min_size(scroll.to_pos2(), viewport.size()),
            origin: origin + at - scroll,
            ppp,
        })
    }
}

/// What to draw of a page while its tiles are not there.
#[derive(Default)]
struct StandIns<'a> {
    /// Versions of the document from before it was reloaded.
    prev: &'a [(u64, &'a [PageSize])],
    /// The look the pages are being switched from.
    leaving: Option<Look>,
}

/// What is marked on the pages.
struct Marks<'a> {
    /// What a forward search found: a page, rectangles on it in points and
    /// their opacity.
    highlight: Option<(usize, &'a [Rect], f32)>,
    /// What the search bar found.
    found: Option<&'a Found>,
    /// The text selected, and the text of the pages.
    selection: Option<(&'a Selection, &'a HashMap<usize, Arc<PageContent>>)>,
    /// The link under the pointer: its page and its rectangle in points.
    link: Option<(usize, Rect)>,
    accent: Color32,
}

/// Draws the visible pages, with what another program has `over` them.
fn paint_pages(
    painter: &egui::Painter,
    cache: &mut TileCache<egui::TextureHandle>,
    frame: u64,
    pages: &Pages,
    stand_ins: &StandIns,
    marks: &Marks,
    mut over: Option<Over>,
) {
    let &Pages {
        doc,
        sizes,
        look,
        lay,
        viewport,
        ppp,
        ..
    } = pages;
    let (skey, _) = device_scale(lay.zoom, ppp);
    let screen_view = pages.screen();
    let full_uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    // Tiles of light pages are rendered on white and tinted here: white
    // becomes the paper color, black stays black.
    let tint = rgb(look.tint());
    let dark = look.rendered_dark();

    // The tiles drawn for a page, to draw parts of them again in a
    // marker's color.
    let mut drawn: Vec<(egui::TextureId, Rect)> = Vec::new();

    for i in lay.visible_range(viewport.top(), viewport.bottom()) {
        let page = i as u32;
        let geo = pages.geometry(i);
        let needed = pages.tiles_of(i, &geo, screen_view);
        let complete = needed.iter().all(|key| cache.contains(key));

        // The page and its shadow; around dark pages, where a shadow does
        // not show, a faint line.
        if look.dark {
            let line = chrome::mix(Color32::WHITE, rgb(look.paper), 0.09);
            painter.rect_filled(geo.screen.expand(1.0), 0.0, line);
        } else {
            for (y, blur, alpha) in [(6, 16, 0.08), (1, 3, 0.10)] {
                let shadow = egui::Shadow {
                    offset: [0, y],
                    blur,
                    spread: 0,
                    color: chrome::faded(Color32::BLACK, alpha),
                };
                painter.add(shadow.as_shape(geo.screen, 0));
            }
        }
        painter.rect_filled(geo.screen, 0.0, rgb(look.paper));

        if !complete {
            // Stand-ins while the sharp tiles render: the thumbnail, the
            // previous version of a reloaded document, then any tiles left
            // over from another zoom level. Right after a switch to another
            // look, until the thumbnail is there, tiles of the look before
            // stand in under those: the page does not flash blank.
            let thumb = cache.get(&TileKey::thumb(doc, page, dark), frame);
            let have_thumb = thumb.is_some();
            if let Some(t) = thumb {
                painter.image(t.id(), geo.screen, full_uv, tint);
            }
            let prev_pages = stand_ins.prev.iter();
            let prev_pages = prev_pages.filter_map(|&(d, s)| Some((d, *s.get(i)?)));
            let stand_in = |look: Look| StandIn {
                painter,
                frame,
                geo: &geo,
                screen_view,
                tint: rgb(look.tint()),
            };
            if let Some(old) = stand_ins.leaving.filter(|_| !have_thumb) {
                let of_old = |k: &TileKey| k.dark == old.rendered_dark();
                for (prev_doc, size) in prev_pages.clone() {
                    stand_in(old).draw(cache, prev_doc, page, size, of_old);
                }
                stand_in(old).draw(cache, doc, page, sizes[i], of_old);
            }
            for (prev_doc, size) in prev_pages {
                stand_in(look).draw(cache, prev_doc, page, size, |k| k.dark == dark);
            }
            stand_in(look).draw(cache, doc, page, sizes[i], |k| {
                k.dark == dark && !k.is_thumb() && k.scale != skey
            });
        }

        drawn.clear();
        for key in needed {
            if let Some(t) = cache.get(&key, frame) {
                let rect = geo.tile_screen_rect(key.tx, key.ty);
                painter.image(t.id(), rect, full_uv, tint);
                drawn.push((t.id(), rect));
            }
        }

        if let Some(over) = &mut over
            && let Some(space) = over.doc.space(i)
        {
            over.overlay.paint(&OnPage {
                page: i,
                space,
                painter,
                screen: geo.screen,
                zoom: lay.zoom,
                is_dark: look.dark,
                look,
                tiles: complete.then_some(&*drawn),
            });
        }

        // A rectangle on this page, in points, on screen.
        let on_screen = |r: &Rect| {
            Rect::from_min_max(
                geo.screen.min + r.min.to_vec2() * lay.zoom,
                geo.screen.min + r.max.to_vec2() * lay.zoom,
            )
        };
        if let Some(found) = marks.found {
            // Matches are marked like with a felt pen, the text staying as
            // dark as it is: on light pages the tiles are drawn again in
            // the marker's color. On dark pages, and while a page is not
            // fully drawn, the color is laid over it.
            let felt_pen = complete && !look.dark;
            for (n, rects) in found.on_page(i).iter().enumerate() {
                let is_current = found.current() == Some((i, n));
                let (color, over) = if is_current {
                    ([255, 169, 87], 0.5)
                } else {
                    ([255, 234, 128], 0.38)
                };
                for r in rects {
                    let r = on_screen(r).expand2(vec2(1.0, 0.5));
                    if !r.intersects(screen_view) {
                        continue;
                    }
                    if felt_pen {
                        redraw(painter, &drawn, r, rgb(look.tinted(color)));
                    } else {
                        painter.rect_filled(r, 2.0, chrome::faded(rgb(color), over));
                    }
                    if is_current {
                        painter.rect_stroke(
                            r,
                            2.0,
                            Stroke::new(1.0, Color32::from_rgba_unmultiplied(200, 100, 10, 230)),
                            egui::StrokeKind::Outside,
                        );
                    }
                }
            }
        }
        if let Some((selection, texts)) = marks.selection
            && let Some(content) = texts.get(&i)
        {
            let fill = chrome::faded(marks.accent, if look.dark { 0.4 } else { 0.28 });
            let rects = selection.rects(i, content);
            lay_over(painter, rects.iter().map(on_screen), fill);
        }
        if let Some((link_page, r)) = marks.link
            && link_page == i
        {
            let r = on_screen(&r).expand(2.0);
            painter.rect_filled(r, 2.0, chrome::faded(marks.accent, 0.16));
            painter.hline(
                r.shrink2(vec2(2.0, 0.0)).x_range(),
                r.bottom() - 1.5,
                Stroke::new(1.0, chrome::faded(marks.accent, 0.8)),
            );
        }
        if let Some((hpage, rects, alpha)) = marks.highlight
            && hpage == i
        {
            let fill = Color32::from_rgba_unmultiplied(255, 196, 0, (70.0 * alpha) as u8);
            let line = Color32::from_rgba_unmultiplied(235, 140, 0, (220.0 * alpha) as u8);
            for r in rects {
                let r = on_screen(r).expand(2.0);
                painter.rect_filled(r, 2.0, fill);
                painter.rect_stroke(
                    r,
                    2.0,
                    egui::Stroke::new(1.5, line),
                    egui::StrokeKind::Outside,
                );
            }
        }
    }
}

/// The tiles still to render, most important first. With `hold`, nothing of
/// the pages is on screen before all tiles in view are there: these come
/// before what would stand in for them.
fn wanted(
    cache: &mut TileCache<egui::TextureHandle>,
    frame: u64,
    pages: &Pages,
    hold: bool,
) -> Vec<TileKey> {
    let &Pages {
        doc,
        sizes,
        look,
        lay,
        viewport,
        origin,
        ..
    } = pages;
    let dark = look.rendered_dark();
    let screen_view = pages.screen();
    let view_center = screen_view.center();
    let from_center = |geo: &PageGeom, key: &TileKey| {
        let rect = geo.tile_screen_rect(key.tx, key.ty);
        rect.center().distance_sq(view_center)
    };

    let mut thumbs = Vec::new();
    let mut visible_tiles: Vec<(f32, TileKey)> = Vec::new();
    // Every current-scale tile in view, whether cached or not.
    let mut in_view: HashSet<TileKey> = HashSet::new();
    let mut in_view_bytes = 0;
    for i in lay.visible_range(viewport.top(), viewport.bottom()) {
        let geo = pages.geometry(i);
        let mut complete = true;
        for key in pages.tiles_of(i, &geo, screen_view) {
            in_view.insert(key);
            in_view_bytes += geo.tile_bytes(key.tx, key.ty);
            if cache.get(&key, frame).is_none() {
                visible_tiles.push((from_center(&geo, &key), key));
                complete = false;
            }
        }
        let thumb = TileKey::thumb(doc, i as u32, dark);
        if !complete && cache.get(&thumb, frame).is_none() {
            thumbs.push(thumb);
        }
    }

    // Prefetch one screen above and below so scrolling shows sharp pages:
    // thumbnails first, then tiles nearest the view. Prefetched entries that
    // are already cached are marked as used, or the cache would evict them
    // only for them to be requested again. To keep that working set within
    // the cache budget, prefetching stops once it would use up three
    // quarters of the budget, the rest being left for placeholders.
    let ext = viewport.expand2(vec2(0.0, viewport.height()));
    let screen_ext = ext.translate(origin.to_vec2());
    let mut room = (cache.budget() * 3 / 4).saturating_sub(in_view_bytes);
    let mut prefetch_thumbs = Vec::new();
    let mut candidates: Vec<(f32, TileKey, usize)> = Vec::new();
    for i in lay.visible_range(ext.top(), ext.bottom()) {
        let thumb = TileKey::thumb(doc, i as u32, dark);
        let bytes = thumb_bytes(sizes[i]);
        if bytes <= room {
            room -= bytes;
            if cache.get(&thumb, frame).is_none() && !thumbs.contains(&thumb) {
                prefetch_thumbs.push(thumb);
            }
        }
        let geo = pages.geometry(i);
        for key in pages.tiles_of(i, &geo, screen_ext) {
            if !in_view.contains(&key) {
                let bytes = geo.tile_bytes(key.tx, key.ty);
                candidates.push((from_center(&geo, &key), key, bytes));
            }
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut prefetch_tiles = Vec::new();
    for (_, key, bytes) in candidates {
        if bytes > room {
            break;
        }
        room -= bytes;
        if cache.get(&key, frame).is_none() {
            prefetch_tiles.push(key);
        }
    }

    visible_tiles.sort_by(|a, b| a.0.total_cmp(&b.0));
    let visible_tiles = visible_tiles.into_iter().map(|(_, k)| k);
    let mut want: Vec<TileKey> = if hold {
        visible_tiles.chain(thumbs).collect()
    } else {
        thumbs.into_iter().chain(visible_tiles).collect()
    };
    want.extend(prefetch_thumbs);
    want.extend(prefetch_tiles);
    want.truncate(MAX_WANTED);
    want
}

/// Lays a color that can be seen through over `rects`. The boxes of two lines
/// can overlap a little: there it is laid only once, as it would be stronger.
fn lay_over(painter: &egui::Painter, rects: impl Iterator<Item = Rect>, color: Color32) {
    for r in once(rects) {
        painter.rect_filled(r, 0.0, color);
    }
}

/// The rectangles without what of each lies in one before it, which can leave
/// several of it.
fn once(rects: impl Iterator<Item = Rect>) -> Vec<Rect> {
    let mut parts: Vec<Rect> = Vec::new();
    for r in rects {
        let mut left = vec![r];
        for before in &parts {
            if before.intersect(r).is_positive() {
                left = left.into_iter().flat_map(|r| outside(r, *before)).collect();
            }
        }
        parts.append(&mut left);
    }
    parts
}

/// What of `r` is not in `hole`: above it, below it, and at its sides.
fn outside(r: Rect, hole: Rect) -> impl Iterator<Item = Rect> {
    let both = r.intersect(hole);
    let sides = Rect::from_x_y_ranges(r.x_range(), both.y_range());
    let parts = if both.is_positive() {
        [
            r.with_max_y(both.top()),
            r.with_min_y(both.bottom()),
            sides.with_max_x(both.left()),
            sides.with_min_x(both.right()),
        ]
    } else {
        [r, Rect::NOTHING, Rect::NOTHING, Rect::NOTHING]
    };
    parts.into_iter().filter(|r| r.is_positive())
}

/// Draws the part of the tiles in `tiles` (texture and place on screen)
/// that lies in `area` again, multiplied by `color`: as if `area` had been
/// gone over with a felt pen of that color.
fn redraw(painter: &egui::Painter, tiles: &[(egui::TextureId, Rect)], area: Rect, color: Color32) {
    for &(texture, rect) in tiles {
        let part = rect.intersect(area);
        if !part.is_positive() {
            continue;
        }
        let uv = |p: Pos2| {
            pos2(
                (p.x - rect.min.x) / rect.width(),
                (p.y - rect.min.y) / rect.height(),
            )
        };
        let uv = Rect::from_min_max(uv(part.min), uv(part.max));
        painter.image(texture, part, uv, color);
    }
}

/// Draws cached tiles of one page in place of the missing current ones.
struct StandIn<'a> {
    painter: &'a egui::Painter,
    frame: u64,
    geo: &'a PageGeom,
    screen_view: Rect,
    /// The color tiles rendered on white are tinted with.
    tint: Color32,
}

impl StandIn<'_> {
    /// Draws the cached tiles of `page` of document `doc`, a page of `size`
    /// points, stretched over the page on screen: lower resolutions first.
    /// Only the tiles `wanted` accepts are drawn.
    fn draw(
        &self,
        cache: &mut TileCache<egui::TextureHandle>,
        doc: u64,
        page: u32,
        size: PageSize,
        wanted: impl Fn(&TileKey) -> bool,
    ) {
        let full_uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let screen = self.geo.screen;
        for k in cache.keys_for_page(doc, page) {
            if !wanted(&k) {
                continue;
            }
            let rect = if k.is_thumb() {
                screen
            } else {
                let s = tiles::scale_from_key(k.scale);
                let (w, h) = tiles::page_px(size.w, size.h, s);
                let r = tiles::tile_rect(k.tx, k.ty, w, h);
                let fx = screen.width() / w as f32;
                let fy = screen.height() / h as f32;
                Rect::from_min_max(
                    screen.min + vec2(r.x0 as f32 * fx, r.y0 as f32 * fy),
                    screen.min + vec2(r.x1 as f32 * fx, r.y1 as f32 * fy),
                )
            };
            if rect.intersects(self.screen_view)
                && let Some(t) = cache.get(&k, self.frame)
            {
                self.painter.image(t.id(), rect, full_uv, self.tint);
            }
        }
    }
}

fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// Draws the scroll bars in `ui` in this color.
fn color_scroll_bars(ui: &mut egui::Ui, color: Color32) {
    let widgets = &mut ui.visuals_mut().widgets;
    for w in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
    ] {
        w.fg_stroke.color = color;
        w.bg_fill = color;
    }
}

/// The tile scale key for `zoom` and the device scale (device pixels per
/// point) to lay tiles out with. The scale is the quantized one the render
/// thread renders the key at, so both sides agree on the page size in pixels.
fn device_scale(zoom: f32, ppp: f32) -> (u32, f32) {
    let key = tiles::scale_key(zoom * ppp);
    (key, tiles::scale_from_key(key))
}

/// Texture memory of a page's thumbnail, in bytes.
fn thumb_bytes(size: PageSize) -> usize {
    let (w, h) = tiles::page_px(size.w, size.h, tiles::thumb_scale(size.w, size.h));
    w as usize * h as usize * 4
}

/// Where one page is drawn, in screen points, and its size in device pixels.
struct PageGeom {
    /// Page rectangle on screen; its corner is on a device pixel so tiles
    /// map one-to-one onto screen pixels and stay sharp.
    screen: Rect,
    w: i32,
    h: i32,
    ppp: f32,
}

impl PageGeom {
    fn new(
        lay: &Layout,
        sizes: &[PageSize],
        i: usize,
        origin: Pos2,
        scale: f32,
        ppp: f32,
    ) -> PageGeom {
        let r = lay.pages[i];
        PageGeom::at(origin + vec2(r.x, r.y), sizes[i], scale, ppp)
    }

    /// A page of `size` points with its top left corner at `corner`.
    fn at(corner: Pos2, size: PageSize, scale: f32, ppp: f32) -> PageGeom {
        let (w, h) = tiles::page_px(size.w, size.h, scale);
        let x = (corner.x * ppp).round() / ppp;
        let y = (corner.y * ppp).round() / ppp;
        PageGeom {
            screen: Rect::from_min_size(pos2(x, y), vec2(w as f32 / ppp, h as f32 / ppp)),
            w,
            h,
            ppp,
        }
    }

    /// The part of `screen_rect` that overlaps this page, in page pixels.
    fn px_rect_of(&self, screen_rect: Rect) -> PxRect {
        let r = self.screen.intersect(screen_rect);
        if !r.is_positive() {
            return PxRect {
                x0: 0,
                y0: 0,
                x1: 0,
                y1: 0,
            };
        }
        PxRect {
            x0: ((r.min.x - self.screen.min.x) * self.ppp).floor() as i32,
            y0: ((r.min.y - self.screen.min.y) * self.ppp).floor() as i32,
            x1: ((r.max.x - self.screen.min.x) * self.ppp).ceil() as i32,
            y1: ((r.max.y - self.screen.min.y) * self.ppp).ceil() as i32,
        }
    }

    /// Texture memory of one tile, in bytes.
    fn tile_bytes(&self, tx: u32, ty: u32) -> usize {
        let r = tiles::tile_rect(tx, ty, self.w, self.h);
        r.width().max(0) as usize * r.height().max(0) as usize * 4
    }

    fn tile_screen_rect(&self, tx: u32, ty: u32) -> Rect {
        let r = tiles::tile_rect(tx, ty, self.w, self.h);
        let p = |x: i32, y: i32| self.screen.min + vec2(x as f32 / self.ppp, y as f32 / self.ppp);
        Rect::from_min_max(p(r.x0, r.y0), p(r.x1, r.y1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paper::Paper;

    /// What lies in two rectangles is laid over once, and all of both is.
    #[test]
    fn a_color_is_laid_over_once() {
        let rect = |x0: f32, y0, x1, y1| Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
        let all: [&[Rect]; 5] = [
            &[],
            // Lines that overlap a little, the last one a short one.
            &[
                rect(3.0, 0.0, 9.0, 4.0),
                rect(0.0, 3.0, 9.0, 7.0),
                rect(0.0, 6.0, 4.0, 10.0),
            ],
            // Lines that touch.
            &[rect(0.0, 0.0, 9.0, 4.0), rect(0.0, 4.0, 9.0, 8.0)],
            // One in the other, both ways.
            &[rect(0.0, 0.0, 9.0, 9.0), rect(2.0, 2.0, 4.0, 4.0)],
            &[rect(2.0, 2.0, 4.0, 4.0), rect(0.0, 0.0, 9.0, 9.0)],
        ];
        for rects in all {
            let parts = once(rects.iter().copied());
            for i in 0..10 {
                for k in 0..10 {
                    let at = pos2(i as f32 + 0.5, k as f32 + 0.5);
                    let there = |rects: &[Rect]| rects.iter().filter(|r| r.contains(at)).count();
                    assert_eq!(there(&parts), there(rects).min(1), "{at:?} in {rects:?}");
                }
            }
        }
        // What is not in the way of anything stays as it is.
        let apart = [rect(0.0, 0.0, 5.0, 2.0), rect(0.0, 2.5, 5.0, 4.0)];
        assert_eq!(once(apart.into_iter()), apart);
    }

    /// A position reached just after another was noted is not dropped: it
    /// is noted once the rest of the interval has passed, also when nothing
    /// else happens until then.
    #[test]
    fn a_position_is_noted_once_the_view_rests() {
        let ms = Duration::from_millis;
        // Just moved: soon.
        assert_eq!(note_wait(ms(300), ms(0)), Some(NOTE_REST));
        assert_eq!(note_wait(ms(5), ms(60)), Some(ms(40)));
        // Rested, however short ago the last one was noted.
        assert_eq!(note_wait(ms(120), NOTE_REST), None);
        // Moving all the time: every second.
        assert_eq!(note_wait(ms(950), ms(10)), Some(ms(50)));
        assert_eq!(note_wait(NOTE_EVERY, ms(0)), None);
        assert_eq!(note_wait(ms(5000), ms(0)), None);
    }

    #[test]
    fn pages_follow_the_color_chosen() {
        let (white, green) = (Paper::White.look([0; 3]), Paper::Green.look([0; 3]));
        let night = Paper::Night.look([0; 3]);
        let red = |r| Look::of([r, 20, 20]);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let next = |wanted, drawn, leaving, ms| next_look(wanted, drawn, leaving, at(ms), true);

        // From light to light at once: the tiles are the same.
        assert_eq!(next(green, white, None, 0), (green, None, None));
        // To a dark one, the light tiles stand in as they were.
        let leaving = Some((green, start));
        assert_eq!(next(night, green, None, 0), (night, leaving, None));
        assert_eq!(next(night, night, leaving, 50), (night, leaving, None));
        // Back again before it is drawn, or to another light color.
        assert_eq!(next(green, night, leaving, 50), (green, None, None));
        assert_eq!(next(white, night, leaving, 50), (white, None, None));
        // Dragged through dark colors: the one begun is finished first,
        // unless that takes long.
        let leaving = Some((red(90), start));
        let (look, still, wait) = next(red(40), red(80), leaving, 100);
        assert_eq!((look, still), (red(80), leaving));
        assert_eq!(wait, Some(LOOK_WAIT - Duration::from_millis(100)));
        assert_eq!(
            next(red(40), red(80), leaving, 2000),
            (red(40), Some((red(90), at(2000))), None)
        );
        assert_eq!(
            next(red(40), red(80), None, 120),
            (red(40), Some((red(80), at(120))), None)
        );
        // No document: nothing to wait for.
        assert_eq!(
            next_look(night, white, None, start, false),
            (night, None, None)
        );
    }

    /// The GUI must lay tiles out on exactly the page size in pixels that the
    /// render thread renders at. Otherwise edge tiles are resampled, or the
    /// GUI asks for a tile the render thread rejects as outside the page.
    #[test]
    fn tile_layout_matches_the_render_thread() {
        let a4 = PageSize { w: 595.0, h: 842.0 };
        let letter = PageSize { w: 612.0, h: 792.0 };
        for size in [a4, letter] {
            let sizes = vec![size; 2];
            for ppp in [1.0, 1.25, 1.5, 1.75, 2.0] {
                for view_w in 300..2500 {
                    let view_w = view_w as f32;
                    let zoom = layout::fit_width_zoom(&sizes, view_w);
                    let lay = Layout::new(&sizes, zoom, view_w);
                    let (key, scale) = device_scale(lay.zoom, ppp);
                    let geo = PageGeom::new(&lay, &sizes, 0, Pos2::ZERO, scale, ppp);
                    // What Renderer::render computes for a tile with this key.
                    let rendered = tiles::page_px(size.w, size.h, tiles::scale_from_key(key));
                    assert_eq!(
                        (geo.w, geo.h),
                        rendered,
                        "{size:?} at ppp {ppp}, view width {view_w}"
                    );
                }
            }
        }
    }

    #[test]
    fn matches_are_marked_where_they_are_in_the_document() {
        let a4 = PageSize { w: 595.0, h: 842.0 };
        let lay = Layout::new(&[a4; 10], 1.0, 600.0);
        let at = |y: f32| vec![Rect::from_min_size(pos2(100.0, y), vec2(30.0, 10.0))];
        let mut found = Found::default();
        // Two on one line, and one on the last page.
        found.add(0, vec![at(400.0), at(400.0)]);
        found.add(9, vec![at(800.0)]);
        // A page the document no longer has.
        found.add(10, vec![at(1.0)]);
        assert_eq!(places_on_bar(&found, &lay, 500.0).1, None);
        found.choose_from(9, 0.0, false);
        let (places, current) = places_on_bar(&found, &lay, 500.0);
        let expected = |page: usize, y: f32| (lay.pages[page].y + y) * 500.0 / lay.content_h;
        let of = |y: f32| y.round() as i32;
        let both = [of(expected(0, 405.0)), of(expected(9, 805.0))];
        assert_eq!(places.into_iter().collect::<Vec<_>>(), both);
        assert!((current.unwrap() - expected(9, 805.0)).abs() < 0.01);
        // Pages lower than the view: the marks are next to the matches.
        let lay = Layout::new(&[a4], 0.5, 600.0);
        let (places, _) = places_on_bar(&found, &lay, 900.0);
        assert_eq!(
            places.into_iter().collect::<Vec<_>>(),
            [of(lay.pages[0].y + 202.5)]
        );
    }
}
