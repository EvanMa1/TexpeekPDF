//! The windows and their tabs: what all documents share, and what is asked
//! for from outside.
//!
//! texpeek starts with one window, and a tab dragged out of it becomes
//! another one. They all belong to one process: that is the one that hears of
//! searches and of files to open, and it knows which window has the document.
//!
//! To egui a window is a viewport. The first one is the root viewport, and
//! eframe ends the program with it: closed while there are others, it stays,
//! out of sight. Each of the others is drawn when it needs to be, not
//! together with the first one, so what there is to draw is behind a lock.

use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use egui::{
    Event, Key, Modifiers, Pos2, Rect, Sense, Vec2, ViewportBuilder, ViewportCommand, ViewportId,
    pos2, vec2,
};

use crate::cache::{DEFAULT_BUDGET, TileCache};
use crate::chrome::{self, Chrome, Icon};
use crate::editor::{Editor, InUse};
use crate::fonts::{self, CjkFallback};
use crate::home::Asleep;
use crate::instance::{self, Inbox, Message};
use crate::outline;
use crate::paper::{Look, Paper};
use crate::platform;
use crate::recent::{self, Recent};
use crate::state::{self, Tabs};
use crate::strip;
use crate::synctex::{Answer, Query, Searcher};
use crate::tab::{ErrorKind, ForwardAsked, Tab};
use crate::top::{self, Dialog, Done, Row};
use crate::wheel::Wheel;

/// Files opened one after the other within this time are opened together:
/// Explorer starts a texpeek for each of the files chosen in it.
const TOGETHER: Duration = Duration::from_millis(500);
/// How long the start waits to know which files of the tabs that were open
/// are still there.
const TABS_WAIT: Duration = Duration::from_millis(300);

/// How large the content of a window is at first, and at least.
pub const SIZE: Vec2 = vec2(860.0, 1000.0);
pub const MIN_SIZE: Vec2 = vec2(320.0, 240.0);
/// Room left for a taskbar at the bottom of the screen.
const TASKBAR: f32 = 56.0;

/// What came of something done on a thread of its own.
pub struct Outcome {
    /// The window it was asked for in.
    window: ViewportId,
    /// The PDF it is about.
    pdf: PathBuf,
    /// The kind of error it is if it failed.
    kind: ErrorKind,
    result: Result<(), String>,
}

/// Something asked for while the window is being drawn that is done after
/// that: it changes what is shown, or waits for the user.
pub enum Action {
    /// Open these files, and show the first.
    Open(Vec<PathBuf>),
    /// Let the user choose files to open.
    OpenDialog,
}

/// What all tabs share.
pub struct Shared {
    pub ctx: egui::Context,
    /// The window whose tabs are being dealt with. It is not always the one
    /// that is being drawn: what comes from outside is for any of them.
    pub window: ViewportId,
    /// Whether that one is minimized.
    pub asleep: Asleep,
    pub searcher: Searcher,
    /// The editor that inverse search opens.
    pub editor: Editor,
    /// How opening the editor, the browser or the file manager went.
    pub outcome_tx: Sender<Outcome>,
    pub cache: TileCache<egui::TextureHandle>,
    pub frame: u64,
    pub cjk: CjkFallback,
    /// What is remembered between runs, and the thread that writes it.
    pub store: state::Store,
    pub settings: state::Settings,
    /// The files read last.
    pub recent: Recent,
    /// Where the numbers of tabs and documents come from.
    pub ids: Arc<AtomicU64>,
    /// A file is being opened that is shown as soon as it can be.
    pub loading: bool,
    /// The wheel does not zoom in this frame.
    pub no_zoom: bool,
    pub asked: Vec<Action>,
    /// Escape and the arrows are for a menu that is open or for what has
    /// the keyboard, not for the pages.
    pub keys_taken: bool,
}

/// texpeek, as eframe runs it.
pub struct App {
    core: Arc<Mutex<Core>>,
}

/// The windows, and what they share.
struct Core {
    sh: Shared,
    /// The first one is always there, if out of sight.
    windows: Vec<Window>,
    /// How many there have been so far.
    made: u64,
    /// How often one of them was drawn with the keyboard on it.
    used: u64,
    /// How often another tab was brought to the front.
    shown: u64,
    /// A tab that is being dragged out of its window.
    drag: Option<Drag>,
    /// What came for the first window without a frame of it since: see
    /// [`Core::before`].
    unheard: Vec<Event>,
    /// The files of the tabs that were closed, the last one at the end.
    closed: Vec<PathBuf>,
    /// The tabs as they are remembered for the next start. None if they are
    /// not, or not any more.
    kept: Option<Tabs>,
    /// When a file was last opened from outside.
    opened_at: Option<Instant>,
    /// Requests from texpeek processes started later.
    messages: Option<Inbox>,
    outcome_rx: Receiver<Outcome>,
}

/// A tab dragged out of its window, as long as the mouse button is held. The
/// window it was in goes on hearing of the pointer, not the new one.
struct Drag {
    from: ViewportId,
    /// The window made for the tab.
    to: ViewportId,
    /// How far along the tab the pointer holds it, from 0 to 1.
    along: f32,
    /// Where the pointer is on the screen, in pixels, if that is known.
    pointer: Option<Pos2>,
    /// How often the new window has heard of the pointer since the old one
    /// did last.
    elsewhere: u8,
}

/// Where a window is held that is moved by its only tab: over the strip of
/// another one, where the tab can go.
#[derive(Clone, Copy, Debug)]
struct Over {
    /// None if that is gone.
    window: Option<ViewportId>,
    /// Where in its content the pointer is.
    x: f32,
    /// The button was let go of there.
    let_go: bool,
}

/// Where the system does not say whether the button is held: as long as it
/// is, only the window it was pressed in hears of the pointer. But another
/// one may look for it when it comes up and when it gets the keyboard.
const LET_GO: u8 = 3;

/// A window with its tabs.
struct Window {
    id: ViewportId,
    /// What it is called before it is seen, to find it among the others.
    name: String,
    #[cfg(windows)]
    handle: Option<platform::Handle>,
    /// It is not there yet: it comes up at the end of the frame it was made
    /// in.
    unborn: bool,
    /// The window as part of whose frames this one is there (see
    /// [`Core::show_others`]).
    host: ViewportId,
    /// It is new, and only seen after this many frames more (see
    /// [`Window::unveil`]).
    veiled: u8,
    /// It was closed, but has to stay (see [`Core::close_window`]).
    hidden: bool,
    /// It is to be closed once this frame is drawn.
    closing: bool,
    /// It is minimized.
    asleep: Asleep,
    /// When it was last drawn with the keyboard on it: see [`Core::used`].
    used: u64,
    /// The frame it was last drawn in: see [`Shared::frame`].
    drawn: u64,
    /// The size of its content while it does not fill the screen.
    size: Vec2,
    /// The system moves a window with the pointer now, and this one, where
    /// the button was pressed, does not hear that it is let go of.
    let_go: bool,
    /// What has come after the button was pressed, for the next frame: see
    /// [`moves_after_press`].
    later: Vec<Event>,
    /// There is always one: while no file is open, a single tab without one.
    tabs: Vec<Tab>,
    /// The tab shown.
    active: usize,
    /// Scroll the strip to the tab shown.
    reveal: bool,
    /// The same, once the pointer has left the strip: what is under it does
    /// not change between two clicks.
    reveal_later: bool,
    /// How wide the tabs were when one was closed in the strip, and how many
    /// were left. They stay so until the pointer has left the strip, so that
    /// the cross of the next one comes under it.
    kept_width: Option<(f32, usize)>,
    /// What is left of a turn of the wheel was meant for the tab before, or
    /// for the card of a link.
    wheel_was_before: bool,
    /// How wide the strip was in the last frame, and where the first tab
    /// began in it.
    strip_width: f32,
    strip_left: f32,
    /// The number of the tab to show once it has something to show. Until
    /// then the one before stays, or the window would be empty for a moment.
    show_when_ready: Option<u64>,
    /// Bring the window to the front without taking the focus.
    raise: bool,
    /// What the window is called.
    title_shown: String,
    /// Whether the window has been checked against the screen size.
    window_fitted: bool,
    /// The row at the top is the window's title bar too.
    own_title: bool,
    /// How much higher than asked for the window becomes when its height is
    /// set: winit counts the title bar that was taken away.
    height_too_much: f32,
    /// What is shown over the window, if anything is.
    dialog: Option<Dialog>,
    /// For the dialog about it: the command for inverse search as long as
    /// none is set in the window, once it is known.
    default_command: Arc<OnceLock<Result<InUse, String>>>,
    wheel: Wheel,
    /// The keyboard is on something: a text box, a button, a slider.
    focused: bool,
    /// A menu is open.
    menu: bool,
}

impl Shared {
    /// Has the window whose tabs are being dealt with drawn again after a
    /// while. For one that is minimized, the first window looks after them.
    pub fn repaint_after(&self, wait: Duration) {
        let asleep = self.asleep.load(Ordering::Relaxed);
        let window = if asleep {
            ViewportId::ROOT
        } else {
            self.window
        };
        self.ctx.request_repaint_after_for(wait, window);
    }

    /// Opens something outside texpeek with `open`, on a thread of its own:
    /// that can take a while, as for a folder on a network drive. `what` is
    /// said if it fails, about `pdf`.
    pub fn open_outside(
        &self,
        pdf: &Path,
        what: String,
        open: impl FnOnce() -> Result<(), String> + Send + 'static,
    ) {
        let (tx, repaint, pdf) = (self.outcome_tx.clone(), self.ctx.clone(), pdf.to_owned());
        let window = self.window;
        // If the thread does not start, nothing opens.
        let _ = std::thread::Builder::new()
            .name("texpeek-open".into())
            .spawn(move || {
                let outcome = Outcome {
                    window,
                    pdf,
                    kind: ErrorKind::Outside,
                    result: open().map_err(|e| format!("Could not open {what}: {e}")),
                };
                if tx.send(outcome).is_ok() {
                    // The first window hears of it, and passes it on.
                    repaint.request_repaint_of(ViewportId::ROOT);
                }
            });
    }

    /// Shows the file `pdf` in the system's file manager.
    pub fn show_in_folder(&self, pdf: &Path) {
        let path = pdf.to_owned();
        self.open_outside(pdf, "the folder".into(), move || {
            platform::show_in_folder(&path)
        });
    }

    /// Loads a font for the outline's titles, if they need one.
    pub fn fonts_for(&mut self, ctx: &egui::Context, outline: &[outline::Entry]) {
        for e in outline {
            self.cjk.ensure_for(ctx, &e.title);
        }
    }

    /// The look of the page color chosen.
    pub fn look(&self) -> Look {
        self.settings.paper.look(self.settings.custom)
    }

    pub fn set_paper(&mut self, paper: Paper) {
        if paper == self.settings.paper {
            return;
        }
        if paper == Paper::Night {
            // To go back to when Night is switched off.
            self.settings.day = self.settings.paper;
            self.store.set(state::Setting::Day(self.settings.day));
        }
        self.settings.paper = paper;
        self.store.set(state::Setting::Paper(paper));
    }

    /// Sets the color of [`Paper::Custom`].
    pub fn set_custom(&mut self, color: [u8; 3]) {
        if color == self.settings.custom {
            return;
        }
        self.settings.custom = color;
        self.store.set(state::Setting::Custom(color));
    }

    /// Night on or off (Ctrl+I): off goes back to the color before it.
    pub fn toggle_night(&mut self) {
        if self.settings.paper == Paper::Night {
            self.set_paper(self.settings.day);
        } else {
            self.set_paper(Paper::Night);
        }
    }

    pub fn toggle_outline(&mut self) {
        self.settings.outline = !self.settings.outline;
        self.store
            .set(state::Setting::Outline(self.settings.outline));
    }

    /// The toolbar button that shows the page color and opens its menu.
    pub fn colors_button(&mut self, ui: &mut egui::Ui, chrome: &Chrome) {
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
        let popup = egui::Popup::default_response_id(&response);
        let open = egui::Popup::is_id_open(ui.ctx(), popup);
        let fill = if open {
            Some(chrome.on(chrome.bar))
        } else if response.is_pointer_button_down_on() {
            Some(chrome.pressed(chrome.bar))
        } else if response.hovered() {
            Some(chrome.hover(chrome.bar))
        } else {
            None
        };
        if let Some(fill) = fill {
            ui.painter().rect_filled(rect, 6.0, fill);
        }
        chrome::swatch(ui.painter(), rect.center(), 14.0, self.look(), chrome.text2);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Page colors"));
        egui::Popup::menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .gap(6.0)
            .frame(chrome.popup_frame(10, 6))
            .show(|ui| {
                // In a low window the menu scrolls.
                let height = ui.ctx().content_rect().bottom() - rect.bottom() - 32.0;
                egui::ScrollArea::vertical()
                    .max_height(height.max(80.0))
                    .min_scrolled_height(height.max(80.0))
                    .show(ui, |ui| self.colors_menu(ui, chrome));
            });
        if !open {
            response.on_hover_text("Page colors");
        }
    }

    /// The page colors to choose from: four ready-made ones, and one's own
    /// with a slider for each of red, green and blue.
    pub fn colors_menu(&mut self, ui: &mut egui::Ui, chrome: &Chrome) {
        ui.set_width(202.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
        let caption = chrome::caption(ui, "PAGE COLORS", chrome.text2);
        let at = pos2(head.left() + 8.0, head.center().y - caption.size().y / 2.0);
        ui.painter().galley(at, caption, chrome.text2);

        let body = egui::TextStyle::Body.resolve(ui.style());
        let mut chosen = None;
        for paper in Paper::PRESETS.into_iter().chain([Paper::Custom]) {
            if paper == Paper::Custom {
                chrome::menu_line(ui, chrome);
            }
            let current = paper == self.settings.paper;
            let look = paper.look(self.settings.custom);
            let row = chrome::menu_row(ui, chrome, 30.0, current, |painter, rect| {
                let y = rect.center().y;
                chrome::swatch(
                    painter,
                    pos2(rect.left() + 16.0, y),
                    16.0,
                    look,
                    chrome.text2,
                );
                painter.text(
                    pos2(rect.left() + 34.0, y),
                    egui::Align2::LEFT_CENTER,
                    paper.name(),
                    body.clone(),
                    chrome.text,
                );
                if current {
                    let at = pos2(rect.right() - 15.0, y);
                    chrome::paint_icon(painter, Icon::Check, at, 14.0, chrome.accent);
                } else if paper == Paper::Night {
                    painter.text(
                        pos2(rect.right() - 8.0, y),
                        egui::Align2::RIGHT_CENTER,
                        "Ctrl+I",
                        egui::FontId::proportional(11.0),
                        chrome.text2,
                    );
                }
            });
            if row.clicked() {
                chosen = Some(paper);
            }
        }
        if let Some(paper) = chosen {
            self.set_paper(paper);
        }
        if self.settings.paper != Paper::Custom {
            return;
        }
        let mut color = self.settings.custom;
        for (label, value) in ["R", "G", "B"].into_iter().zip(color.iter_mut()) {
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 26.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.add_space(8.0);
                    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 18.0), Sense::hover());
                    ui.painter().text(
                        rect.left_center(),
                        egui::Align2::LEFT_CENTER,
                        label,
                        chrome::small(),
                        chrome.text2,
                    );
                    let slider = ui.available_width() - 38.0 - 8.0 - 8.0;
                    chrome::channel_slider(ui, chrome, slider, value);
                    ui.style_mut().drag_value_text_style = egui::TextStyle::Small;
                    // A number counts once it is typed, not digit by digit.
                    ui.add_sized(
                        vec2(38.0, 22.0),
                        egui::DragValue::new(value)
                            .range(0..=255)
                            .speed(1.0)
                            .update_while_editing(false),
                    );
                },
            );
        }
        self.set_custom(color);
    }
}

impl Window {
    fn new(id: ViewportId, name: &str, tab: Tab, asleep: Asleep) -> Window {
        Window {
            id,
            name: name.to_owned(),
            #[cfg(windows)]
            handle: None,
            unborn: true,
            host: ViewportId::ROOT,
            veiled: 0,
            hidden: false,
            closing: false,
            asleep,
            used: 0,
            drawn: 0,
            size: SIZE,
            let_go: false,
            later: Vec::new(),
            tabs: vec![tab],
            active: 0,
            reveal: false,
            reveal_later: false,
            kept_width: None,
            wheel_was_before: false,
            strip_width: 0.0,
            strip_left: 0.0,
            show_when_ready: None,
            raise: false,
            title_shown: name.to_owned(),
            window_fitted: false,
            own_title: false,
            height_too_much: 0.0,
            dialog: None,
            default_command: Arc::default(),
            wheel: Wheel::default(),
            focused: false,
            menu: false,
        }
    }

    /// The tab shown.
    fn shown(&self) -> &Tab {
        &self.tabs[self.active]
    }

    /// Has the system move the window with the pointer, whose button is held.
    /// It holds the window at `at`.
    fn start_drag(&self, ctx: &egui::Context, at: Pos2) {
        #[cfg(windows)]
        if let Some(handle) = self.handle {
            let at = at * ctx.input_for(self.id, |i| i.pixels_per_point());
            crate::frame::moves(handle, (at.x.round() as i32, at.y.round() as i32));
        }
        #[cfg(not(windows))]
        let _ = at;
        ctx.send_viewport_cmd_to(self.id, ViewportCommand::StartDrag);
    }

    /// The window is there: has it be as texpeek's windows are. Nothing has
    /// been drawn in it yet.
    #[cfg(windows)]
    fn set_up(&mut self, ctx: &egui::Context, handle: Option<platform::Handle>) {
        self.handle = handle;
        let Some(handle) = handle else { return };
        let wake = |id| {
            let ctx = ctx.clone();
            Box::new(move || ctx.request_repaint_of(id))
        };
        let wakes = crate::frame::Wakes {
            // Nothing runs for a window that is minimized, but for the first
            // one, which looks after the others too.
            minimized: wake(ViewportId::ROOT),
            redraw: wake(self.id),
        };
        self.own_title = crate::frame::install(handle, self.asleep.clone(), wakes);
        platform::follow_pointer(handle);
    }

    /// What is drawn in a window before it comes up is not there any more
    /// when it does: it would be white until the next frame. So Windows shows
    /// a new one only once a frame has been drawn in it while it was up.
    fn unveil(&mut self, ctx: &egui::Context) {
        let Some(rest) = self.veiled.checked_sub(1) else {
            return;
        };
        self.veiled = rest;
        if rest > 0 {
            ctx.request_repaint();
        }
        #[cfg(windows)]
        if rest == 0
            && let Some(handle) = self.handle
        {
            platform::veil(handle, false);
        }
    }

    /// Names the window after what it shows, if that has changed.
    fn update_title(&mut self, sh: &mut Shared) {
        let title = self.shown().window_title();
        if title != self.title_shown {
            let ctx = &sh.ctx.clone();
            sh.cjk.ensure_for(ctx, &title);
            ctx.send_viewport_cmd_to(self.id, ViewportCommand::Title(title.clone()));
            self.title_shown = title;
        }
    }

    /// A turn of the wheel is spread over some frames. What is left of it
    /// when another tab is shown, or when the pointer leaves the card of a
    /// link, is not for the pages there now.
    fn ignore_old_wheel(&mut self, ctx: &egui::Context) {
        if !self.wheel_was_before {
            return;
        }
        ctx.input_mut(|i| {
            let turned = |e: &Event| matches!(e, Event::MouseWheel { .. } | Event::Zoom(_));
            let left = i.smooth_scroll_delta != Vec2::ZERO || i.zoom_delta() != 1.0;
            self.wheel_was_before = left && !i.events.iter().any(turned);
            if self.wheel_was_before {
                i.smooth_scroll_delta = Vec2::ZERO;
            }
        });
    }

    /// Shrinks the window once at startup if it does not fit on the screen.
    /// eframe limits the requested size to the monitor, but the title bar
    /// and the taskbar can still push the bottom of the window off screen,
    /// e.g. on 1080p laptops at 125-150% scaling.
    fn fit_window_to_screen(&mut self, ctx: &egui::Context) {
        if self.window_fitted {
            return;
        }
        let (monitor, outer, inner) = ctx.input(|i| {
            let v = i.viewport();
            (v.monitor_size, v.outer_rect, v.inner_rect)
        });
        let (Some(monitor), Some(outer), Some(inner)) = (monitor, outer, inner) else {
            return; // not known yet; try again next frame
        };
        self.window_fitted = true;
        let usable = monitor.y - TASKBAR;
        if monitor.y <= 1.0 || outer.height() <= usable {
            return;
        }
        let decoration = (outer.height() - inner.height()).max(0.0);
        let inner_h = (usable - decoration).max(240.0);
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(
            inner.width(),
            inner_h - self.height_too_much,
        )));
        // The window starts on the primary monitor, whose origin is (0, 0).
        if (0.0..monitor.y).contains(&outer.min.y) {
            let y = ((usable - inner_h - decoration) / 2.0).max(0.0);
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(outer.min.x, y)));
        }
    }
}

impl Core {
    /// `start` is what the command line asks for, and `more` the files to
    /// open behind that one; `messages` are the requests of texpeek
    /// processes started later. With `keeps_tabs`, the tabs of the texpeek
    /// before are there again, and these will be for the next one.
    fn new(
        cc: &eframe::CreationContext<'_>,
        (start, came): (instance::Request, Instant),
        more: Vec<PathBuf>,
        messages: Option<Inbox>,
        (store, mut settings): (state::Store, state::Settings),
        keeps_tabs: bool,
    ) -> Core {
        // Ctrl +/- zoom the document, not the whole UI.
        cc.egui_ctx.options_mut(|o| {
            o.zoom_with_keyboard = false;
        });
        update_input_options(&cc.egui_ctx);
        chrome::install(&cc.egui_ctx);
        fonts::install_ui_font(&cc.egui_ctx);
        cc.egui_ctx.all_styles_mut(|s| {
            // No darkening at the edges of the page view while scrolling.
            s.spacing.scroll.fade.strength = 0.0;
            // Rubber-banding checks an offset set from code against the
            // previous frame's content size. After a zoom-in near the end of
            // the document it would pull the view back by several pages.
            s.spacing.scroll.kinetic.rubber_band = false;
        });
        if let Some(inbox) = &messages {
            let ctx = cc.egui_ctx.clone();
            inbox.on_arrival(move || ctx.request_repaint_of(ViewportId::ROOT));
        }
        let ctx = cc.egui_ctx.clone();
        let (outcome_tx, outcome_rx) = mpsc::channel();
        if platform::elevated() {
            // Any program of the user can write that file (see `editor`).
            settings.inverse = None;
        }
        let asleep = Asleep::default();
        let sh = Shared {
            ctx: cc.egui_ctx.clone(),
            window: ViewportId::ROOT,
            asleep: asleep.clone(),
            searcher: Searcher::spawn(move || ctx.request_repaint_of(ViewportId::ROOT)),
            editor: start.editor.clone(),
            outcome_tx,
            cache: TileCache::new(DEFAULT_BUDGET),
            frame: 0,
            cjk: CjkFallback::default(),
            store,
            settings,
            recent: Recent::default(),
            ids: Arc::new(AtomicU64::new(1)),
            loading: false,
            no_zoom: false,
            asked: Vec::new(),
            keys_taken: false,
        };
        let mut first = Window::new(ViewportId::ROOT, "texpeek", Tab::new(&sh), asleep);
        first.unborn = false;
        first.tabs[0].shown_at = 1;
        #[cfg(windows)]
        first.set_up(&cc.egui_ctx, platform::Handle::of(cc));
        let mut core = Core {
            sh,
            windows: vec![first],
            made: 1,
            used: 0,
            shown: 1,
            drag: None,
            unheard: Vec::new(),
            closed: Vec::new(),
            kept: None,
            opened_at: None,
            messages,
            outcome_rx,
        };
        if keeps_tabs {
            if core.sh.settings.restore {
                core.restore_tabs();
            }
            core.kept = Some(core.sh.store.tabs_before().clone());
        }
        // The list is there by the time the window is.
        let ctx = &core.sh.ctx;
        core.sh.recent.files(&core.sh.store, ctx, ViewportId::ROOT);
        let (pdf, editor) = (pdf_of(&start.message), start.editor);
        core.handle_message(&cc.egui_ctx, start.message, came, true);
        core.note_editor(pdf, editor.clone());
        for path in more {
            core.show_file(0, path.clone(), false);
            core.note_editor(Some(path), editor.clone());
        }
        core
    }

    /// Has the tabs be there that were open when texpeek was last closed. A
    /// file is only opened once its tab is shown.
    fn restore_tabs(&mut self) {
        let before = self.sh.store.tabs_before().clone();
        let shown = before.files.get(before.shown).cloned();
        let files = recent::existing(before.files, TABS_WAIT);
        let mut tabs: Vec<Tab> = Vec::new();
        for path in files {
            if !tabs.iter().any(|t| t.is_for(&path)) {
                let mut tab = Tab::new(&self.sh);
                tab.put_off(&mut self.sh, path);
                tabs.push(tab);
            }
        }
        if tabs.is_empty() {
            return;
        }
        let at = tabs
            .iter()
            .position(|t| shown.as_ref().is_some_and(|s| t.is_for(s)));
        let first = &mut self.windows[0];
        first.active = at.unwrap_or(0);
        first.tabs = tabs;
        first.reveal = true;
        self.label_tabs();
    }

    /// Has the tabs that are open be remembered, to be there again at the
    /// next start. A file whose first page is still to be drawn is left out,
    /// but at the end (`all`): if it brings texpeek down, it is not to do so
    /// at every start.
    fn keep_tabs(&mut self, all: bool) {
        let Some(kept) = &self.kept else { return };
        let shown = self.windows[self.last_used()].shown().id;
        let mut tabs: Vec<(u64, &PathBuf)> = Vec::new();
        for win in self.windows.iter().filter(|w| !w.hidden) {
            for tab in &win.tabs {
                // One behind the others is not drawn, neither now nor at the
                // next start.
                let is_behind = tab.doc.is_some() && tab.id != win.shown().id;
                if let Some(path) = &tab.path
                    && (all || is_behind || tab.is_sound())
                    && self.sh.settings.restore
                {
                    tabs.push((tab.id, path));
                }
            }
        }
        let shown = tabs.iter().position(|(id, _)| *id == shown).unwrap_or(0);
        if kept.shown == shown && kept.files.iter().eq(tabs.iter().map(|(_, path)| *path)) {
            return;
        }
        let files = tabs.into_iter().map(|(_, path)| path.clone()).collect();
        let tabs = Tabs { files, shown };
        self.sh.store.set_tabs(tabs.clone());
        self.kept = Some(tabs);
    }

    /// The place of a window among the others.
    fn place_of(&self, id: ViewportId) -> Option<usize> {
        self.windows.iter().position(|w| w.id == id)
    }

    /// Has window `w` drawn again. Not one that is not there yet: egui would
    /// make one for it that has nothing to do with what is wanted here.
    fn wake(&self, w: usize) {
        let win = &self.windows[w];
        if !win.unborn {
            self.sh.ctx.request_repaint_of(win.id);
        }
    }

    /// The window used last, which is where files are opened from outside.
    fn last_used(&self) -> usize {
        let there = (0..self.windows.len()).filter(|&w| {
            let win = &self.windows[w];
            !win.hidden && !win.unborn && !win.closing
        });
        there.max_by_key(|&w| self.windows[w].used).unwrap_or(0)
    }

    /// The window that has the keyboard, if one of texpeek's has it.
    fn with_keyboard(&self, ctx: &egui::Context) -> Option<usize> {
        // While no frame is drawn, as in a minimized window, only the raw
        // input is up to date.
        ctx.input_for(ViewportId::ROOT, |i| {
            self.windows.iter().position(|w| {
                if w.id == ViewportId::ROOT {
                    return !w.hidden && i.raw.focused;
                }
                let known = i.raw.viewports.get(&w.id);
                known.and_then(|v| v.focused) == Some(true)
            })
        })
    }

    /// What follows is about the tabs of this window. As long as it is not
    /// there, the first one stands in for it.
    fn turn_to(&mut self, w: usize) {
        let win = &self.windows[w];
        self.sh.window = if win.unborn { ViewportId::ROOT } else { win.id };
        self.sh.asleep = win.asleep.clone();
    }

    /// The window and the place in it of the tab of `path`.
    fn tab_of(&self, path: &Path) -> Option<(usize, usize)> {
        let mut windows = self.windows.iter().enumerate();
        windows.find_map(|(w, win)| Some((w, win.tabs.iter().position(|t| t.is_for(path))?)))
    }

    /// Opens `path` in a new tab of window `w`, unless there is one for it
    /// in any window. With `front`, that one is brought to the front of its
    /// window. Returns where it is.
    fn show_file(&mut self, w: usize, path: PathBuf, front: bool) -> (usize, usize) {
        // Resolve relative paths now; the working directory could change later.
        let path = std::path::absolute(&path).unwrap_or(path);
        let (w, at) = match self.tab_of(&path) {
            Some((w, at)) => {
                self.turn_to(w);
                self.windows[w].tabs[at].retry(&mut self.sh);
                (w, at)
            }
            None => {
                self.turn_to(w);
                let win = &mut self.windows[w];
                if win.shown().path.is_some() {
                    win.tabs.push(Tab::new(&self.sh));
                }
                let at = win.tabs.len() - 1;
                win.tabs[at].open(&mut self.sh, path);
                self.label_tabs();
                (w, at)
            }
        };
        let win = &mut self.windows[w];
        if front && win.tabs[at].is_ready() {
            self.activate(w, at);
        } else if front {
            win.show_when_ready = Some(win.tabs[at].id);
        }
        self.wake(w);
        (w, at)
    }

    /// Opens files chosen together in window `w`: the first is shown, the
    /// others are behind it.
    fn show_files(&mut self, w: usize, paths: Vec<PathBuf>) {
        for (i, path) in paths.into_iter().enumerate() {
            let (there, _) = self.show_file(w, path, i == 0);
            if i == 0 && there != w {
                self.focus(there);
            }
        }
    }

    /// Brings a window to the front and gives it the keyboard.
    fn focus(&self, w: usize) {
        if self.windows[w].unborn {
            // It has just been dragged out, and gets it anyway.
            return;
        }
        let (ctx, id) = (&self.sh.ctx, self.windows[w].id);
        ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
    }

    /// Names the tabs. Which name one has depends on the others, also on
    /// those in other windows: the taskbar shows them side by side.
    fn label_tabs(&mut self) {
        let tabs = self.windows.iter().flat_map(|w| &w.tabs);
        let paths: Vec<&Path> = tabs.filter_map(|t| t.path.as_deref()).collect();
        let labels = strip::labels(&paths);
        // Without a path a tab has no label.
        let tabs = self.windows.iter_mut().flat_map(|w| &mut w.tabs);
        for (tab, label) in tabs.filter(|t| t.path.is_some()).zip(labels) {
            tab.label = label;
        }
    }

    /// Brings the tab at `at` to the front of window `w`.
    fn activate(&mut self, w: usize, at: usize) {
        let win = &mut self.windows[w];
        win.show_when_ready = None;
        if at != win.active {
            win.tabs[win.active].leave(&mut self.sh);
            win.active = at;
            self.entered(w);
        }
    }

    /// What is to be done when another tab has become the active one.
    fn entered(&mut self, w: usize) {
        self.shown += 1;
        let win = &mut self.windows[w];
        let tab = &mut win.tabs[win.active];
        tab.enter(&self.sh);
        if let Some(path) = tab.path.clone().filter(|_| tab.is_put_off()) {
            tab.open(&mut self.sh, path);
        }
        tab.shown_at = self.shown;
        win.reveal = true;
        win.wheel_was_before = true;
        let ctx = &self.sh.ctx;
        // A menu or a text box belongs to the tab before. Those that egui
        // knows of here are the ones of the window that is being drawn.
        if ctx.viewport_id() == win.id {
            egui::Popup::close_all(ctx);
            ctx.memory_mut(|m| m.stop_text_input());
        }
        self.wake(w);
    }

    /// The row at the top: the menu, the strip of tabs, and what is done
    /// there.
    fn show_top(&mut self, w: usize, ui: &mut egui::Ui, chrome: &Chrome) {
        let row = Row::new(ui.max_rect(), self.windows[w].own_title);
        egui::Panel::top("top")
            .exact_size(strip::STRIP)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.fill(chrome.track))
            .show(ui, |ui| {
                ui.expand_to_include_rect(row.bar);
                if let Some(title) = &row.title {
                    top::show_title(ui, chrome, title);
                }
                let (sh, win) = (&mut self.sh, &self.windows[w]);
                let files = match win.menu {
                    true => sh.recent.files(&sh.store, ui.ctx(), win.id),
                    false => sh.recent.known(),
                };
                for path in files.iter().filter(|_| win.menu) {
                    sh.cjk.ensure_for(ui.ctx(), &path.to_string_lossy());
                }
                let restores = sh.settings.restore;
                let choice = top::show_menu(ui, chrome, row.menu, &files, restores);
                if let Some(choice) = choice {
                    self.choose(w, choice);
                }
                let room = egui::UiBuilder::new().max_rect(row.tabs);
                self.show_strip(w, &mut ui.new_child(room), chrome);
            });
        #[cfg(windows)]
        {
            let win = &self.windows[w];
            let n = win.tabs.iter().filter(|t| t.path.is_some()).count();
            let width = win.kept_width.map(|(width, _)| width);
            let width = width.unwrap_or_else(|| strip::tab_width(row.tabs.width(), n));
            let right = row.tabs.left() + strip::width_of(n, width);
            let tabs = row.tabs.with_max_x(right.min(row.tabs.right()));
            if let Some(handle) = win.handle {
                let takes_tabs = win.dialog.is_none();
                crate::frame::set_row(handle, &row, tabs, ui.pixels_per_point(), takes_tabs);
            }
        }
    }

    /// Does what was chosen in the menu.
    fn choose(&mut self, w: usize, choice: top::Choice) {
        match choice {
            top::Choice::Open(path) => self.sh.asked.push(Action::Open(vec![path])),
            top::Choice::RestoreTabs(on) => {
                self.sh.settings.restore = on;
                self.sh.store.set(state::Setting::Restore(on));
            }
            top::Choice::InverseSearch => {
                // Finding VS Code can take a moment.
                let editor = self.editor_without_setting(self.windows[w].shown().path.as_deref());
                let found = Arc::new(OnceLock::new());
                let win = &mut self.windows[w];
                win.dialog = Some(Dialog::inverse_search(self.sh.settings.inverse.as_deref()));
                win.default_command = Arc::clone(&found);
                let ctx = self.sh.ctx.clone();
                std::thread::spawn(move || {
                    let _ = found.set(editor.in_use());
                    // The first window hears of it: this one may be gone.
                    ctx.request_repaint_of(ViewportId::ROOT);
                });
            }
            top::Choice::Shortcuts => self.windows[w].dialog = Some(Dialog::Shortcuts),
            top::Choice::Web(address) => {
                let open = move || platform::open_in_browser(address);
                self.sh
                    .open_outside(Path::new(""), address.to_owned(), open);
            }
        }
        // It takes the keyboard from the menu, and from the pages.
        self.sh.ctx.request_repaint();
    }

    /// What is shown over the window.
    fn show_dialog(&mut self, w: usize, ctx: &egui::Context, chrome: &Chrome) {
        let win = &mut self.windows[w];
        let Some(dialog) = &mut win.dialog else {
            return;
        };
        let Some(done) = dialog.show(ctx, chrome, win.default_command.get()) else {
            return;
        };
        win.dialog = None;
        ctx.memory_mut(|m| m.stop_text_input());
        if let Done::Inverse(command) = done {
            let change = state::Setting::Inverse(command);
            self.sh.settings.apply(change.clone());
            self.sh.store.set(change);
        }
        ctx.request_repaint();
    }

    /// The strip of tabs, and what is done there.
    fn show_strip(&mut self, w: usize, ui: &mut egui::Ui, chrome: &Chrome) {
        let guest = self.guest(w).map(|(from, x)| {
            let label = self.windows[from].tabs[0].label.clone();
            (label, x)
        });
        let guest = guest.as_ref();
        let guest = guest.map(|(label, x)| strip::Guest { label, x: *x });
        let win = &mut self.windows[w];
        let room = ui.max_rect();
        let width = std::mem::replace(&mut win.strip_width, room.width());
        let resized = width != win.strip_width;
        let (in_use, wheeled) = ui.input(|i| {
            let over = i.pointer.hover_pos().is_some_and(|p| p.y < room.bottom());
            let wheeled = over && i.smooth_scroll_delta() != Vec2::ZERO;
            (over || i.pointer.any_down(), wheeled)
        });
        if wheeled {
            // Where it was scrolled to by hand, it stays.
            win.reveal_later = false;
        } else if !in_use {
            win.reveal |= std::mem::take(&mut win.reveal_later);
        }
        let n = win.tabs.len();
        win.kept_width
            .take_if(|(_, left)| !in_use || resized || n > *left);
        let tab_width = match win.kept_width {
            Some((width, _)) if guest.is_none() => width,
            _ => strip::tab_width(win.strip_width, n + usize::from(guest.is_some())),
        };
        let reveal = std::mem::take(&mut win.reveal) || resized;
        let items = win.tabs.iter().filter_map(|t| {
            Some(strip::Item {
                id: t.id,
                path: t.path.as_deref()?,
                label: &t.label,
            })
        });
        let items: Vec<strip::Item> = items.collect();
        if items.is_empty() && guest.is_none() {
            return;
        }
        let shown = strip::show(ui, chrome, &items, guest, tab_width, win.active, reveal);
        win.strip_left = shown.left;
        let Some(action) = shown.action else { return };
        let ids: Vec<u64> = items.iter().map(|t| t.id).collect();
        match action {
            strip::Action::Show(at) => self.activate(w, at),
            strip::Action::Close(at) => self.close_tabs(w, |t| t.id == ids[at]),
            strip::Action::CloseOthers(at) => self.close_tabs(w, |t| t.id != ids[at]),
            strip::Action::ShowInFolder(at) => self.sh.show_in_folder(items[at].path),
            strip::Action::CopyPath(at) => ui.copy_text(items[at].path.display().to_string()),
            strip::Action::Move(from, to) => {
                let tab = win.tabs.remove(from);
                win.tabs.insert(to, tab);
                let shown = ids[win.active];
                let at = win.tabs.iter().position(|t| t.id == shown);
                win.active = at.unwrap_or(win.active);
                // At the edge there is more to come.
                win.reveal = true;
            }
            strip::Action::TakeOut { tab, along } => self.take_out(w, tab, along, ui.ctx()),
            strip::Action::MoveWindow => {
                let at = ui.input(|i| i.pointer.press_origin());
                if let Some(at) = at.filter(|_| platform::button_held() != Some(false)) {
                    win.start_drag(ui.ctx(), at);
                    win.let_go = true;
                }
            }
        }
        let win = &mut self.windows[w];
        match action {
            strip::Action::Move(..) => {}
            strip::Action::Close(_) => {
                win.kept_width = Some((tab_width, win.tabs.len()));
                win.reveal_later |= std::mem::take(&mut win.reveal);
            }
            _ => win.reveal_later |= std::mem::take(&mut win.reveal),
        }
        // This frame shows the strip as it was.
        ui.ctx().request_repaint();
    }

    /// Goes to the tab `step` places further on, and round at the ends.
    fn step_tab(&mut self, w: usize, step: isize) {
        let win = &self.windows[w];
        let n = win.tabs.len() as isize;
        self.activate(w, (win.active as isize + step).rem_euclid(n) as usize);
    }

    /// Whether window `w` is the only one there is to be seen.
    fn is_only(&self, w: usize) -> bool {
        let mut others = self.windows.iter().enumerate();
        others.all(|(i, win)| i == w || win.hidden)
    }

    /// Closes the tabs that `gone` picks. If the one shown is among them,
    /// the one shown before it is next. A window closes with its last tab,
    /// unless it is the only one: that is left without a file.
    fn close_tabs(&mut self, w: usize, gone: impl Fn(&Tab) -> bool) {
        if !self.is_only(w) && self.windows[w].tabs.iter().all(&gone) {
            // Once this frame is drawn: it would be seen without the tab.
            self.windows[w].closing = true;
            return;
        }
        let win = &mut self.windows[w];
        let shown = win.shown().id;
        for mut tab in win.tabs.extract_if(.., |t| gone(t)) {
            tab.note_position(&mut self.sh, true);
            self.sh.cache.forget_docs(&tab.docs().collect::<Vec<_>>());
            self.closed.extend(tab.path.take());
        }
        if win.tabs.is_empty() {
            win.tabs.push(Tab::new(&self.sh));
        }
        self.label_tabs();
        self.show_next(w, shown);
    }

    /// After tabs have gone from a window: the one shown, `shown`, stays so.
    /// If it is gone, the one shown before it is next.
    fn show_next(&mut self, w: usize, shown: u64) {
        let win = &mut self.windows[w];
        if let Some(at) = win.tabs.iter().position(|t| t.id == shown) {
            win.active = at;
            return;
        }
        // Of those never shown, the one next to it.
        let was = win.active;
        let next = win.tabs.iter().enumerate();
        let next = next.max_by_key(|(i, t)| (t.shown_at, Reverse(i.abs_diff(was))));
        win.active = next.map_or(0, |(i, _)| i);
        self.entered(w);
    }

    /// Closes a window with its tabs. eframe ends the program with the first
    /// one: as long as there are others, that is only put out of sight, and
    /// the last of them takes it along.
    fn close_window(&mut self, w: usize) {
        #[cfg(windows)]
        if let Some(handle) = self.windows[w].handle {
            crate::frame::closed(handle);
        }
        let id = self.windows[w].id;
        if w > 0 && self.windows.iter().any(|win| win.host == id) {
            // The other one would go with it. The first window is to take
            // that over before.
            self.windows[w].closing = true;
            self.sh.ctx.request_repaint_of(ViewportId::ROOT);
            return;
        }
        if self.is_only(w) {
            // These are the ones for the next start.
            self.keep_tabs(true);
            self.kept = None;
        }
        self.turn_to(w);
        for mut tab in std::mem::take(&mut self.windows[w].tabs) {
            tab.without_window();
            tab.note_position(&mut self.sh, true);
            self.sh.cache.forget_docs(&tab.docs().collect::<Vec<_>>());
            self.closed.extend(tab.path.take());
        }
        self.drag.take_if(|d| d.from == id || d.to == id);
        let ctx = self.sh.ctx.clone();
        // It goes once the first window has been drawn without it, which may
        // take a moment, or longer if that is minimized.
        ctx.send_viewport_cmd_to(id, ViewportCommand::Visible(false));
        if w == 0 {
            let first = &mut self.windows[0];
            first.tabs.push(Tab::new(&self.sh));
            first.active = 0;
            first.dialog = None;
            first.closing = false;
            first.hidden = true;
        } else {
            self.windows.remove(w);
        }
        self.label_tabs();
        if self.windows.iter().all(|w| w.hidden) {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
        }
        // The names of their tabs may be others now.
        for w in 0..self.windows.len() {
            self.wake(w);
        }
    }

    /// Makes a window for a tab that is dragged off the strip of window `w`,
    /// held `along` its width from 0 to 1.
    fn take_out(&mut self, w: usize, at: usize, along: f32, ctx: &egui::Context) {
        let from = &mut self.windows[w];
        let shown = from.shown().id;
        let mut tab = from.tabs.remove(at);
        // What the pointer had to do with the pages there is over.
        tab.leave(&mut self.sh);
        tab.without_window();
        from.show_when_ready.take_if(|id| *id == tab.id);
        self.made += 1;
        let name = format!("texpeek window {}", self.made);
        let id = ViewportId::from_hash_of(&name);
        let size = from.size;
        self.show_next(w, shown);

        let mut win = Window::new(id, &name, tab, Asleep::default());
        win.size = size;
        win.window_fitted = true;
        win.host = self.windows[w].id;
        self.windows.push(win);
        let new = self.windows.len() - 1;
        self.entered(new);
        self.windows[new].wheel_was_before = false;
        self.drag = Some(Drag {
            from: self.windows[w].id,
            to: id,
            along,
            pointer: pointer_on_screen(ctx, self.windows[w].id),
            elsewhere: 0,
        });
    }

    /// Where window `w` is held, if it is moved by its only tab and that is
    /// over the strip of another one. Only Windows says so: elsewhere a tab
    /// cannot go into another window.
    fn over(&self, w: usize) -> Option<Over> {
        #[cfg(test)]
        return tests::held_over(self.windows[w].id);
        #[cfg(all(windows, not(test)))]
        {
            let over = crate::frame::over(self.windows[w].handle?)?;
            let mut there = self.windows.iter();
            let window = there.find(|win| win.handle == Some(over.window));
            let window = window.map(|win| win.id);
            let ppp = window.map(|id| self.sh.ctx.input_for(id, |i| i.pixels_per_point()));
            Some(Over {
                window,
                x: over.x as f32 / ppp.unwrap_or(1.0),
                let_go: over.let_go,
            })
        }
        #[cfg(not(any(windows, test)))]
        {
            let _ = w;
            None
        }
    }

    /// What [`Core::over`] says of window `w` is over. If it stays it is seen
    /// again.
    fn not_over(&self, w: usize, stays: bool) {
        #[cfg(test)]
        tests::settle(self.windows[w].id, stays);
        #[cfg(all(windows, not(test)))]
        if let Some(handle) = self.windows[w].handle {
            crate::frame::settle(handle, stays);
        }
        #[cfg(not(any(windows, test)))]
        let _ = (w, stays);
    }

    /// The window whose tab is held over the strip of window `w`, and where
    /// in the content of `w` the pointer is.
    fn guest(&self, w: usize) -> Option<(usize, f32)> {
        let id = self.windows[w].id;
        (0..self.windows.len()).find_map(|from| {
            let over = self.over(from)?;
            (over.window == Some(id)).then_some((from, over.x))
        })
    }

    /// Has the tabs go into other windows that were let go of over the strips
    /// of those. Before a frame of any window: which one is next is up to the
    /// system.
    fn settle(&mut self) {
        let find = |core: &Core| {
            (0..core.windows.len())
                .find_map(|w| Some((w, core.over(w).filter(|over| over.let_go)?)))
        };
        while let Some((w, over)) = find(self) {
            let to = over.window.and_then(|id| self.place_of(id));
            let is_there = |win: &Window| !win.hidden && !win.closing;
            let to = to.filter(|&to| to != w && is_there(&self.windows[to]));
            // Another file may have been opened in it in the meantime.
            let stays = to.is_none() || self.windows[w].tabs.len() > 1;
            self.not_over(w, stays);
            if let Some(to) = to {
                self.take_in(w, to, over.x);
            }
        }
    }

    /// Moves the first tab of window `w` into window `to`, to where it is
    /// held at `x`. A window closes with its last tab.
    fn take_in(&mut self, w: usize, to: usize, x: f32) {
        self.drag = None;
        self.turn_to(w);
        let from = &mut self.windows[w];
        let shown = from.shown().id;
        let mut tab = from.tabs.remove(0);
        tab.leave(&mut self.sh);
        tab.without_window();
        from.show_when_ready.take_if(|id| *id == tab.id);
        let is_empty = from.tabs.is_empty();
        if is_empty {
            from.tabs.push(Tab::new(&self.sh));
            from.active = 0;
        } else {
            self.show_next(w, shown);
        }

        self.turn_to(to);
        tab.move_to_window(&self.sh);
        let win = &mut self.windows[to];
        if win.shown().path.is_none() {
            // No file was open in it.
            win.tabs = vec![tab];
            win.show_when_ready = None;
            self.entered(to);
        } else {
            let n = win.tabs.len();
            let width = strip::tab_width(win.strip_width, n + 1);
            let at = strip::place(x, win.strip_left, width, n);
            win.tabs.insert(at, tab);
            win.active += usize::from(at <= win.active);
            self.activate(to, at);
        }
        self.label_tabs();
        // While texpeek still has the keyboard.
        self.focus(to);
        if is_empty {
            self.close_window(w);
        }
    }

    /// Where the pointer is to hold window `w`, whose content is as large as
    /// this: by the tab that is dragged.
    fn grip(&self, w: usize, size: Vec2) -> Option<Pos2> {
        let content = Rect::from_min_size(Pos2::ZERO, size);
        let row = Row::new(content, self.windows[w].own_title);
        Some(strip::grip(row.tabs, self.drag.as_ref()?.along))
    }

    /// Where window `w` has to be for that, as far as the system says where
    /// windows are.
    fn under_pointer(&self, w: usize, ctx: &egui::Context) -> Option<Pos2> {
        let pointer = self.drag.as_ref()?.pointer?;
        let win = &self.windows[w];
        let (inner, outer) = ctx.input(|i| {
            let known = i.raw.viewports.get(&win.id)?;
            Some((known.inner_rect?, known.outer_rect?))
        })?;
        let mut edge = inner.min - outer.min;
        if win.own_title {
            // It may have been taken away since.
            edge.y = 0.0;
        }
        let grip = self.grip(w, inner.size())?;
        let ppp = ctx.input_for(win.id, |i| i.pixels_per_point());
        Some(pointer / ppp - grip.to_vec2() - edge)
    }

    /// In the window a tab was dragged out of, and in the new one, since it
    /// can be long until the old one is drawn again: has the new one go along
    /// with the pointer. As soon as it can, Windows takes that over: it knows what
    /// else is to happen at the edges of the screen. So does a system on which
    /// a window cannot be moved in another way (Wayland). On X11 it would go
    /// on moving the window if the button had just been let go.
    fn lead(&mut self, w: usize, ctx: &egui::Context) {
        let id = self.windows[w].id;
        let Some(drag) = self.drag.as_mut().filter(|d| [d.from, d.to].contains(&id)) else {
            return;
        };
        let (from, to) = (drag.from, drag.to);
        let (down, released) = ctx.input_for(from, |i| {
            (i.pointer.primary_down(), i.pointer.primary_released())
        });
        let held = down && platform::button_held().unwrap_or(drag.elsewhere < LET_GO);
        // It may have been let go of further on. Where the system says where
        // the pointer is, that was just now.
        let at = if held || released {
            pointer_on_screen(ctx, from)
        } else {
            platform::pointer()
        };
        drag.pointer = at.or(drag.pointer);
        let (Some(old), Some(new)) = (self.place_of(from), self.place_of(to)) else {
            self.drag = None;
            return;
        };
        let at = self.under_pointer(new, ctx);
        if let Some(at) = at {
            ctx.send_viewport_cmd_to(to, ViewportCommand::OuterPosition(at));
        }
        let focused = ctx.input(|i| i.raw.viewports.get(&to).and_then(|v| v.focused));
        if !held {
            #[cfg(windows)]
            let is_over = self.windows[new].handle.is_some_and(crate::frame::let_go);
            #[cfg(not(windows))]
            let is_over = false;
            if !is_over {
                ctx.send_viewport_cmd_to(to, ViewportCommand::Focus);
            }
        } else if at.is_some() && !cfg!(windows) {
            // The next move of the pointer brings the next frame.
            return;
        } else if focused == Some(true) && self.windows[new].veiled == 0 {
            // While the system moves it, frames may be few.
            let win = &self.windows[new];
            let size = ctx.input_for(to, |i| i.content_rect().size());
            win.start_drag(ctx, self.grip(new, size).unwrap_or_default());
        } else {
            // It is the new one that is waited for: drawn over and over
            // again, the old one could keep it from being drawn at all.
            ctx.request_repaint_of(to);
            return;
        }
        self.drag = None;
        if down {
            // It may never hear that the button is let go of: the new window
            // was in the way.
            self.windows[old].let_go = true;
            ctx.request_repaint_of(from);
        }
    }

    /// Opens the tab closed last again, in window `w`.
    fn reopen(&mut self, w: usize) {
        while let Some(path) = self.closed.pop() {
            if self.tab_of(&path).is_none() {
                self.show_file(w, path, true);
                return;
            }
        }
    }

    /// `came` is when the request came. With `first`, it is that of the
    /// command line, and the window is not up yet.
    fn handle_message(&mut self, ctx: &egui::Context, msg: Message, came: Instant, first: bool) {
        match msg {
            Message::Activate => {
                if !first {
                    self.focus(self.last_used());
                } else if self.windows[0].shown().is_put_off() {
                    self.entered(0);
                }
            }
            Message::Open { pdf } => {
                // When it is handled does not count: several may have come
                // before the window was up.
                let last = self.opened_at.replace(came);
                let together =
                    last.is_some_and(|last| came.saturating_duration_since(last) < TOGETHER);
                let (w, _) = self.show_file(self.last_used(), pdf, !together);
                if !first && !together {
                    self.focus(w);
                }
            }
            Message::Forward { pdf, tex, line } => {
                // LaTeX Workshop can be told to search after every build,
                // which looks the same as a search the user asked for.
                // Someone who reads another document here by then goes on
                // reading it: it is not covered by another tab, nor by
                // another window.
                let reads = self.with_keyboard(ctx).filter(|&w| {
                    let shown = self.windows[w].shown();
                    !first && shown.path.is_some() && !shown.is_for(&pdf)
                });
                let there = self.tab_of(&pdf).map_or(self.last_used(), |(w, _)| w);
                let (w, at) = self.show_file(there, pdf.clone(), reads != Some(there));
                // Show the result, but leave the keyboard to the editor.
                self.windows[w].raise = !first && reads.is_none_or(|r| r == w);
                self.windows[w].tabs[at].last_forward = Some(ForwardAsked {
                    at: Instant::now(),
                    tex: tex.clone(),
                    line,
                    shown: false,
                });
                self.sh.searcher.send(Query::Forward { pdf, tex, line });
            }
        }
    }

    /// Remembers which editor asked for `pdf`: two of them can be in use,
    /// each with documents of its own.
    fn note_editor(&mut self, pdf: Option<PathBuf>, editor: Editor) {
        if let Some((w, at)) = pdf.and_then(|pdf| self.tab_of(&pdf)) {
            // The command is the same for all.
            self.windows[w].tabs[at].editor.update(Editor {
                command: None,
                ..editor
            });
        }
    }

    /// The editor to show the source of `pdf` in.
    fn editor_of(&self, pdf: &Path) -> Editor {
        let mut editor = self.editor_without_setting(Some(pdf));
        if let Some(command) = &self.sh.settings.inverse {
            // Set in the window, it counts for more than the command line.
            editor.command = Some(command.into());
        }
        editor
    }

    /// The same as long as no command is set in the window.
    fn editor_without_setting(&self, pdf: Option<&Path>) -> Editor {
        let mut editor = self.sh.editor.clone();
        let own = pdf.and_then(|pdf| self.tab_of(pdf));
        let own = own.map(|(w, at)| &self.windows[w].tabs[at].editor);
        // An AppImage is somewhere else each time it runs.
        if let Some(own) = own.filter(|e| e.launched_by.as_ref().is_some_and(|p| p.is_file())) {
            editor.update(own.clone());
        }
        editor
    }

    /// Runs `f` on the tab of `pdf`, if it is still there, and has its
    /// window drawn again.
    fn with_tab_of(&mut self, pdf: &Path, f: impl FnOnce(&mut Tab, &mut Shared)) {
        if let Some((w, at)) = self.tab_of(pdf) {
            self.with_tab(w, at, f);
        }
    }

    fn with_tab(&mut self, w: usize, at: usize, f: impl FnOnce(&mut Tab, &mut Shared)) {
        self.turn_to(w);
        f(&mut self.windows[w].tabs[at], &mut self.sh);
        self.wake(w);
    }

    fn process_messages(&mut self, ctx: &egui::Context) {
        while let Some((at, req)) = self.messages.as_ref().and_then(Inbox::try_recv) {
            self.sh.editor.update(req.editor.clone());
            let pdf = pdf_of(&req.message);
            self.handle_message(ctx, req.message, at, false);
            self.note_editor(pdf, req.editor);
        }
        // What is about a tab closed meanwhile is dropped.
        while let Some(answer) = self.sh.searcher.try_recv() {
            match answer {
                Answer::Forward { pdf, result } => {
                    self.with_tab_of(&pdf, |tab, sh| tab.forward_found(sh, result));
                }
                Answer::Inverse { pdf, result } => {
                    let started = match result {
                        Ok(None) => {
                            // Not one of LaTeX's: a double click is for the
                            // word there, as in other viewers.
                            self.with_tab_of(&pdf, |tab, _| tab.select_word());
                            Ok(())
                        }
                        Ok(Some(source)) => {
                            let tx = self.sh.outcome_tx.clone();
                            let repaint = ctx.clone();
                            let about = pdf.clone();
                            let report = move |r: Result<(), String>| {
                                let outcome = Outcome {
                                    window: ViewportId::ROOT,
                                    pdf: about.clone(),
                                    kind: ErrorKind::Sync,
                                    result: r.map_err(|e| format!("Inverse search: {e}")),
                                };
                                if tx.send(outcome).is_ok() {
                                    repaint.request_repaint_of(ViewportId::ROOT);
                                }
                            };
                            self.editor_of(&pdf)
                                .open(source.file, source.line, source.column, report)
                                .map_err(|e| format!("Inverse search: {e}"))
                        }
                        Err(e) => Err(format!("SyncTeX: {e}")),
                    };
                    if let Err(e) = started {
                        self.with_tab_of(&pdf, |tab, sh| tab.report(sh, ErrorKind::Sync, e, None));
                    }
                }
            }
        }
        while let Ok(outcome) = self.outcome_rx.try_recv() {
            let Outcome { pdf, kind, .. } = outcome;
            // What does not open is said where it is seen: the menu may
            // have been that of a tab in the background.
            let at = match kind {
                ErrorKind::Outside => {
                    let w = self.place_of(outcome.window);
                    w.map(|w| (w, self.windows[w].active))
                }
                _ => self.tab_of(&pdf),
            };
            let Some((w, at)) = at else {
                continue;
            };
            self.with_tab(w, at, |tab, sh| match outcome.result {
                Ok(()) if kind == ErrorKind::Sync => tab.clear_sync_error(),
                Ok(()) => tab.clear_outside_error(),
                Err(e) => tab.report(sh, kind, e, Some(&pdf)),
            });
        }
    }

    fn open_dialog(&mut self, w: usize) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("PDF", &["pdf", "PDF"])
            .add_filter("All files", &["*"]);
        let path = self.windows[w].shown().path.as_ref();
        if let Some(dir) = path.and_then(|p| p.parent()) {
            dialog = dialog.set_directory(dir);
        }
        if let Some(paths) = dialog.pick_files() {
            self.show_files(w, paths);
        }
    }

    /// Does what was asked for while the window was drawn.
    fn run_asked(&mut self, w: usize, ctx: &egui::Context) {
        for action in std::mem::take(&mut self.sh.asked) {
            match action {
                Action::Open(paths) => self.show_files(w, paths),
                Action::OpenDialog => self.open_dialog(w),
            }
            // Nothing else may bring a frame that shows it.
            ctx.request_repaint();
        }
    }

    /// The files dropped on the window, and the keys that are not about the
    /// document shown.
    fn handle_input(&mut self, w: usize, ctx: &egui::Context) {
        let dropped = ctx.input(|i| {
            let files = i.raw.dropped_files.iter();
            files.map(|f| f.path().to_path_buf()).collect::<Vec<_>>()
        });
        if !dropped.is_empty() {
            self.sh.asked.push(Action::Open(pdfs_of(dropped)));
        }
        if self.windows[w].dialog.is_some() {
            // The keys are for it.
            return;
        }
        // The keys are taken before a text box sees them: Ctrl+W deletes a
        // word there.
        let mut close = false;
        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                Event::Key {
                    key: Key::W | Key::F4,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } if modifiers.matches_exact(Modifiers::COMMAND) => {
                    // Held down, it closes one tab, not one after another.
                    close |= !repeat;
                    false
                }
                _ => true,
            });
        });
        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        let control_shift = Modifiers::CTRL | Modifiers::SHIFT;
        let command_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        if pressed(Modifiers::COMMAND, Key::O) {
            self.sh.asked.push(Action::OpenDialog);
        }
        if pressed(Modifiers::COMMAND, Key::I) {
            self.sh.toggle_night();
        }
        if pressed(command_shift, Key::T) {
            self.reopen(w);
        }
        // With Shift first: without it, a key is taken with Shift too.
        if pressed(control_shift, Key::Tab) || pressed(Modifiers::COMMAND, Key::PageUp) {
            self.step_tab(w, -1);
        } else if pressed(Modifiers::CTRL, Key::Tab) || pressed(Modifiers::COMMAND, Key::PageDown) {
            self.step_tab(w, 1);
        }
        if close {
            let shown = self.windows[w].shown();
            if shown.path.is_none() {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else {
                let id = shown.id;
                self.close_tabs(w, |t| t.id == id);
            }
        }
    }

    /// Runs on what comes from the system for a window, before egui sees it.
    ///
    /// If the first window is not drawn for a while, eframe lets it do only
    /// what [`Core::logic`] does. egui does not see then what has come, and
    /// eframe adds it to what comes next, for whatever window that is.
    fn before(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if input.events.starts_with(&self.unheard) {
            input.events.drain(..self.unheard.len());
        }
        let is_root = input.viewport_id == ViewportId::ROOT;
        if let Some(w) = self.place_of(input.viewport_id) {
            let later = &mut self.windows[w].later;
            input.events.splice(0..0, std::mem::take(later));
            let heard: &[Event] = if is_root { &self.unheard } else { &[] };
            if let Some(at) = moves_after_press(heard, &input.events) {
                *later = input.events.split_off(at);
            }
        }
        self.look_at(ctx, input);
        if is_root {
            // Until `draw`.
            self.unheard.append(&mut input.events);
            input.events.clone_from(&self.unheard);
        }
    }

    fn look_at(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let id = input.viewport_id;
        let Some(w) = self.place_of(id) else { return };
        let pressed = |e: &Event| matches!(e, Event::PointerButton { pressed: true, .. });
        let drag = self.drag.take_if(|_| input.events.iter().any(pressed));
        let win = &mut self.windows[w];
        // Pressed again, it must have been let go of.
        win.let_go |= drag.is_some_and(|d| d.from == id);
        if std::mem::take(&mut win.let_go) {
            let release = Event::PointerButton {
                pos: ctx.input_for(id, |i| i.pointer.latest_pos().unwrap_or_default()),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            };
            // Before what has come since: that may be the next press.
            input.events.splice(0..0, [release, Event::PointerGone]);
        }
        let moved = |e: &Event| matches!(e, Event::PointerMoved(_));
        if let Some(drag) = &mut self.drag
            && input.events.iter().any(moved)
        {
            if drag.from == id {
                drag.elsewhere = 0;
            } else if drag.to == id && drag.elsewhere < LET_GO {
                drag.elsewhere += 1;
                if drag.elsewhere == LET_GO {
                    self.sh.ctx.request_repaint_of(drag.from);
                }
            }
        }
        let win = &mut self.windows[w];
        // Where the pointer is after what has come.
        let moved = input.events.iter().rev().find_map(|e| match e {
            Event::PointerMoved(p) => Some(*p),
            _ => None,
        });
        let at = moved.or_else(|| ctx.input_for(id, |i| i.pointer.hover_pos()));
        let free = win.dialog.is_none() && !win.menu;
        if free && at.is_some_and(|p| win.shown().is_on_pages(p)) {
            let next = ctx.input_for(id, |i| i.time + f64::from(i.predicted_dt));
            win.wheel
                .turn(input.time.unwrap_or(next), &mut input.events);
        }
    }

    /// Takes in what has come for the tabs of a window, and does what the
    /// time has come for.
    fn tend(&mut self, w: usize) {
        self.turn_to(w);
        for tab in &mut self.windows[w].tabs {
            tab.process_replies(&mut self.sh);
        }
        if let Some(id) = self.windows[w].show_when_ready {
            let win = &mut self.windows[w];
            match win.tabs.iter().position(|t| t.id == id) {
                Some(at) if win.tabs[at].is_ready() => self.activate(w, at),
                Some(_) => {}
                None => win.show_when_ready = None,
            }
        }
        let win = &mut self.windows[w];
        for tab in &mut win.tabs {
            tab.tick(&mut self.sh);
        }
        win.update_title(&mut self.sh);
        self.note_position(w);
    }

    /// Notes where the document shown in a window is being read. Where the
    /// others were was noted when they were left.
    fn note_position(&mut self, w: usize) {
        let win = &mut self.windows[w];
        if let Some(wait) = win.tabs[win.active].note_position(&mut self.sh, false) {
            self.sh.repaint_after(wait);
        }
    }

    /// Runs before every frame of the first window, and also while that is
    /// minimized or hidden, when no frame is drawn.
    fn logic(&mut self, ctx: &egui::Context) {
        self.settle();
        if self.windows[0].closing {
            // No frame has been drawn since that was asked for.
            self.close_window(0);
        }
        let asked = ctx.input(|i| i.viewport().close_requested());
        if asked && !self.windows[0].hidden && !self.is_only(0) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.windows[0].closing = true;
            ctx.request_repaint();
        }
        // From the taskbar a window can be closed that is minimized: it does
        // not hear of it itself.
        let unheard: Vec<ViewportId> = ctx.input(|i| {
            let known = i.raw.viewports.iter().filter(|(id, v)| {
                **id != ViewportId::ROOT && v.close_requested() && v.visible() == Some(false)
            });
            known.map(|(id, _)| *id).collect()
        });
        for id in unheard {
            if let Some(w) = self.place_of(id) {
                self.close_window(w);
            }
        }
        self.process_messages(ctx);
        for w in 0..self.windows.len() {
            if w == 0 || self.windows[w].asleep.load(Ordering::Relaxed) {
                self.tend(w);
            }
        }
        for w in 0..self.windows.len() {
            if self.windows[w].dialog.is_some() {
                // What it waits for may have come.
                self.wake(w);
            }
        }
        for win in &mut self.windows {
            if !win.unborn && std::mem::take(&mut win.raise) {
                #[cfg(windows)]
                if let Some(handle) = win.handle {
                    platform::raise_without_focus(handle);
                }
                #[cfg(not(windows))]
                platform::raise_without_focus(ctx, win.id);
            }
        }
    }

    /// Draws a frame of a window.
    fn draw(&mut self, id: ViewportId, ui: &mut egui::Ui) {
        self.settle();
        // It may have been closed since.
        let Some(w) = self.place_of(id) else { return };
        if w == 0 {
            self.unheard.clear();
        }
        let ctx = ui.ctx().clone();
        if w > 0 {
            self.tend(w);
            self.windows[w].closing |= ctx.input(|i| i.viewport().close_requested());
        }
        self.turn_to(w);
        if self.windows[w].hidden {
            return;
        }
        let before = self.sh.settings.clone();
        self.sh.frame += 1;
        let win = &mut self.windows[w];
        win.drawn = self.sh.frame;
        ctx.input(|i| {
            if i.raw.focused {
                self.used += 1;
                win.used = self.used;
            }
            let fills =
                |v: &egui::ViewportInfo| v.maximized == Some(true) || v.fullscreen == Some(true);
            if !fills(i.viewport()) {
                win.size = i.content_rect().size();
            }
        });
        #[cfg(windows)]
        if let Some(handle) = win.handle {
            if crate::frame::was_pressed(handle) {
                egui::Popup::close_all(&ctx);
            }
            if win.own_title && !win.window_fitted {
                win.height_too_much = crate::frame::height_too_much(handle, ctx.pixels_per_point());
            }
        }
        // egui has taken the keyboard from what had it by now, if Escape
        // was pressed: what counts is the frame before.
        self.sh.keys_taken = win.focused || win.dialog.is_some() || egui::Popup::is_any_open(&ctx);
        update_input_options(&ctx);
        win.fit_window_to_screen(&ctx);
        self.windows[w].unveil(&ctx);
        if !self.windows[w].later.is_empty() {
            ctx.request_repaint();
        }
        self.lead(w, &ctx);
        self.handle_input(w, &ctx);
        // The window's look follows the system's theme; the page color
        // changes the pages only.
        let chrome = Chrome::of(ui.visuals().dark_mode);
        self.show_top(w, ui, chrome);
        let win = &mut self.windows[w];
        self.sh.loading = win.shown().loading.is_some() || win.show_when_ready.is_some();
        win.wheel_was_before |= win.tabs[win.active].left_card(&ctx);
        win.ignore_old_wheel(&ctx);
        // Said anew in every frame: it must not outlast its reason.
        self.sh.no_zoom = win.wheel_was_before || win.dialog.is_some();
        let tab = &mut win.tabs[win.active];
        if win.dialog.is_none() {
            tab.handle_global_input(&mut self.sh);
        }
        tab.ui(&mut self.sh, ui, chrome);
        self.show_dialog(w, &ctx, chrome);

        let win = &mut self.windows[w];
        win.focused = ctx.memory(|m| m.focused().is_some());
        win.menu = egui::Popup::is_any_open(&ctx);
        let drawn: Vec<u64> = self.windows.iter().map(|w| w.drawn).collect();
        self.sh.cache.evict(&drawn);
        self.run_asked(w, &ctx);
        self.turn_to(w);
        self.windows[w].update_title(&mut self.sh);
        self.note_position(w);
        if self.sh.settings != before {
            // They are the same in all windows.
            for other in (0..self.windows.len()).filter(|&other| other != w) {
                self.wake(other);
            }
        }
        if self.windows[w].closing {
            self.close_window(w);
        }
        self.keep_tabs(false);
    }

    /// Has the windows be there that are up to window `host`, as part of its
    /// frame: to egui, a window is there as long as the one it belongs to
    /// says so in each of its frames. `later` gives what draws one of them
    /// when it needs to be drawn.
    ///
    /// A new window belongs to the one its tab was dragged out of, and comes
    /// up in the same frame. It must not wait for a frame of any other one:
    /// Windows has the window on top drawn first, and while that has to be
    /// drawn again and again, as during a drag, none of the others is. The
    /// first window, which always stays, takes them all over with its next
    /// frame.
    fn show_others<F>(
        &mut self,
        host: ViewportId,
        ctx: &egui::Context,
        later: impl Fn(ViewportId) -> F,
    ) where
        F: Fn(&mut egui::Ui) + Send + Sync + 'static,
    {
        for w in 1..self.windows.len() {
            let win = &mut self.windows[w];
            if host == ViewportId::ROOT {
                win.host = host;
            } else if win.host != host {
                continue;
            }
            let id = win.id;
            let builder = ViewportBuilder::default()
                .with_title(&win.name)
                .with_app_id("texpeek")
                .with_min_inner_size(MIN_SIZE)
                .with_drag_and_drop(true);
            if !win.unborn {
                let draw = later(id);
                ctx.show_viewport_deferred(id, builder, move |ui, _| draw(ui));
                continue;
            }
            // Its first frame is drawn at once, before it is seen.
            let screen = ctx.input(|i| i.viewport().monitor_size);
            let room = screen.map_or(Vec2::INFINITY, |s| s - vec2(0.0, TASKBAR));
            let builder = builder
                .with_inner_size(win.size.min(room).max(MIN_SIZE))
                .with_visible(false);
            let builder = match self.drag.as_ref().and_then(|d| d.pointer) {
                // On the screen the pointer is on: how much is enlarged
                // there counts from the beginning.
                Some(at) => builder.with_position(at / ctx.pixels_per_point()),
                None => builder,
            };
            ctx.show_viewport_immediate(id, builder, |ui, _| self.first_frame(w, ui));
            // From now on it is drawn by itself.
            ctx.request_repaint();
            ctx.request_repaint_of(ViewportId::ROOT);
        }
        if host == ViewportId::ROOT {
            // Those that had to wait for this.
            while let Some(w) = (1..self.windows.len()).find(|&w| self.windows[w].closing) {
                self.close_window(w);
            }
        }
    }

    /// The first frame of a window made for a tab, which is not seen yet.
    fn first_frame(&mut self, w: usize, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let win = &mut self.windows[w];
        win.unborn = false;
        #[cfg(windows)]
        win.set_up(&ctx, platform::Handle::titled(&win.name));
        #[cfg(windows)]
        if let Some(handle) = win.handle {
            platform::veil(handle, true);
        }
        self.turn_to(w);
        for tab in &mut self.windows[w].tabs {
            tab.move_to_window(&self.sh);
        }
        if let Some(at) = self.under_pointer(w, &ctx) {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(at));
        }
        self.draw(self.windows[w].id, ui);
        self.windows[w].veiled = 2;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
    }

    /// Notes where all documents were being read, at the end.
    fn finish(&mut self) {
        self.keep_tabs(true);
        for win in &mut self.windows {
            for tab in &mut win.tabs {
                tab.note_position(&mut self.sh, true);
            }
        }
        self.sh.store.flush();
    }
}

/// Where in `events`, which follow those `heard` in the same turn, the pointer
/// moves on after a button was pressed. For egui, what was pressed is what is
/// under the pointer at the end of a turn: that has to be before.
fn moves_after_press(heard: &[Event], events: &[Event]) -> Option<usize> {
    let press = |e: &Event| matches!(e, Event::PointerButton { pressed: true, .. });
    let mut pressed = heard.iter().any(press);
    events.iter().position(|e| {
        pressed |= press(e);
        pressed && matches!(e, Event::PointerMoved(_) | Event::PointerGone)
    })
}

/// Where the pointer is on the screen, in pixels, as far as window `id` has
/// heard. Not every system says where its windows are.
fn pointer_on_screen(ctx: &egui::Context, id: ViewportId) -> Option<Pos2> {
    platform::pointer().or_else(|| {
        ctx.input_for(id, |i| {
            let window = i.viewport().inner_rect?;
            // It may have left in the same turn.
            let moved = i.events.iter().rev().find_map(|e| match e {
                Event::PointerMoved(at) => Some(*at),
                _ => None,
            });
            let at = i.pointer.latest_pos().or(moved)?;
            Some((window.min + at.to_vec2()) * i.pixels_per_point())
        })
    })
}

/// How soon after a click another one makes a double click of it. egui goes
/// by the frames that show the clicks, not by the clicks: a little more than
/// the system has.
fn double_click_delay() -> Duration {
    crate::platform::double_click_time() + Duration::from_millis(100)
}

/// What egui takes for a click, with a mouse or (`touch`) with a finger.
fn input_options(touch: bool) -> egui::InputOptions {
    let default = egui::InputOptions::default();
    egui::InputOptions {
        // Dragging over a page to select its text takes the keyboard from a
        // text box, as a click does: Ctrl+C copies that text.
        surrender_focus_on: egui::SurrenderFocusOn::Presses,
        max_double_click_delay: double_click_delay().as_secs_f64(),
        // The button of a mouse can be held for as long as one likes, a
        // finger that rests asks for the menu.
        max_click_duration: if touch {
            default.max_click_duration
        } else {
            f64::INFINITY
        },
        ..default
    }
}

/// Has egui go by [`input_options`]: once at the start, then in every frame.
fn update_input_options(ctx: &egui::Context) {
    let options = input_options(ctx.input(|i| i.any_touches()));
    ctx.options_mut(|o| o.input_options = options);
}

fn lock(core: &Mutex<Core>) -> MutexGuard<'_, Core> {
    core.lock().unwrap_or_else(PoisonError::into_inner)
}

impl App {
    /// See [`Core::new`].
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        start: (instance::Request, Instant),
        more: Vec<PathBuf>,
        messages: Option<Inbox>,
        kept: (state::Store, state::Settings),
        keeps_tabs: bool,
    ) -> App {
        let core = Core::new(cc, start, more, messages, kept, keeps_tabs);
        App {
            core: Arc::new(Mutex::new(core)),
        }
    }
}

/// eframe runs these for the first window, and [`App::raw_input_hook`] for
/// all of them.
impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        lock(&self.core).before(ctx, input);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        lock(&self.core).logic(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        draw_window(&self.core, ViewportId::ROOT, ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        lock(&self.core).finish();
    }
}

/// A frame of any of the windows.
fn draw_window(core: &Arc<Mutex<Core>>, id: ViewportId, ui: &mut egui::Ui) {
    let mut held = lock(core);
    held.draw(id, ui);
    held.show_others(id, ui.ctx(), |id| {
        let core = Arc::downgrade(core);
        move |ui: &mut egui::Ui| {
            if let Some(core) = core.upgrade() {
                draw_window(&core, id, ui);
            }
        }
    });
}

/// The PDF a request is about.
fn pdf_of(message: &Message) -> Option<PathBuf> {
    match message {
        Message::Activate => None,
        Message::Open { pdf } | Message::Forward { pdf, .. } => Some(pdf.clone()),
    }
}

/// Of files dropped together, those to open. A single one is opened
/// whatever its name; next to the PDF there may be all that LaTeX wrote.
fn pdfs_of(files: Vec<PathBuf>) -> Vec<PathBuf> {
    let is_pdf = |p: &PathBuf| {
        p.extension()
            .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("pdf"))
    };
    let pdfs: Vec<PathBuf> = files.iter().filter(|p| is_pdf(p)).cloned().collect();
    if pdfs.is_empty() {
        files.into_iter().take(1).collect()
    } else {
        pdfs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiles::TileKey;
    use std::cell::RefCell;
    use std::ops::{Deref, DerefMut};

    /// Most tests are about one window: what is in it can be had from the
    /// core itself.
    type App = Core;

    impl Deref for Core {
        type Target = super::Window;

        fn deref(&self) -> &super::Window {
            &self.windows[0]
        }
    }

    impl DerefMut for Core {
        fn deref_mut(&mut self) -> &mut super::Window {
            &mut self.windows[0]
        }
    }

    /// The windows besides the first one, as the system has them.
    #[derive(Default)]
    struct System {
        known: Vec<(ViewportId, egui::ViewportInfo)>,
        /// Those that are there after the last frame.
        there: Vec<ViewportId>,
        /// What windows were told, the first one too.
        told: Vec<(ViewportId, ViewportCommand)>,
        /// The window that is held over the strip of another one.
        over: Option<(ViewportId, Over)>,
        /// Those of these that were not to be seen any more, or again.
        settled: Vec<(ViewportId, bool)>,
    }

    thread_local! {
        static SYSTEM: RefCell<System> = RefCell::default();
    }

    pub(super) fn held_over(id: ViewportId) -> Option<Over> {
        SYSTEM.with_borrow(|s| s.over.filter(|(held, _)| *held == id).map(|(_, over)| over))
    }

    pub(super) fn settle(id: ViewportId, stays: bool) {
        SYSTEM.with_borrow_mut(|s| {
            s.over = None;
            s.settled.push((id, stays));
        });
    }

    /// How much further than its content a window reaches on the screen.
    const EDGE: Vec2 = vec2(8.0, 30.0);

    impl System {
        fn info(&mut self, id: ViewportId) -> &mut egui::ViewportInfo {
            let at = self.known.iter().position(|(known, _)| *known == id);
            let at = at.unwrap_or_else(|| {
                self.known.push((id, egui::ViewportInfo::default()));
                self.known.len() - 1
            });
            &mut self.known[at].1
        }

        /// Puts the content of a window at a place on the screen.
        fn place(&mut self, id: ViewportId, content: Rect) {
            let info = self.info(id);
            info.inner_rect = Some(content);
            info.outer_rect = Some(Rect::from_min_max(content.min - EDGE, content.max));
        }

        /// Does what the windows were told in a frame.
        fn obey(&mut self, out: &mut egui::FullOutput) {
            self.there = out.viewport_output.keys().copied().collect();
            // eframe makes a window for each of them.
            for (id, v) in &out.viewport_output {
                let meant = *id == ViewportId::ROOT || v.builder.title.is_some();
                assert!(meant, "a window that nobody asked for");
            }
            for (id, v) in &mut out.viewport_output {
                for command in std::mem::take(&mut v.commands) {
                    let info = self.info(*id);
                    match command {
                        ViewportCommand::OuterPosition(at) => {
                            let size = info.inner_rect.map_or(Vec2::ZERO, |r| r.size());
                            self.place(*id, Rect::from_min_size(at + EDGE, size));
                        }
                        ViewportCommand::Close => info.events.push(egui::ViewportEvent::Close),
                        _ => {}
                    }
                    self.told.push((*id, command));
                }
            }
        }
    }

    /// What eframe does for a window that is drawn within a frame of another.
    fn draw_at_once(ctx: &egui::Context, window: egui::ImmediateViewport<'_>) {
        let id = window.ids.this;
        let size = window.builder.inner_size.unwrap();
        let at = window.builder.position.unwrap_or_default();
        let known = SYSTEM.with_borrow_mut(|s| {
            s.place(id, Rect::from_min_size(at + EDGE, size));
            s.known.iter().cloned().collect()
        });
        let input = egui::RawInput {
            viewport_id: id,
            viewports: known,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            focused: false,
            ..Default::default()
        };
        let mut draw = window.viewport_ui_cb;
        let mut out = ctx.run_ui(input, |ui| draw(ui));
        out.textures_delta.clear();
        SYSTEM.with_borrow_mut(|s| s.obey(&mut out));
    }

    /// A window that is not on screen.
    struct Window {
        app: App,
        ctx: egui::Context,
        focused: bool,
        size: egui::Vec2,
        /// What the window was told in the last frame.
        commands: Vec<egui::ViewportCommand>,
        /// It asked to be drawn again at once.
        again: bool,
        /// It is drawn again after this, if nothing happens before.
        wakes: Duration,
        /// What was drawn in the last frame.
        shapes: Vec<egui::epaint::ClippedShape>,
        /// What eframe has kept from a turn without a frame.
        kept: Vec<Event>,
        /// When each window wants to be drawn again.
        wanted: Vec<(ViewportId, Duration)>,
    }

    impl Window {
        fn new(message: Message) -> Window {
            Window::new_at(message, Instant::now())
        }

        /// The request came at a time of its own.
        fn new_at(message: Message, came: Instant) -> Window {
            let ctx = egui::Context::default();
            let store = (state::Store::in_memory(), state::Settings::default());
            Window::of(ctx, |cc| {
                Core::new(cc, (message.into(), came), Vec::new(), None, store, false)
            })
        }

        /// One that keeps what is remembered in `dir`, and its tabs too.
        fn kept_in(dir: &Path, message: Message) -> Window {
            let start = (message.into(), Instant::now());
            let store = state::Store::open_in(dir.to_owned());
            Window::of(egui::Context::default(), |cc| {
                Core::new(cc, start, Vec::new(), None, store, true)
            })
        }

        fn of(ctx: egui::Context, core: impl FnOnce(&eframe::CreationContext) -> Core) -> Window {
            ctx.set_embed_viewports(false);
            egui::Context::set_immediate_viewport_renderer(draw_at_once);
            let cc = eframe::CreationContext::_new_kittest(ctx.clone());
            Window {
                app: core(&cc),
                ctx,
                focused: false,
                size: vec2(600.0, 500.0 + strip::STRIP),
                commands: Vec::new(),
                again: false,
                wakes: Duration::MAX,
                shapes: Vec::new(),
                kept: Vec::new(),
                wanted: Vec::new(),
            }
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.frame_of(ViewportId::ROOT, events);
        }

        /// Draws a frame of one of the windows.
        fn frame_of(&mut self, id: ViewportId, mut events: Vec<Event>) {
            events.splice(0..0, std::mem::take(&mut self.kept));
            let known: Vec<_> = SYSTEM.with_borrow_mut(|s| {
                s.info(id);
                s.known.clone()
            });
            let info = |id| known.iter().find(|(known, _)| *known == id).map(|(_, v)| v);
            let mut input = egui::RawInput {
                viewport_id: id,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                focused: if id == ViewportId::ROOT {
                    self.focused
                } else {
                    info(id).and_then(|v| v.focused) == Some(true)
                },
                events,
                ..Default::default()
            };
            input.viewports = known.into_iter().collect();
            self.app.before(&self.ctx, &mut input);
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(input, |ui| {
                if id == ViewportId::ROOT {
                    app.logic(&ui.ctx().clone());
                }
                app.draw(id, ui);
                app.show_others(id, &ui.ctx().clone(), |_| |_: &mut egui::Ui| {});
            });
            out.textures_delta.clear();
            let own = out.viewport_output.get(&id);
            self.wakes = own.map_or(Duration::MAX, |v| v.repaint_delay);
            self.again = self.wakes.is_zero();
            let wanted = out.viewport_output.iter();
            self.wanted = wanted.map(|(id, v)| (*id, v.repaint_delay)).collect();
            self.commands = own.map(|v| v.commands.clone()).unwrap_or_default();
            SYSTEM.with_borrow_mut(|s| {
                s.info(id).events.clear();
                s.obey(&mut out);
            });
            self.shapes = out.shapes;
        }

        /// The pictures of pages drawn in the last frame, and where.
        fn pictures(&self) -> Vec<(TileKey, egui::Rect)> {
            let picture = |s: &egui::epaint::ClippedShape| {
                let id = s.shape.texture_id();
                let key = self.app.sh.cache.find(|t| t.id() == id)?;
                Some((key, s.shape.visual_bounding_rect()))
            };
            self.shapes.iter().filter_map(picture).collect()
        }

        /// Whether the pages of the last frame are on the canvas of dark ones.
        fn is_night(&self) -> bool {
            let on_night = |s: &egui::epaint::ClippedShape| {
                matches!(&s.shape, egui::Shape::Rect(r)
                    if r.fill == chrome::NIGHT_CANVAS && r.rect.width() > 500.0)
            };
            self.shapes.iter().any(on_night)
        }

        fn key(&mut self, modifiers: Modifiers, key: Key) {
            let event = |pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            };
            self.frame(vec![event(true)]);
            self.frame(vec![event(false)]);
        }

        /// Draws frames until `done`.
        fn until(&mut self, done: impl Fn(&App) -> bool) {
            let end = Instant::now() + Duration::from_secs(20);
            while !done(&self.app) {
                assert!(Instant::now() < end, "waited too long");
                std::thread::sleep(Duration::from_millis(5));
                self.frame(Vec::new());
            }
        }

        fn ask(&mut self, message: Message) {
            self.app.opened_at = None;
            let ctx = self.ctx.clone();
            self.app
                .handle_message(&ctx, message, Instant::now(), false);
        }

        fn open(&mut self, pdf: &Path) {
            self.ask(Message::Open {
                pdf: pdf.to_owned(),
            });
        }

        fn title(&self) -> String {
            self.app.tabs[self.app.active].window_title()
        }

        fn labels(&self) -> Vec<&str> {
            self.app.tabs.iter().map(|t| t.label.as_str()).collect()
        }
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    /// A folder of its own with copies of a fixture under other names.
    fn folder(name: &str, files: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("texpeek-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for f in files {
            let to = dir.join(f);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(fixture("slides.pdf"), to).unwrap();
        }
        dir
    }

    fn shows(path: &Path) -> impl Fn(&App) -> bool {
        let path = path.to_owned();
        move |app| {
            let tab = &app.tabs[app.active];
            tab.is_for(&path) && tab.doc.is_some() && app.show_when_ready.is_none()
        }
    }

    /// Slow clicks count, as in other programs, and a finger that rests
    /// still asks for the menu.
    #[test]
    fn slow_clicks_count() {
        let ctx = egui::Context::default();
        let at = egui::pos2(50.0, 50.0);
        // A frame at a time in seconds: whether there was a click, a double
        // click, a long touch; and how soon the next frame is wanted.
        let frame = |time: f64, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(100.0, 100.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut got = (false, false, false);
            let mut out = ctx.run_ui(input, |ui| {
                update_input_options(ui.ctx());
                let r = ui.allocate_rect(ui.max_rect(), Sense::click_and_drag());
                got = (r.clicked(), r.double_clicked(), r.long_touched());
            });
            out.textures_delta.clear();
            let wait = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            (got, wait)
        };
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let click = |time| {
            frame(time, vec![button(true)]);
            frame(time + 0.05, vec![button(false)]).0
        };
        frame(0.0, vec![egui::Event::PointerMoved(at)]);
        frame(0.1, Vec::new());
        let slow = crate::platform::double_click_time().as_secs_f64();
        assert_eq!(click(1.0), (true, false, false));
        assert_eq!(click(1.0 + slow), (true, true, false));
        assert_eq!(click(5.0), (true, false, false));
        assert_eq!(click(5.0 + slow + 0.2), (true, false, false));
        // Held for long.
        frame(10.0, vec![button(true)]);
        frame(11.0, Vec::new());
        assert_eq!(frame(14.0, vec![button(false)]).0, (true, false, false));

        let finger = |phase| egui::Event::Touch {
            device_id: egui::TouchDeviceId(1),
            id: egui::TouchId(1),
            phase,
            pos: at,
            force: None,
        };
        let start = vec![finger(egui::TouchPhase::Start), button(true)];
        assert_eq!(frame(20.0, start).1, Duration::ZERO);
        let (got, wait) = frame(20.02, Vec::new());
        assert_eq!(got, (false, false, false));
        assert!(wait < Duration::from_secs(1), "{wait:?}");
        assert!(frame(20.9, Vec::new()).0.2);
    }

    #[test]
    fn files_have_a_tab_each() {
        let dir = folder("tabs", &["thesis/main.pdf", "paper/main.pdf", "talk.pdf"]);
        let [thesis, paper, talk] =
            ["thesis/main.pdf", "paper/main.pdf", "talk.pdf"].map(|f| dir.join(f));
        let mut w = Window::new(Message::Open {
            pdf: thesis.clone(),
        });
        // The view texpeek starts with makes room for it.
        assert_eq!(w.labels(), ["main.pdf"]);
        w.until(shows(&thesis));
        assert!(w.title().starts_with("main.pdf - "), "{}", w.title());
        w.open(&paper);
        // The one before stays until there is something to show.
        assert!(w.app.tabs[w.app.active].is_for(&thesis));
        w.until(shows(&paper));
        assert_eq!(w.labels(), ["thesis · main.pdf", "paper · main.pdf"]);
        assert!(
            w.title().starts_with("paper · main.pdf - "),
            "{}",
            w.title()
        );
        w.open(&talk);
        w.until(shows(&talk));
        // Asked for again: its tab comes to the front.
        w.open(&thesis);
        assert!(shows(&thesis)(&w.app));
        assert_eq!(w.app.tabs.len(), 3);

        w.key(Modifiers::CTRL, Key::Tab);
        assert!(shows(&paper)(&w.app));
        w.key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab);
        w.key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab);
        assert!(shows(&talk)(&w.app), "round at the end");
        // Closed, it gives way to the one shown before it.
        w.key(Modifiers::COMMAND, Key::W);
        assert!(shows(&thesis)(&w.app));
        assert_eq!(w.labels(), ["thesis · main.pdf", "paper · main.pdf"]);
        w.key(Modifiers::COMMAND, Key::W);
        assert_eq!(w.labels(), ["main.pdf"]);
        w.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
        w.until(shows(&thesis));
        assert_eq!(w.labels(), ["paper · main.pdf", "thesis · main.pdf"]);
        w.key(Modifiers::COMMAND, Key::F4);
        w.key(Modifiers::COMMAND, Key::W);
        assert_eq!((w.labels(), w.title()), (vec![""], "texpeek".into()));
        w.frame(vec![Event::Key {
            key: Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        }]);
        assert!(w.commands.contains(&egui::ViewportCommand::Close));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_key_held_down_closes_one_tab() {
        let dir = folder("held", &["1.pdf", "2.pdf", "3.pdf"]);
        let files = ["1.pdf", "2.pdf", "3.pdf"].map(|f| dir.join(f));
        let mut w = Window::new(Message::Activate);
        // Together, the first is shown.
        w.app.show_files(0, files.to_vec());
        w.until(shows(&files[0]));
        let down = Event::Key {
            key: Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        };
        for _ in 0..5 {
            w.frame(vec![down.clone()]);
        }
        assert_eq!(w.labels(), ["2.pdf", "3.pdf"]);
        assert!(w.app.tabs[w.app.active].is_for(&files[1]), "the next one");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Explorer starts a texpeek for each of the files chosen in it.
    #[test]
    fn files_that_come_one_after_the_other() {
        let dir = folder("row", &["1.pdf", "2.pdf", "3.pdf", "4.pdf"]);
        let files = ["1.pdf", "2.pdf", "3.pdf", "4.pdf"].map(|f| dir.join(f));
        let mut w = Window::new(Message::Activate);
        let ctx = w.ctx.clone();
        let start = Instant::now();
        for (pdf, ms) in files.iter().zip([0, 300, 600, 2000]) {
            let at = start + Duration::from_millis(ms);
            let pdf = pdf.clone();
            w.app.handle_message(&ctx, Message::Open { pdf }, at, false);
            if ms == 600 {
                w.until(shows(&files[0]));
            }
        }
        w.until(shows(&files[3]));
        assert_eq!(w.labels(), ["1.pdf", "2.pdf", "3.pdf", "4.pdf"]);
        // The others have never been seen, though they are nearer.
        w.key(Modifiers::COMMAND, Key::W);
        assert!(shows(&files[0])(&w.app));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The window can take a while to come up.
    #[test]
    fn a_file_opened_during_a_slow_start() {
        let dir = folder("slow", &["1.pdf", "2.pdf"]);
        let [one, two] = ["1.pdf", "2.pdf"].map(|f| dir.join(f));
        let now = Instant::now();
        let came = now.checked_sub(Duration::from_secs(3)).unwrap();
        for (later, shown) in [(2000, &two), (100, &one)] {
            let mut w = Window::new_at(Message::Open { pdf: one.clone() }, came);
            let ctx = w.ctx.clone();
            let at = came + Duration::from_millis(later);
            w.app
                .handle_message(&ctx, Message::Open { pdf: two.clone() }, at, false);
            w.until(|app| app.tabs.iter().all(|t| t.doc.is_some()));
            assert!(shows(shown)(&w.app), "{later}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A tab left while tiles are missing asks for them when it is back,
    /// in the page color of now, at the place it was left at.
    #[test]
    fn a_tab_left_and_shown_again() {
        let dir = folder("left", &["1.pdf", "2.pdf"]);
        let [one, two] = ["1.pdf", "2.pdf"].map(|f| dir.join(f));
        let mut w = Window::new(Message::Open { pdf: one.clone() });
        w.until(shows(&one));
        w.open(&two);
        w.until(shows(&two));
        w.key(Modifiers::CTRL, Key::Tab);
        w.key(Modifiers::NONE, Key::End);
        w.until(|app| !app.tabs[0].waits());
        let place = w.app.tabs[0].place();
        assert!(place.y > 0.0);
        let forget = |w: &mut Window| {
            let docs: Vec<u64> = w.app.tabs[0].docs().collect();
            w.app.sh.cache.forget_docs(&docs);
        };
        forget(&mut w);
        w.frame(Vec::new());
        assert!(w.app.tabs[0].waits());
        w.key(Modifiers::CTRL, Key::Tab);
        // What it was waiting for does not count as asked for any more.
        assert!(!w.app.tabs[0].waits());
        forget(&mut w);
        w.key(Modifiers::COMMAND, Key::I);
        w.key(Modifiers::CTRL, Key::Tab);
        assert!(w.app.tabs[0].waits());
        w.until(|app| !app.tabs[0].waits());
        assert_eq!(w.app.tabs[0].place(), place);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_that_is_not_there_yet_has_a_tab_too() {
        let dir = folder("late", &["1.pdf"]);
        let (one, late) = (dir.join("1.pdf"), dir.join("late.pdf"));
        let mut w = Window::new(Message::Open { pdf: one.clone() });
        w.until(shows(&one));
        w.open(&late);
        w.until(|app| app.active == 1);
        assert!(w.app.tabs[1].is_ready() && w.app.tabs[1].doc.is_none());
        assert_eq!(w.title(), "late.pdf - texpeek");
        w.open(&late);
        assert_eq!(w.app.tabs.len(), 2);
        assert!(w.app.tabs[1].loading.is_some(), "tried again");
        w.until(|app| app.tabs[1].loading.is_none());
        w.key(Modifiers::CTRL, Key::Tab);
        std::fs::copy(&one, &late).unwrap();
        w.until(|app| app.tabs[1].doc.is_some());
        assert_eq!(w.app.active, 0, "it does not come to the front by itself");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// LaTeX Workshop can search after every build.
    #[test]
    fn a_search_does_not_take_a_reader_away() {
        let dir = folder("search", &["1.pdf", "2.pdf"]);
        let [one, two] = ["1.pdf", "2.pdf"].map(|f| dir.join(f));
        let forward = |pdf: &Path| Message::Forward {
            pdf: pdf.to_owned(),
            tex: dir.join("main.tex"),
            line: 1,
        };
        let mut w = Window::new(Message::Open { pdf: one.clone() });
        w.until(shows(&one));
        w.ask(forward(&two));
        w.until(shows(&two));
        w.focused = true;
        w.frame(Vec::new());
        w.ask(forward(&one));
        assert_eq!(w.app.active, 1);
        assert!(w.app.tabs[0].last_forward.is_some());
        w.focused = false;
        w.frame(Vec::new());
        w.ask(forward(&one));
        assert_eq!(w.app.active, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Someone who has minimized the window reads nothing there.
    #[test]
    fn a_search_shows_its_document_in_a_minimized_window() {
        let dir = folder("minimized", &["1.pdf", "2.pdf"]);
        let [one, two] = ["1.pdf", "2.pdf"].map(|f| dir.join(f));
        let mut w = Window::new(Message::Open { pdf: one.clone() });
        w.until(shows(&one));
        w.open(&two);
        w.until(shows(&two));
        w.focused = true;
        w.frame(Vec::new());
        // No frame is drawn from now on.
        let input = egui::RawInput {
            focused: false,
            ..Default::default()
        };
        let ctx = w.ctx.clone();
        let _ = ctx.run_logic(&input, |ctx| {
            let search = Message::Forward {
                pdf: one.clone(),
                tex: dir.join("main.tex"),
                line: 1,
            };
            w.app.handle_message(ctx, search, Instant::now(), false);
        });
        assert_eq!(w.app.active, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The editor can ask before LaTeX has written the whole file.
    #[test]
    fn a_search_in_a_file_still_being_written() {
        let dir = folder("written", &["other.pdf"]);
        let [other, pdf] = ["other.pdf", "sample.pdf"].map(|f| dir.join(f));
        for f in ["sample.synctex.gz", "sample.tex"] {
            std::fs::copy(fixture(f), dir.join(f)).unwrap();
        }
        let whole = std::fs::read(fixture("sample.pdf")).unwrap();
        std::fs::write(&pdf, &whole[..200]).unwrap();
        let mut w = Window::new(Message::Open { pdf: other.clone() });
        w.until(shows(&other));
        w.ask(Message::Forward {
            pdf: pdf.clone(),
            tex: dir.join("sample.tex"),
            line: 100,
        });
        w.until(|app| app.active == 1);
        assert!(w.app.tabs[1].doc.is_none());
        std::fs::write(&pdf, &whole).unwrap();
        w.until(|app| app.tabs[1].is_marked());
        w.frame(Vec::new());
        w.frame(Vec::new());
        assert!(w.app.tabs[1].place().y > 1000.0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Two editors can be in use, each with a document of its own.
    #[test]
    fn the_editor_that_asked_for_a_document() {
        let dir = folder("editors", &["1.pdf", "2.pdf"]);
        let [one, two] = ["1.pdf", "2.pdf"].map(|f| dir.join(f));
        let editors = ["a", "b"].map(|name| {
            let exe = dir.join(name);
            std::fs::write(&exe, "").unwrap();
            Editor {
                launched_by: Some(exe),
                ..Editor::default()
            }
        });
        let mut w = Window::new(Message::Activate);
        for (pdf, editor) in [&one, &two].into_iter().zip(&editors) {
            w.app.sh.editor.update(editor.clone());
            w.open(pdf);
            w.app.note_editor(Some(pdf.clone()), editor.clone());
        }
        assert_eq!(w.app.editor_of(&one), editors[0]);
        assert_eq!(w.app.editor_of(&two), editors[1]);
        // The command counts for all of them.
        w.app.sh.editor.command = Some("vim".into());
        let editor = w.app.editor_of(&one);
        assert_eq!(editor.launched_by, editors[0].launched_by);
        assert!(editor.command.is_some());
        // One that is gone gives way to the latest.
        std::fs::remove_file(dir.join("a")).unwrap();
        let editor = w.app.editor_of(&one);
        assert_eq!(editor.launched_by, editors[1].launched_by);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn pointer(x: f32, y: f32) -> Event {
        Event::PointerMoved(pos2(x, y))
    }

    fn button(x: f32, button: egui::PointerButton, pressed: bool) -> Event {
        Event::PointerButton {
            pos: pos2(x, 16.0),
            button,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn wheel(by: f32, modifiers: Modifiers) -> Event {
        Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, by),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            modifiers,
        }
    }

    /// Room for the menu, left of the tabs.
    const MENU: f32 = 36.0;

    /// A window as wide as the menu and 5.8 tabs, with `n` of them. The first
    /// is shown.
    fn full_strip(name: &str, n: usize) -> (PathBuf, Window) {
        let names: Vec<String> = (1..=n).map(|i| format!("{i}.pdf")).collect();
        let dir = folder(name, &names.iter().map(String::as_str).collect::<Vec<_>>());
        let files: Vec<PathBuf> = names.iter().map(|f| dir.join(f)).collect();
        let mut w = Window::new(Message::Activate);
        w.size.x += MENU;
        w.app.show_files(0, files.clone());
        w.until(shows(&files[0]));
        w.wait(30);
        (dir, w)
    }

    impl Window {
        fn wait(&mut self, frames: usize) {
            for _ in 0..frames {
                self.frame(Vec::new());
            }
        }

        fn click(&mut self, x: f32, with: egui::PointerButton) {
            self.frame(vec![pointer(x, 16.0)]);
            self.frame(vec![button(x, with, true)]);
            self.wait(4);
            self.frame(vec![button(x, with, false)]);
        }

        /// The left edge of the tab at `i`.
        fn left_of(&self, i: usize) -> f32 {
            let id = egui::Id::unique(("tab", self.app.tabs[i].id));
            self.ctx
                .read_response(id)
                .map_or(f32::NAN, |r| r.rect.left())
        }

        fn is_in_view(&self, i: usize) -> bool {
            self.left_of(i) >= MENU && self.left_of(i) + 100.0 <= self.size.x
        }
    }

    use egui::PointerButton::{Middle, Primary};

    /// The sixth tab is cut off at the edge. It is shown at the first press;
    /// if the strip moved then, the second one would meet its cross.
    #[test]
    fn a_tab_cut_off_stays_under_the_pointer() {
        for x in [530.0, 560.0, 590.0].map(|x| x + MENU) {
            let (dir, mut w) = full_strip("cut", 10);
            let names: Vec<String> = w.labels().iter().map(|l| l.to_string()).collect();
            w.click(x, Primary);
            w.wait(5);
            w.click(x, Primary);
            w.wait(30);
            assert_eq!(w.labels(), names);
            assert_eq!(w.app.active, 5);
            // Held for a second, it does not change places.
            w.frame(vec![button(x, Primary, true)]);
            w.wait(60);
            w.frame(vec![button(x, Primary, false)]);
            w.wait(30);
            assert_eq!(w.labels(), names);
            // It comes into view as soon as that disturbs nobody.
            assert!(!w.is_in_view(5));
            w.frame(vec![pointer(x, 300.0)]);
            w.wait(60);
            assert!(w.is_in_view(5));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// The strip moves under the pointer when a tab at its end is closed.
    /// Nothing else than what the window asks for draws it again.
    #[test]
    fn the_tab_that_looks_pointed_at_is() {
        let (dir, mut w) = full_strip("pointed", 12);
        w.frame(vec![pointer(300.0, 16.0), wheel(-3000.0, Modifiers::NONE)]);
        w.wait(60);
        for _ in 0..3 {
            w.click(300.0, Middle);
            for _ in 0..200 {
                if !w.again {
                    break;
                }
                w.frame(Vec::new());
            }
            assert!(!w.again, "it goes on drawing");
            let last = w.left_of(w.app.tabs.len() - 1);
            assert!(
                (last + 100.0 - 594.0 - MENU).abs() < 1.0,
                "a gap after {last}"
            );
            for (i, tab) in w.app.tabs.iter().enumerate() {
                let id = egui::Id::unique(("tab", tab.id));
                let r = w.ctx.read_response(id).unwrap();
                assert_eq!(r.hovered(), r.rect.contains(pos2(300.0, 16.0)), "{i}");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tabs_closed_at_one_place() {
        // In a strip scrolled to its middle, by its hidden tabs.
        let (dir, mut w) = full_strip("middle", 20);
        w.frame(vec![pointer(300.0, 16.0), wheel(-1000.0, Modifiers::NONE)]);
        w.wait(60);
        let at = |w: &Window| {
            (0..w.app.tabs.len())
                .find(|&i| w.left_of(i) > 200.0)
                .unwrap()
        };
        let first = at(&w);
        assert!(first > 5);
        let x = w.left_of(first) + 50.0;
        for _ in 0..3 {
            w.click(x, Middle);
            w.wait(60);
        }
        let closed: Vec<PathBuf> = (first + 1..=first + 3)
            .map(|i| dir.join(format!("{i}.pdf")))
            .collect();
        assert_eq!(w.app.closed, closed);
        w.frame(vec![pointer(x, 300.0)]);
        w.wait(60);
        assert_eq!(at(&w), first, "it stays where it was scrolled to");
        // Also if a tab was shown before.
        w.frame(vec![pointer(x, 16.0), wheel(1000.0, Modifiers::NONE)]);
        w.wait(60);
        w.click(150.0 + MENU, Primary);
        assert_eq!(w.app.active, 1);
        w.frame(vec![wheel(-1000.0, Modifiers::NONE)]);
        w.wait(60);
        let scrolled = w.left_of(0);
        assert!(scrolled < -500.0);
        w.frame(vec![pointer(x, 300.0)]);
        w.wait(60);
        assert_eq!(w.left_of(0), scrolled);
        std::fs::remove_dir_all(dir).unwrap();

        // By their crosses, in a strip with room: the tabs left do not grow.
        let (dir, mut w) = full_strip("crosses", 4);
        let width = w.left_of(1) - w.left_of(0);
        let x = w.left_of(2) - 13.0;
        for _ in 0..2 {
            w.click(x, Primary);
            w.wait(30);
        }
        assert_eq!(w.labels(), ["1.pdf", "4.pdf"]);
        assert_eq!(w.app.active, 0);
        w.frame(vec![pointer(x, 300.0)]);
        w.wait(30);
        assert!(w.left_of(1) - w.left_of(0) > width);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_tab_dragged_to_the_end_of_a_full_strip() {
        let (dir, mut w) = full_strip("drag", 12);
        w.frame(vec![pointer(50.0 + MENU, 16.0)]);
        w.frame(vec![button(50.0 + MENU, Primary, true)]);
        for x in (50..=590).step_by(30) {
            w.frame(vec![pointer(x as f32 + MENU, 16.0)]);
        }
        w.wait(180);
        w.frame(vec![button(590.0 + MENU, Primary, false)]);
        w.wait(30);
        assert_eq!(w.labels()[11], "1.pdf");
        assert!(w.app.active == 11 && w.is_in_view(11));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The curves on either side of the tab shown are drawn in full, also
    /// at the ends of the strip.
    #[test]
    fn the_tab_shown_is_not_cut_off() {
        for files in [1, 3, 12] {
            let (dir, mut w) = full_strip("curves", files);
            for active in [0, files - 1] {
                w.app.activate(0, active);
                w.wait(60);
                let edge = w.shapes.iter().find_map(|s| match &s.shape {
                    egui::Shape::Path(p) if !p.closed && p.points.len() > 30 => {
                        Some((egui::Rect::from_points(&p.points), s.clip_rect))
                    }
                    _ => None,
                });
                let (edge, clip) = edge.expect("the edge of the tab");
                assert!(edge.width() > 100.0 && edge.bottom() == strip::STRIP);
                assert!(clip.contains_rect(edge), "{edge:?} in {clip:?}");
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// A turn of the wheel goes on for some frames.
    #[test]
    fn the_wheel_turns_for_the_tab_that_was_shown() {
        let (dir, mut w) = full_strip("wheel", 2);
        for modifiers in [Modifiers::COMMAND, Modifiers::NONE] {
            w.frame(vec![pointer(300.0, 300.0)]);
            w.frame(vec![wheel(-120.0, modifiers)]);
            w.wait(2);
            w.key(Modifiers::CTRL, Key::Tab);
            w.wait(30);
            assert_eq!(w.app.active, 1);
            assert_eq!(w.app.tabs[1].fixed_zoom(), None);
            assert_eq!(w.app.tabs[1].place().y, 0.0);
            w.key(Modifiers::CTRL, Key::Tab);
        }
        assert!(w.app.tabs[0].fixed_zoom().is_some());
        assert!(w.app.tabs[0].place().y > 0.0);
        // One begun there is for it, however soon.
        w.frame(vec![wheel(-120.0, Modifiers::COMMAND)]);
        w.key(Modifiers::CTRL, Key::Tab);
        w.frame(vec![wheel(-120.0, Modifiers::NONE)]);
        w.wait(30);
        assert!(w.app.tabs[1].place().y > 0.0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The card of a link stays while the pointer is on it, and only what is
    /// in it scrolls then.
    #[test]
    fn the_pointer_goes_into_the_card_of_a_link() {
        let mut w = Window::new(Message::Open {
            pdf: fixture("refs.pdf"),
        });
        w.until(|app| app.tabs[0].link_to(0, "table.3").is_some());
        w.until(|app| !app.tabs[0].waits());
        // The view is what is left of the window below the bar.
        let at = w.app.tabs[0].link_to(0, "table.3").unwrap();
        let link = w.size - w.app.tabs[0].view_size() + at;
        w.frame(vec![pointer(link.x, link.y)]);
        assert!(w.app.tabs[0].card_shown().is_none(), "not at once");
        w.until(|app| app.tabs[0].card_shown().is_some());
        let card = w.app.tabs[0].card_shown().unwrap();
        assert!(!card.contains(link.to_pos2()));
        w.wait(3);

        let inside = card.center();
        w.frame(vec![pointer(inside.x, inside.y)]);
        let end = Instant::now() + Duration::from_millis(500);
        w.until(|_| Instant::now() > end);
        assert_eq!(w.app.tabs[0].card_shown(), Some(card));
        let before = w.app.tabs[0].card_offset().unwrap();
        w.frame(vec![wheel(-200.0, Modifiers::NONE)]);
        w.wait(30);
        let after = w.app.tabs[0].card_offset().unwrap();
        assert!(after.y > before.y + 100.0, "{before:?} {after:?}");
        // To the end of the page in it, and not on from there.
        w.frame(vec![wheel(-5000.0, Modifiers::NONE)]);
        w.wait(60);
        assert_eq!(w.app.tabs[0].place().y, 0.0);
        w.frame(vec![wheel(-100.0, Modifiers::COMMAND)]);
        w.wait(30);
        assert_eq!(w.app.tabs[0].fixed_zoom(), None);
        assert_eq!(w.app.tabs[0].card_shown(), Some(card));

        // It closes a moment after the pointer has left it.
        w.frame(vec![pointer(5.0, 490.0)]);
        assert!(w.app.tabs[0].card_shown().is_some());
        w.until(|app| app.tabs[0].card_shown().is_none());
        assert_eq!(w.app.tabs[0].place().y, 0.0);
        w.frame(vec![wheel(-100.0, Modifiers::NONE)]);
        w.wait(30);
        assert!(w.app.tabs[0].place().y > 0.0);
    }

    /// Whether the tabs of the first window are for these files, and which is
    /// shown.
    fn has_tabs(w: &Window, files: &[&PathBuf], shown: usize) -> bool {
        has(&w.app, 0, files) && w.app.active == shown
    }

    /// The tabs are there again at the next start, each where it was, and
    /// only the one shown is opened.
    #[test]
    fn the_tabs_come_back_at_the_next_start() {
        let dir = folder("tabs-back", &["a.pdf", "b.pdf", "c.pdf", "d.pdf"]);
        let [a, b, c, d] = ["a.pdf", "b.pdf", "c.pdf", "d.pdf"].map(|f| dir.join(f));
        let state = dir.join("state");
        let is_open = |w: &Window| -> Vec<bool> {
            let tabs = w.app.tabs.iter();
            tabs.map(|t| t.doc.is_some() || t.loading.is_some())
                .collect()
        };
        let mut w = Window::kept_in(&state, Message::Activate);
        w.app.show_files(0, vec![a.clone(), b.clone(), c.clone()]);
        w.until(|app| app.tabs.iter().all(|t| t.doc.is_some()));
        w.key(Modifiers::CTRL, Key::Tab);
        w.until(|app| app.active == 1 && !app.tabs[1].waits());
        w.frame(vec![pointer(300.0, 300.0)]);
        w.frame(vec![wheel(-120.0, Modifiers::NONE)]);
        w.wait(40);
        let place = w.tab().place();
        assert!(place.y > 0.0);
        // Ended without a word: what was noted meanwhile counts.
        sleep(&mut w, 200);
        w.app.sh.store.flush();
        drop(w);

        let mut w = Window::kept_in(&state, Message::Activate);
        assert!(has_tabs(&w, &[&a, &b, &c], 1));
        assert_eq!(is_open(&w), [false, true, false]);
        w.until(|app| app.tabs[1].doc.is_some() && !app.tabs[1].waits());
        assert_eq!(w.tab().place(), place);
        assert_eq!(is_open(&w), [false, true, false]);
        w.key(Modifiers::CTRL, Key::Tab);
        w.until(|app| app.active == 2 && app.tabs[2].doc.is_some());
        assert_eq!(is_open(&w), [false, true, true]);
        w.app.finish();
        drop(w);

        // With a file, that one is in front, and the others are behind it.
        let mut w = Window::kept_in(&state, Message::Open { pdf: d.clone() });
        w.until(|app| app.active == 3 && app.tabs[3].doc.is_some());
        assert!(has_tabs(&w, &[&a, &b, &c, &d], 3));
        assert_eq!(is_open(&w), [false, false, false, true]);
        w.app.finish();
        drop(w);
        // One of them has its tab already. A file that is gone has none.
        std::fs::remove_file(&c).unwrap();
        let mut w = Window::kept_in(&state, Message::Open { pdf: a.clone() });
        w.until(|app| app.active == 0 && app.tabs[0].doc.is_some());
        assert!(has_tabs(&w, &[&a, &b, &d], 0));

        // Switched off, there are none.
        w.app.choose(0, top::Choice::RestoreTabs(false));
        w.wait(2);
        w.app.finish();
        drop(w);
        let mut w = Window::kept_in(&state, Message::Activate);
        assert!(w.tab().path.is_none() && w.app.tabs.len() == 1);
        w.app.choose(0, top::Choice::RestoreTabs(true));
        w.app.show_files(0, vec![b.clone()]);
        w.until(|app| app.tabs[0].doc.is_some());
        w.app.finish();
        drop(w);
        let w = Window::kept_in(&state, Message::Activate);
        assert!(has_tabs(&w, &[&b], 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Those of all windows, but for the windows closed before the last one,
    /// and none if the last tab was closed.
    #[test]
    fn the_tabs_of_all_windows_come_back() {
        let dir = folder("windows-back", &["a.pdf", "b.pdf", "c.pdf"]);
        let [a, b, c] = ["a.pdf", "b.pdf", "c.pdf"].map(|f| dir.join(f));
        let [state, later] = ["state", "later"].map(|f| dir.join(f));
        let two = |state: &Path| {
            let mut w = Window::kept_in(state, Message::Activate);
            w.app.show_files(0, vec![a.clone(), b.clone(), c.clone()]);
            w.until(|app| app.tabs.iter().all(|t| t.doc.is_some()));
            w.until(|app| !app.tabs[app.active].waits());
            let id = w.take_out(1);
            w.until_all(|app| !app.windows[1].tabs[0].waits());
            assert!(has(&w.app, 0, &[&a, &c]) && has(&w.app, 1, &[&b]));
            (w, id)
        };
        let (mut w, _) = two(&state);
        w.app.finish();
        drop(w);
        let w = Window::kept_in(&state, Message::Activate);
        assert!(has_tabs(&w, &[&a, &c, &b], 2));
        drop(w);

        // The first window goes, then the other one.
        let state = later;
        let (mut w, id) = two(&state);
        close(&mut w, ViewportId::ROOT);
        w.until_all(|app| app.windows[0].hidden);
        close(&mut w, id);
        w.until_all(|app| app.windows.iter().all(|w| w.hidden));
        w.app.finish();
        drop(w);
        let mut w = Window::kept_in(&state, Message::Activate);
        assert!(has_tabs(&w, &[&b], 0));
        w.until(|app| app.tabs[0].doc.is_some());
        w.key(Modifiers::COMMAND, Key::W);
        w.wait(2);
        assert!(w.tab().path.is_none());
        w.app.finish();
        drop(w);
        let w = Window::kept_in(&state, Message::Activate);
        assert!(w.tab().path.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file that is still to be drawn for the first time may end texpeek:
    /// it is not to do so again at every start.
    #[test]
    fn a_file_is_not_opened_again_before_it_was_drawn() {
        let dir = folder("not-again", &["a.pdf", "b.pdf"]);
        let [a, b] = ["a.pdf", "b.pdf"].map(|f| dir.join(f));
        let state = dir.join("state");
        let mut w = Window::kept_in(&state, Message::Open { pdf: a.clone() });
        w.until(|app| app.tabs[0].doc.is_some() && !app.tabs[0].waits());
        w.wait(2);
        w.app.show_files(0, vec![b.clone()]);
        let kept = |w: &Window| w.app.kept.clone().unwrap().files;
        while !w.app.tabs[1].is_sound() {
            assert_eq!(kept(&w), std::slice::from_ref(&a));
            w.frame(Vec::new());
        }
        assert_eq!(kept(&w), [a, b]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The window with no document lists the files read last, and opens the
    /// one that is clicked. So does the menu.
    #[test]
    fn the_files_read_last_are_listed() {
        let dir = folder("read-last", &["a.pdf", "b.pdf", "c.pdf"]);
        let [a, b, c] = ["a.pdf", "b.pdf", "c.pdf"].map(|f| dir.join(f));
        let state = dir.join("state");
        let (store, _) = state::Store::open_in(state.clone());
        let at = crate::layout::Anchor {
            page: 0,
            x_pt: 0.0,
            y_pt: 0.0,
        };
        for (path, used) in [
            (&a, 100),
            (&b, 300),
            (&c, 200),
            (&dir.join("gone.pdf"), 400),
        ] {
            let position = state::Position { at, zoom: None };
            store.remember(state::File::new(path.clone(), position, used));
        }
        store.flush();
        drop(store);
        let mut w = Window::kept_in(&state, Message::Activate);
        w.until(|app| app.sh.recent.known().len() == 3);
        assert_eq!(**w.app.sh.recent.known(), [b.clone(), c.clone(), a.clone()]);
        w.wait(3);
        let row = |w: &Window, i: usize| {
            let response = w.ctx.read_response(egui::Id::unique(("recent", i)));
            response.map(|r| r.rect.center())
        };
        // As many as there is room for.
        assert!(row(&w, 2).is_some());
        w.size.y = 330.0 + strip::STRIP;
        w.wait(3);
        assert!(row(&w, 1).is_none());
        w.size.y = 500.0 + strip::STRIP;
        w.wait(3);
        let second = row(&w, 1).unwrap();
        click_at(&mut w, second);
        w.until(shows(&c));

        // It is the first one now.
        w.until(|app| app.sh.store.recent(1) == [c.clone()]);
        w.frame(vec![pointer(MENU / 2.0, 16.0)]);
        w.click(MENU / 2.0, egui::PointerButton::Primary);
        w.until(|app| app.sh.recent.known().first() == Some(&c));
        // The files are beside the first row of the menu, this one the last.
        let first = pos2(MENU + 4.0, strip::STRIP + 19.0);
        for x in (0..=180).step_by(20) {
            w.frame(vec![pointer(first.x + x as f32, first.y)]);
            w.wait(2);
        }
        click_at(&mut w, first + vec2(180.0, 60.0));
        w.until(shows(&a));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Opens the card of the link called `name` on the first page of
    /// refs.pdf. Returns where the link and the card are.
    fn card_of(w: &mut Window, name: &str) -> (egui::Pos2, egui::Rect) {
        w.until(|app| app.tabs[0].link_to(0, name).is_some());
        w.until(|app| !app.tabs[0].waits());
        let at = w.app.tabs[0].link_to(0, name).unwrap();
        let link = (w.size - w.app.tabs[0].view_size() + at).to_pos2();
        w.frame(vec![pointer(link.x, link.y)]);
        w.until(|app| app.tabs[0].card_shown().is_some());
        w.wait(3);
        (link, w.app.tabs[0].card_shown().unwrap())
    }

    fn press(at: egui::Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    /// Where there are no links, a number that is that of an entry of the
    /// references or of an equation has a card, and nothing else has.
    #[test]
    fn numbers_without_links_have_a_card() {
        let dir = folder("mentions", &["other.pdf"]);
        let pdf = dir.join("nolinks.pdf");
        std::fs::copy(fixture("nolinks.pdf"), &pdf).unwrap();
        let mut w = Window::new(Message::Open { pdf: pdf.clone() });
        w.until(shows(&pdf));
        w.until(|app| app.tabs[0].knows_page(0) && !app.tabs[0].waits());
        let rest = |w: &mut Window, words: &str| {
            let at = w.on_pages(w.tab().end_of_words(0, words).expect(words));
            w.frame(vec![pointer(at.x, at.y)]);
            at
        };
        for (words, page) in [
            ("over dogs [1]", 1),
            ("measured before [2, 3", 1),
            ("derivative of (1)", 0),
            ("Substituting (4)", 0),
        ] {
            let at = rest(&mut w, words);
            assert!(w.tab().card_shown().is_none(), "not at once: {words}");
            w.until(|app| app.tabs[0].card_shown().is_some());
            assert_eq!(w.tab().card_page(), Some(page), "{words}");
            assert!(!w.tab().card_shown().unwrap().contains(at), "{words}");
            // The pointer goes into it.
            w.wait(3);
            let inside = w.tab().card_shown().unwrap().center();
            w.frame(vec![pointer(inside.x, inside.y)]);
            sleep(&mut w, 500);
            assert!(w.tab().card_shown().is_some(), "{words}");
            // And it stays closed.
            rest(&mut w, words);
            w.key(Modifiers::NONE, Key::Escape);
            sleep(&mut w, 400);
            assert!(w.tab().card_shown().is_none(), "{words}");
        }
        for words in ["the interval [1", "parts: (1)", "Fig. (3)", "equation (9)"] {
            rest(&mut w, words);
            sleep(&mut w, 400);
            assert!(w.tab().card_shown().is_none(), "{words}");
        }
        // A double click selects it, and a click does not go anywhere.
        let at = rest(&mut w, "over dogs [1]");
        w.clicks(at, 1, 0);
        w.wait(90);
        assert_eq!(w.tab().place().y, 0.0);
        w.clicks(at, 2, 100);
        w.until(|app| app.tabs[0].has_selection());

        // The file is made anew, and says the same elsewhere.
        w.frame(vec![pointer(3.0, 490.0)]);
        let first = w.tab().docs().next();
        let bytes = std::fs::read(fixture("nolinks.pdf")).unwrap();
        std::fs::write(&pdf, [&bytes[..], b"\n"].concat()).unwrap();
        w.until(|app| app.tabs[0].docs().next() != first);
        w.until(|app| app.tabs[0].knows_page(0) && !app.tabs[0].waits());
        rest(&mut w, "over dogs [1]");
        w.until(|app| app.tabs[0].card_shown().is_some());
        assert_eq!(w.tab().card_page(), Some(1));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Neither do the names of figures, tables and theorems need links.
    #[test]
    fn names_without_links_have_a_card() {
        let mut w = Window::new(Message::Open {
            pdf: fixture("named.pdf"),
        });
        w.until(shows(&fixture("named.pdf")));
        w.until(|app| app.tabs[0].knows_page(0) && !app.tabs[0].waits());
        for (words, page) in [
            ("drawn in Fig. 1", 0),
            ("Figs. 2 and 3", 2),
            ("sizes are in Table 1", 0),
            ("By Theorem 1", 0),
        ] {
            let at = w.on_pages(w.tab().end_of_words(0, words).expect(words));
            w.frame(vec![pointer(at.x, at.y)]);
            w.until(|app| app.tabs[0].card_shown().is_some());
            assert_eq!(w.tab().card_page(), Some(page), "{words}");
            w.frame(vec![pointer(3.0, 490.0)]);
            w.until(|app| app.tabs[0].card_shown().is_none());
        }
    }

    /// The button at the foot of a card.
    fn button_of(card: Rect) -> egui::Pos2 {
        card.right_bottom() - vec2(14.0, 12.0)
    }

    fn click_at(w: &mut Window, at: egui::Pos2) {
        w.frame(vec![pointer(at.x, at.y)]);
        w.wait(2);
        w.frame(vec![press(at, true)]);
        w.frame(vec![press(at, false)]);
        w.wait(2);
    }

    /// Where the pinned cards are.
    fn pins(w: &Window) -> Vec<Rect> {
        let pins = w.app.tabs[w.app.active].pins().iter();
        pins.map(|p| p.on_screen().expect("on screen")).collect()
    }

    /// Pins the card of the link called `name`.
    fn pin(w: &mut Window, name: &str) -> Rect {
        let (_, card) = card_of(w, name);
        click_at(w, button_of(card));
        assert!(w.app.tabs[0].card_shown().is_none());
        *pins(w).last().unwrap()
    }

    /// Draws frames for a while.
    fn sleep(w: &mut Window, ms: u64) {
        let end = Instant::now() + Duration::from_millis(ms);
        w.until(|_| Instant::now() > end);
    }

    /// It stays where it is whatever the pages do, until it is closed.
    #[test]
    fn a_card_is_pinned() {
        let mut w = opened("refs.pdf");
        w.until(|app| app.tabs[0].link_to(0, "table.3").is_some());
        let link = w.on_pages(w.tab().link_to(0, "table.3").unwrap());
        let card = pin(&mut w, "table.3");
        let view = Rect::from_min_size(w.on_pages(vec2(0.0, 0.0)), w.tab().view_size());
        assert!(view.contains_rect(card), "{card:?}");
        assert!(!card.contains(link));
        w.frame(vec![pointer(3.0, 490.0)]);
        sleep(&mut w, 500);
        assert_eq!(pins(&w), [card]);
        // Scrolled, zoomed, and with the key that closes other cards.
        w.frame(vec![wheel(-300.0, Modifiers::NONE)]);
        w.wait(30);
        w.frame(vec![wheel(-20.0, Modifiers::COMMAND)]);
        w.key(Modifiers::NONE, Key::Escape);
        w.wait(30);
        assert!(w.tab().place().y > 0.0 && w.tab().fixed_zoom().is_some());
        assert_eq!(pins(&w), [card]);

        // On it, the wheel is for the page in it, and nothing for the pages.
        let shown = |w: &Window| w.tab().pins()[0].shows();
        let (place, zoom, before) = (w.tab().place(), w.tab().fixed_zoom(), shown(&w));
        let inside = card.center() - vec2(0.0, 12.0);
        w.frame(vec![pointer(inside.x, inside.y)]);
        w.frame(vec![wheel(-100.0, Modifiers::NONE)]);
        w.wait(30);
        w.frame(vec![wheel(-20.0, Modifiers::COMMAND)]);
        w.wait(30);
        assert!(shown(&w).2.y > before.2.y + 50.0, "{:?}", shown(&w));
        w.frame(vec![press(inside, true)]);
        for i in 1..=5 {
            w.frame(vec![pointer(
                inside.x - 9.0 * i as f32,
                inside.y + 30.0 * i as f32,
            )]);
        }
        let end = inside + vec2(-45.0, 150.0);
        w.frame(vec![press(end, false)]);
        w.wait(90);
        w.clicks(inside, 2, 100);
        assert!(!w.tab().has_selection());
        assert_eq!(w.tab().sources_asked, 0);
        assert_eq!((w.tab().place(), w.tab().fixed_zoom()), (place, zoom));
        assert_eq!(pins(&w), [card]);

        // It is moved by its foot, and stays in the view.
        for (by, is_out) in [(vec2(-60.0, 80.0), false), (vec2(-2000.0, 2000.0), true)] {
            let was = pins(&w)[0];
            let foot = was.left_bottom() + vec2(60.0, -12.0);
            w.frame(vec![pointer(foot.x, foot.y)]);
            w.frame(vec![press(foot, true)]);
            for i in 1..=4 {
                let at = foot + by * (i as f32 / 4.0);
                w.frame(vec![pointer(at.x, at.y)]);
            }
            w.frame(vec![press(foot + by, false)]);
            w.wait(2);
            let is = pins(&w)[0];
            assert!(view.contains_rect(is), "{is:?}");
            assert!(
                is_out || (is.min - was.min - by).length() < 1.0,
                "{was:?} {is:?}"
            );
        }
        // Also in a smaller window.
        w.size = vec2(300.0, 260.0);
        w.wait(3);
        let view = Rect::from_min_size(w.on_pages(vec2(0.0, 0.0)), w.tab().view_size());
        assert!(view.contains_rect(pins(&w)[0]), "{:?}", pins(&w));

        let close = button_of(pins(&w)[0]);
        click_at(&mut w, close);
        assert!(w.tab().pins().is_empty());
        assert_eq!(w.tab().sources_asked, 0);
    }

    #[test]
    fn several_cards_are_pinned() {
        let mut w = opened("refs.pdf");
        w.size = vec2(1000.0, 900.0);
        w.wait(3);
        let first = pin(&mut w, "table.3");
        let second = pin(&mut w, "figure.5");
        assert_eq!(pins(&w), [first, second]);
        assert!(!first.intersects(second), "{first:?} {second:?}");
        // The same one is not there twice.
        pin(&mut w, "table.3");
        assert_eq!(w.tab().pins().len(), 2);

        // They make way for the search bar, and are back after it.
        let before = pins(&w);
        w.key(Modifiers::COMMAND, Key::F);
        w.wait(3);
        let top = w.on_pages(vec2(0.0, 0.0)).y;
        let now = pins(&w);
        assert!(now.iter().all(|r| r.top() >= top + 52.0), "{now:?}");
        assert!(!now[0].intersects(now[1]), "{now:?}");
        w.key(Modifiers::NONE, Key::Escape);
        w.wait(3);
        assert_eq!(pins(&w), before);

        // The pages in them get the color of the others.
        w.key(Modifiers::COMMAND, Key::I);
        w.until(|app| app.tabs[0].pins().iter().all(|p| p.is_dark()));

        // They are there again after another tab.
        w.open(&fixture("links.pdf"));
        w.until(|app| app.active == 1 && app.tabs[1].is_ready());
        w.wait(3);
        assert!(w.tab().pins().is_empty());
        w.key(Modifiers::CTRL, Key::Tab);
        w.wait(3);
        assert_eq!(w.app.active, 0);
        assert_eq!(pins(&w), before);
    }

    /// A pinned card shows what it is about in the new version of the file,
    /// wherever that is, and goes if it is not there any more.
    #[test]
    fn a_pinned_card_follows_the_file() {
        let dir = folder("pinned", &["other.pdf"]);
        let pdf = dir.join("refs.pdf");
        std::fs::copy(fixture("refs.pdf"), &pdf).unwrap();
        let mut w = Window::new(Message::Open { pdf: pdf.clone() });
        w.until(shows(&pdf));
        w.wait(3);
        w.until(|app| app.tabs[0].knows_page(0));
        pin(&mut w, "table.3");
        let card = pin(&mut w, "figure.5");
        let scrolled = card.center() - vec2(0.0, 12.0);
        w.frame(vec![pointer(scrolled.x, scrolled.y)]);
        w.frame(vec![wheel(-40.0, Modifiers::NONE)]);
        w.wait(30);
        let shown = |w: &Window| -> Vec<_> { w.tab().pins().iter().map(|p| p.shows()).collect() };
        let before = shown(&w);
        assert!(before[1].2.y > 0.0);

        let bytes = std::fs::read(&pdf).unwrap();
        let write = |w: &mut Window, bytes: &[u8]| {
            let old = w.tab().docs().next().unwrap();
            std::fs::write(&pdf, bytes).unwrap();
            w.until(|app| app.tabs[0].docs().next() != Some(old));
            old
        };
        let old = write(&mut w, &[&bytes[..], b"\n"].concat());
        // Until the new pages are drawn, the old ones stay.
        assert!(w.tab().docs().any(|d| d == old));
        w.until(|app| app.tabs[0].docs().all(|d| d != old));
        let after = shown(&w);
        for (was, is) in before.iter().zip(&after) {
            assert_eq!((was.1, was.2), (is.1, is.2));
            assert_ne!(was.0, is.0);
        }
        assert_eq!(after.len(), 2);

        // In another tab, too, the file goes on.
        w.open(&fixture("links.pdf"));
        w.until(|app| app.active == 1 && app.tabs[1].is_ready());
        let old = w.app.tabs[0].docs().next().unwrap();
        std::fs::write(&pdf, &bytes).unwrap();
        w.until(|app| app.tabs[0].docs().next() != Some(old));
        w.key(Modifiers::CTRL, Key::Tab);
        w.until(|app| app.tabs[0].docs().all(|d| d != old));
        assert_eq!(shown(&w).len(), 2);
        assert_eq!(shown(&w)[1].2, before[1].2);

        // Nothing of the kind is in this one.
        let old = write(&mut w, &std::fs::read(fixture("links.pdf")).unwrap());
        w.until(|app| app.tabs[0].pins().is_empty());
        w.until(|app| app.tabs[0].docs().all(|d| d != old));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The same where there are no links, with the equation on another page
    /// in the new version.
    #[test]
    fn a_pinned_equation_is_found_again() {
        let words = "The quick brown fox jumps over the lazy dog, and then again, and so on";
        let body = |from: f32, n: usize| -> String {
            let line = |i: usize| {
                let y = from - 14.0 * i as f32;
                format!("1 0 0 1 100 {y} Tm ({words}) Tj ")
            };
            (0..n).map(line).collect()
        };
        let equation = "1 0 0 1 250 600 Tm (E = m c + 2 a) Tj 1 0 0 1 480 600 Tm (\\(1\\)) Tj ";
        let mention = "1 0 0 1 100 700 Tm (As is shown in \\(1\\), the fox is quick.) Tj ";
        let page = |parts: &[&str]| format!("BT /F 10 Tf {} ET", parts.concat());
        let (above, below) = (body(680.0, 4), body(570.0, 6));
        let with = page(&[mention, &above, equation, &below]);
        let first = page(&[mention, &above, &below]);
        let second = page(&[&above, equation, &below]);
        let file = |pages: &[&str]| {
            let pages: Vec<_> = pages
                .iter()
                .map(|p| ("/MediaBox[0 0 600 800]", *p))
                .collect();
            crate::render::tests::small_file(&pages)
        };
        let dir = folder("pinned-equation", &["other.pdf"]);
        let pdf = dir.join("paper.pdf");
        std::fs::write(&pdf, file(&[&with])).unwrap();
        let mut w = Window::new(Message::Open { pdf: pdf.clone() });
        w.until(shows(&pdf));
        w.until(|app| app.tabs[0].knows_page(0) && !app.tabs[0].waits());
        let at = w.on_pages(w.tab().end_of_words(0, "shown in (1)").unwrap());
        w.frame(vec![pointer(at.x, at.y)]);
        w.until(|app| app.tabs[0].card_shown().is_some());
        w.wait(3);
        let card = w.tab().card_shown().unwrap();
        click_at(&mut w, button_of(card));
        assert_eq!(w.tab().pins()[0].shows().1, 0);
        std::fs::write(&pdf, file(&[&first, &second])).unwrap();
        w.until(|app| app.tabs[0].pins()[0].shows().1 == 1);
        std::fs::write(&pdf, file(&[&first, &first])).unwrap();
        w.until(|app| app.tabs[0].pins().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Up to its very edge, the card is what the pointer is on.
    #[test]
    fn the_pages_below_a_card_get_nothing() {
        let mut w = Window::new(Message::Open {
            pdf: fixture("refs.pdf"),
        });
        let (link, card) = card_of(&mut w, "table.3");
        for i in 0..=8 {
            let x = card.left() + card.width() * i as f32 / 8.0;
            let from = pos2(
                x.clamp(card.left() + 1.0, card.right() - 1.0),
                card.bottom() - 1.0,
            );
            w.frame(vec![pointer(from.x, from.y)]);
            w.frame(vec![press(from, true)]);
            for j in 1..=5 {
                w.frame(vec![pointer(
                    from.x - 20.0 * j as f32,
                    from.y - 9.0 * j as f32,
                )]);
            }
            let to = pos2(from.x - 100.0, from.y - 45.0);
            w.frame(vec![press(to, false)]);
            assert!(!w.app.tabs[0].has_selection(), "from {from:?}");
            w.frame(vec![pointer(link.x, link.y)]);
            w.until(|app| app.tabs[0].card_shown().is_some());
            w.wait(3);
        }
    }

    /// Escape or a click closes the card, and then the pointer resting on
    /// the link does not bring it back.
    #[test]
    fn a_card_can_be_closed() {
        let mut w = Window::new(Message::Open {
            pdf: fixture("refs.pdf"),
        });
        let rest = |w: &mut Window| {
            let end = Instant::now() + Duration::from_millis(500);
            w.until(|_| Instant::now() > end);
        };
        let (link, _) = card_of(&mut w, "table.3");
        w.key(Modifiers::NONE, Key::Escape);
        assert_eq!(w.app.tabs[0].card_shown(), None);
        rest(&mut w);
        assert_eq!(w.app.tabs[0].card_shown(), None);
        // It does once the pointer has been elsewhere.
        w.frame(vec![pointer(3.0, 490.0)]);
        w.wait(2);
        let (_, card) = card_of(&mut w, "table.3");
        assert!(!card.contains(link));

        let inside = card.left_bottom() + vec2(30.0, -10.0);
        w.frame(vec![pointer(inside.x, inside.y)]);
        w.frame(vec![press(inside, true)]);
        w.frame(vec![press(inside, false)]);
        w.wait(2);
        assert_eq!(w.app.tabs[0].card_shown(), None);
        assert_eq!(w.app.tabs[0].place().y, 0.0);
    }

    /// The end of a turn of the wheel made in the card does not move the
    /// pages when the pointer has left it by then.
    #[test]
    fn the_wheel_turns_for_the_card_it_was_on() {
        let mut w = Window::new(Message::Open {
            pdf: fixture("refs.pdf"),
        });
        for modifiers in [Modifiers::NONE, Modifiers::COMMAND] {
            let (_, card) = card_of(&mut w, "table.3");
            let inside = card.center();
            w.frame(vec![pointer(inside.x, inside.y)]);
            w.frame(vec![wheel(-200.0, modifiers)]);
            w.frame(vec![pointer(3.0, 490.0)]);
            assert!(w.app.tabs[0].card_shown().is_some());
            w.wait(30);
            assert_eq!(w.app.tabs[0].place().y, 0.0);
            assert_eq!(w.app.tabs[0].fixed_zoom(), None);
        }
        // The next turn is for the pages.
        w.until(|app| app.tabs[0].card_shown().is_none());
        w.frame(vec![wheel(-100.0, Modifiers::NONE)]);
        w.wait(30);
        assert!(w.app.tabs[0].place().y > 0.0);
    }

    /// The wheel does not zoom while a dialog is open, and does so again as
    /// soon as it is closed.
    #[test]
    fn the_wheel_zooms_again_after_a_dialog() {
        let mut w = Window::new(Message::Open {
            pdf: fixture("refs.pdf"),
        });
        let turned = |w: &mut Window| {
            let before = w.app.tabs[0].fixed_zoom();
            w.frame(vec![pointer(300.0, 300.0)]);
            w.frame(vec![wheel(-20.0, Modifiers::COMMAND)]);
            w.wait(30);
            w.app.tabs[0].fixed_zoom() != before
        };
        // There is nothing to zoom while the PDF is being opened.
        w.until(|app| app.tabs[0].is_ready());
        assert!(turned(&mut w));
        for choice in [top::Choice::Shortcuts, top::Choice::InverseSearch] {
            w.app.choose(0, choice);
            w.wait(3);
            assert!(!turned(&mut w));
            w.key(Modifiers::NONE, Key::Escape);
            w.wait(3);
            assert_eq!(w.app.dialog, None);
            assert!(turned(&mut w));
            assert!(turned(&mut w));
        }
    }

    /// The card is not over the search bar, and does not outlast a change
    /// of the page color.
    #[test]
    fn the_card_makes_way() {
        let mut w = Window::new(Message::Open {
            pdf: fixture("refs.pdf"),
        });
        w.size.y = 330.0;
        let top = |w: &Window| w.size.y - w.app.tabs[0].view_size().y;
        let (link, card) = card_of(&mut w, "figure.5");
        assert!(
            card.bottom() < link.y && card.top() < top(&w) + 52.0,
            "{card:?}"
        );
        w.key(Modifiers::COMMAND, Key::I);
        w.wait(2);
        w.until(|app| app.tabs[0].card_shown().is_none());

        w.key(Modifiers::COMMAND, Key::F);
        w.frame(vec![pointer(3.0, 320.0)]);
        w.wait(2);
        let (_, card) = card_of(&mut w, "figure.5");
        assert!(card.top() >= top(&w) + 52.0, "{card:?}");
    }

    /// A turn of a wheel with notches, `n` steps down, in one frame each.
    fn notches(w: &mut Window, n: usize) {
        for _ in 0..n {
            w.frame(vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Line,
                delta: vec2(0.0, -1.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            }]);
        }
        w.wait(40);
    }

    #[test]
    fn a_wheel_turned_fast_goes_further() {
        let mut w = opened("report.pdf");
        w.frame(vec![pointer(300.0, 300.0)]);
        notches(&mut w, 1);
        let one = w.tab().place().y;
        assert!((one - 40.0).abs() < 1.0, "{one}");
        // One in each frame, as when it spins.
        notches(&mut w, 10);
        let ten = w.tab().place().y - one;
        assert!(ten > 1000.0, "{ten}");
        // Over the card of a link, it goes step by step.
        let mut w = Window::new(Message::Open {
            pdf: fixture("refs.pdf"),
        });
        let (_, card) = card_of(&mut w, "table.3");
        w.frame(vec![pointer(card.center().x, card.center().y)]);
        let before = w.tab().card_offset().unwrap().y;
        notches(&mut w, 4);
        let went = w.tab().card_offset().unwrap().y - before;
        assert!((went - 160.0).abs() < 1.0, "{went}");
        assert_eq!(w.tab().place().y, 0.0);
    }

    /// A build leaves the pages where they are and marks nothing, also soon
    /// after a search that the user asked for.
    #[test]
    fn a_build_does_not_move_the_pages() {
        let dir = folder("build", &[]);
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["sample.pdf", "sample.synctex.gz", "sample.tex"] {
            std::fs::copy(fixture(f), dir.join(f)).unwrap();
        }
        let pdf = dir.join("sample.pdf");
        let written = std::fs::read(&pdf).unwrap();
        let build = |w: &mut Window| {
            let before = w.tab().docs().next();
            // Another time than before, wherever times are coarse. A copy
            // would have that of the original on Windows.
            std::thread::sleep(Duration::from_millis(20));
            std::fs::write(&pdf, &written).unwrap();
            w.until(|app| app.tabs[0].docs().next() != before);
            // Time for the answer to a search made then.
            let end = Instant::now() + Duration::from_millis(500);
            w.until(|_| Instant::now() > end);
        };
        let mut w = Window::new(Message::Open { pdf: pdf.clone() });
        w.until(shows(&pdf));
        w.ask(Message::Forward {
            pdf: pdf.clone(),
            tex: dir.join("sample.tex"),
            line: 100,
        });
        w.until(|app| app.tabs[0].is_marked());
        w.wait(3);
        let found = w.tab().place();
        assert!(found.y > 1000.0);
        w.until(|app| !app.tabs[0].is_marked());
        build(&mut w);
        assert_eq!(w.tab().place(), found);
        assert!(!w.tab().is_marked());
        // Nor does it take the reader back there.
        w.frame(vec![pointer(300.0, 300.0)]);
        notches(&mut w, 3);
        let read = w.tab().place();
        assert_ne!(read, found);
        build(&mut w);
        assert_eq!(w.tab().place(), read);
        assert!(!w.tab().is_marked());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A folder with a PDF of its own, which is shown to the last tile.
    fn building(name: &str, pdf: &str) -> (Window, PathBuf) {
        let dir = folder(name, &[]);
        std::fs::create_dir_all(&dir).unwrap();
        let to = dir.join("main.pdf");
        std::fs::copy(fixture(pdf), &to).unwrap();
        let mut w = Window::new(Message::Open { pdf: to.clone() });
        w.until(shows(&to));
        w.wait(3);
        (w, to)
    }

    /// Writes the PDF anew, as a build does, and waits for it to be loaded:
    /// for the first frame that could show it.
    fn rebuild(w: &mut Window, pdf: &Path, with: &str) {
        let before = w.tab().docs().next();
        // Another time than before, wherever times are coarse.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(pdf, std::fs::read(fixture(with)).unwrap()).unwrap();
        w.until(|app| app.tabs[0].docs().next() != before);
    }

    /// Draws frames until nothing is held any more, with `each` for those
    /// in which something is. There is at least one.
    fn while_held(w: &mut Window, mut each: impl FnMut(&mut Window)) {
        assert!(w.tab().holds());
        let end = Instant::now() + Duration::from_secs(20);
        while w.tab().holds() {
            assert!(Instant::now() < end, "held too long");
            each(w);
            std::thread::sleep(Duration::from_millis(1));
            w.frame(Vec::new());
        }
    }

    /// The pages in view are those of the document, all of them and sharp.
    fn is_all_new(w: &mut Window) {
        let doc = w.tab().docs().next().unwrap();
        let drawn = w.pictures();
        assert!(!drawn.is_empty());
        for (key, _) in &drawn {
            assert!(key.doc == doc && !key.is_thumb(), "{key:?}");
        }
        w.until(|app| !app.tabs[0].waits());
        assert_eq!(w.pictures(), drawn);
    }

    /// What a build changed is shown in one frame: until all of it in view
    /// is there, the pages stay as they were.
    #[test]
    fn a_build_is_shown_in_one_piece() {
        let (mut w, pdf) = building("piece", "report.pdf");
        w.frame(vec![pointer(300.0, 300.0)]);
        notches(&mut w, 3);
        w.until(|app| !app.tabs[0].waits());
        let before = w.pictures();
        assert!(before.len() > 2);
        rebuild(&mut w, &pdf, "report.pdf");
        while_held(&mut w, |w| assert_eq!(w.pictures(), before));
        is_all_new(&mut w);
        // One build after the other: never two of them in one frame, and
        // never less than all.
        for pause in [0, 5, 30] {
            let whole = w.pictures().len();
            rebuild(&mut w, &pdf, "report.pdf");
            let end = Instant::now() + Duration::from_millis(pause);
            let one = |w: &Window| {
                let drawn = w.pictures();
                assert_eq!(drawn.len(), whole);
                assert!(drawn.iter().all(|(k, _)| k.doc == drawn[0].0.doc));
            };
            while Instant::now() < end {
                one(&w);
                w.frame(Vec::new());
            }
            one(&w);
        }
        w.until(|app| !app.tabs[0].waits());
        is_all_new(&mut w);
        // A shorter document: the pages do not move before it is there.
        w.key(Modifiers::NONE, Key::End);
        w.until(|app| !app.tabs[0].waits());
        let before = w.pictures();
        rebuild(&mut w, &pdf, "links.pdf");
        while_held(&mut w, |w| assert_eq!(w.pictures(), before));
        is_all_new(&mut w);
        std::fs::remove_dir_all(pdf.parent().unwrap()).unwrap();
    }

    /// What was found and selected in the pages stays marked on them until
    /// the new ones are shown.
    #[test]
    fn marks_stay_on_pages_that_stay() {
        let (mut w, pdf) = building("marks", "report.pdf");
        // Text selected by a drag, and what is searched for.
        let (from, to) = (
            w.on_pages(vec2(90.0, 200.0)),
            w.on_pages(vec2(400.0, 330.0)),
        );
        w.until(|app| app.tabs[0].knows_page(0));
        w.frame(vec![pointer(from.x, from.y)]);
        w.frame(vec![press(from, true)]);
        w.frame(vec![pointer(to.x, to.y)]);
        w.frame(vec![press(to, false)]);
        w.wait(3);
        assert!(w.tab().has_selection());
        w.key(Modifiers::COMMAND, Key::F);
        typed(&mut w, "the");
        w.until(|app| !app.tabs[0].waits() && app.tabs[0].has_searched());
        // The scroll bar changes its color in some frames.
        w.wait(30);
        // All that is drawn on the pages, but not on what lies over them.
        let on_pages = |w: &Window| {
            let (first, _) = w.pictures()[0];
            let is_first = |s: &&egui::epaint::ClippedShape| {
                let id = s.shape.texture_id();
                w.app.sh.cache.find(|t| t.id() == id) == Some(first)
            };
            let clip = w.shapes.iter().find(is_first).unwrap().clip_rect;
            let shapes = w.shapes.iter().filter(|s| s.clip_rect == clip);
            shapes.map(|s| format!("{:?}", s.shape)).collect::<Vec<_>>()
        };
        let before = on_pages(&w);
        assert!(before.len() > w.pictures().len() + 2);
        rebuild(&mut w, &pdf, "links.pdf");
        while_held(&mut w, |w| assert_eq!(on_pages(w), before));
        assert_ne!(on_pages(&w), before);
        std::fs::remove_dir_all(pdf.parent().unwrap()).unwrap();
    }

    /// So is another color of the pages, with what is around them.
    #[test]
    fn a_color_is_shown_in_one_piece() {
        let mut w = opened("report.pdf");
        w.until(|app| !app.tabs[0].waits());
        let day = w.pictures();
        assert!(!w.is_night());
        w.app.sh.toggle_night();
        w.frame(Vec::new());
        while_held(&mut w, |w| {
            assert_eq!(w.pictures(), day);
            assert!(!w.is_night());
        });
        assert!(w.is_night());
        assert!(w.pictures().iter().all(|(k, _)| k.dark.is_some()));
        is_all_new(&mut w);
        // Back to pages that are there still.
        w.app.sh.toggle_night();
        w.frame(Vec::new());
        assert!(!w.tab().holds() && !w.is_night());
        assert_eq!(w.pictures(), day);
        // Another color meanwhile that is only a tint.
        w.app.sh.toggle_night();
        w.frame(Vec::new());
        w.app.sh.set_paper(Paper::Sepia);
        w.frame(Vec::new());
        assert!(!w.tab().holds() && !w.is_night());
        assert_eq!(w.pictures(), day);
    }

    /// Nothing is held where there is nothing to hold, or where it would
    /// keep the reader waiting.
    #[test]
    fn pages_not_seen_before_come_bit_by_bit() {
        let dir = folder("bits", &[]);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("main.pdf");
        std::fs::copy(fixture("report.pdf"), &pdf).unwrap();
        // A document just opened.
        let mut w = Window::new(Message::Open { pdf: pdf.clone() });
        while w.app.tabs[0].doc.is_none() || w.tab().waits() {
            w.frame(Vec::new());
            assert!(!w.tab().holds());
        }
        // Pages gone to in the middle of a build that were not in view.
        rebuild(&mut w, &pdf, "report.pdf");
        assert!(w.tab().holds());
        w.key(Modifiers::NONE, Key::End);
        assert!(w.tab().place().y > 1000.0);
        assert!(!w.tab().holds());
        w.until(|app| !app.tabs[0].waits());
        // Another zoom.
        rebuild(&mut w, &pdf, "report.pdf");
        assert!(w.tab().holds());
        w.key(Modifiers::COMMAND, Key::Plus);
        assert!(!w.tab().holds());
        w.until(|app| !app.tabs[0].waits());
        // Tiles that never come.
        rebuild(&mut w, &pdf, "report.pdf");
        assert!(w.tab().holds());
        let active = w.app.active;
        w.app.tabs[active].break_tiles();
        w.frame(Vec::new());
        assert!(!w.tab().holds());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Presses and lets go of the first button at `at`.
    fn press_at(w: &mut Window, at: egui::Pos2) {
        w.frame(vec![pointer(at.x, at.y)]);
        w.frame(vec![press(at, true)]);
        w.frame(vec![press(at, false)]);
        w.wait(3);
    }

    fn typed(w: &mut Window, text: &str) {
        w.frame(vec![Event::Text(text.to_owned())]);
    }

    #[test]
    fn the_command_for_inverse_search_can_be_set() {
        let mut w = opened("sample.pdf");
        let row = Row::new(egui::Rect::from_min_size(egui::Pos2::ZERO, w.size), false);
        press_at(&mut w, row.menu.center());
        assert!(egui::Popup::is_any_open(&w.ctx));
        w.key(Modifiers::NONE, Key::Escape);
        w.wait(2);
        assert!(!egui::Popup::is_any_open(&w.ctx));

        let pdf = fixture("sample.pdf");
        w.app.sh.editor.command = Some("given %f".into());
        let in_box = |w: &Window| match &w.app.dialog {
            Some(Dialog::InverseSearch { text, .. }) => text.clone(),
            _ => panic!("no dialog"),
        };
        // The command in use is there to be seen. Saved as it is, nothing
        // is set.
        w.app.choose(0, top::Choice::InverseSearch);
        w.until(|app| app.default_command.get().is_some());
        w.wait(3);
        assert_eq!(in_box(&w), "given %f");
        w.key(Modifiers::NONE, Key::Enter);
        w.wait(3);
        assert_eq!(w.app.dialog, None);
        assert_eq!(w.app.sh.settings.inverse, None);
        w.app.choose(0, top::Choice::InverseSearch);
        w.until(|app| app.default_command.get().is_some());
        w.wait(3);
        // What is typed is for it, not for the pages.
        w.key(Modifiers::COMMAND, Key::A);
        typed(&mut w, "vim +%l");
        w.key(Modifiers::NONE, Key::End);
        w.key(Modifiers::COMMAND, Key::W);
        assert_eq!(w.tab().place().y, 0.0);
        assert!(w.app.tabs[0].path.is_some());
        // Without the file it is no use, and is not taken.
        w.key(Modifiers::NONE, Key::Enter);
        w.wait(3);
        assert!(w.app.dialog.is_some());
        assert_eq!(w.app.sh.settings.inverse, None);
        w.key(Modifiers::NONE, Key::End);
        typed(&mut w, " \"%f\"");
        w.key(Modifiers::NONE, Key::Enter);
        w.wait(3);
        assert_eq!(w.app.dialog, None);
        let set = Some("vim +%l \"%f\"");
        assert_eq!(w.app.sh.settings.inverse.as_deref(), set);
        assert_eq!(w.app.editor_of(&pdf).command, set.map(Into::into));
        // Left as it is with Escape, and none if it is emptied.
        w.app.choose(0, top::Choice::InverseSearch);
        w.wait(3);
        assert_eq!(in_box(&w), "vim +%l \"%f\"");
        typed(&mut w, "x");
        w.key(Modifiers::NONE, Key::Escape);
        w.wait(3);
        assert_eq!(w.app.dialog, None);
        assert_eq!(w.app.sh.settings.inverse.as_deref(), set);
        w.app.choose(0, top::Choice::InverseSearch);
        w.wait(3);
        w.key(Modifiers::COMMAND, Key::A);
        w.key(Modifiers::NONE, Key::Delete);
        w.key(Modifiers::NONE, Key::Enter);
        w.wait(3);
        assert_eq!(w.app.sh.settings.inverse, None);
        assert_eq!(w.app.editor_of(&pdf).command, Some("given %f".into()));
        // The keys are for the pages again.
        w.key(Modifiers::NONE, Key::End);
        w.wait(3);
        assert!(w.tab().place().y > 0.0);
    }

    /// With nothing set anywhere, it is VS Code: the one that opened the PDF
    /// shown.
    #[test]
    fn the_command_in_use_is_that_of_the_pdf_shown() {
        let dir = folder("in use", &["1.pdf", "2.pdf"]);
        let mut w = Window::new(Message::Activate);
        for name in ["1", "2"] {
            let exe = dir.join(format!("code {name}"));
            std::fs::write(&exe, "").unwrap();
            let editor = Editor {
                launched_by: Some(exe),
                ..Editor::default()
            };
            let pdf = dir.join(format!("{name}.pdf"));
            w.app.sh.editor.update(editor.clone());
            w.open(&pdf);
            w.app.note_editor(Some(pdf), editor);
        }
        for (at, name) in ["1", "2"].into_iter().enumerate() {
            w.app.activate(0, at);
            w.app.choose(0, top::Choice::InverseSearch);
            w.until(|app| app.default_command.get().is_some());
            w.wait(3);
            let exe = dir.join(format!("code {name}"));
            let shown = match &w.app.dialog {
                Some(Dialog::InverseSearch { text, .. }) => text.clone(),
                _ => panic!("no dialog"),
            };
            assert_eq!(shown, format!("\"{}\" -r -g \"%f:%l\"", exe.display()));
            w.key(Modifiers::NONE, Key::Escape);
            w.wait(3);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The menu goes on from one of its rows to the menu beside it.
    #[test]
    fn the_menu_opens_what_is_in_it() {
        let mut w = opened("sample.pdf");
        let row = Row::new(egui::Rect::from_min_size(egui::Pos2::ZERO, w.size), false);
        press_at(&mut w, row.menu.center());
        // Settings is the second of its rows, and the command the first there.
        let first = row.menu.left_bottom() + vec2(40.0, 54.0);
        w.frame(vec![pointer(first.x, first.y)]);
        w.wait(5);
        let beside = first + vec2(180.0, 0.0);
        for x in (0..=180).step_by(20) {
            w.frame(vec![pointer(first.x + x as f32, first.y)]);
        }
        press_at(&mut w, beside);
        assert!(matches!(w.app.dialog, Some(Dialog::InverseSearch { .. })));
        assert!(!egui::Popup::is_any_open(&w.ctx));
        w.key(Modifiers::NONE, Key::Escape);
        w.wait(3);
        // Help is the next, with the keys in its third row.
        press_at(&mut w, row.menu.center());
        let second = first + vec2(0.0, 30.0);
        for x in (0..=180).step_by(20) {
            w.frame(vec![pointer(second.x + x as f32, second.y)]);
            w.wait(2);
        }
        press_at(&mut w, second + vec2(180.0, 64.0));
        assert_eq!(w.app.dialog, Some(Dialog::Shortcuts));
        // A click beside it closes it.
        let beside = pos2(5.0, w.size.y - 5.0);
        press_at(&mut w, beside);
        assert_eq!(w.app.dialog, None);
    }

    /// Where the row at the top is the title bar, the window is closed and
    /// made larger and smaller there.
    #[test]
    fn the_buttons_of_the_window() {
        use egui::ViewportCommand::{Close, Maximized, Minimized};
        let mut w = opened("sample.pdf");
        w.app.own_title = true;
        w.wait(2);
        let row = Row::new(egui::Rect::from_min_size(egui::Pos2::ZERO, w.size), true);
        let buttons = row.title.unwrap().buttons;
        for (at, what) in buttons
            .into_iter()
            .zip([Minimized(true), Maximized(true), Close])
        {
            let at = at.center();
            w.frame(vec![pointer(at.x, at.y)]);
            w.frame(vec![press(at, true)]);
            assert!(!w.commands.contains(&what));
            w.frame(vec![press(at, false)]);
            assert!(w.commands.contains(&what), "{what:?}: {:?}", w.commands);
        }
        // The tab is there, right of the menu.
        assert_eq!(w.left_of(0), row.tabs.left());
    }

    #[test]
    fn only_the_pdfs_of_files_dropped() {
        let of = |files: &[&str]| pdfs_of(files.iter().map(PathBuf::from).collect());
        assert_eq!(
            of(&["a.tex", "a.pdf", "b.PDF", "a.log"]),
            [PathBuf::from("a.pdf"), PathBuf::from("b.PDF")]
        );
        assert_eq!(of(&["scan", "a.tex"]), [PathBuf::from("scan")]);
        assert_eq!(of(&["scan"]), [PathBuf::from("scan")]);
    }

    impl Window {
        fn tab(&self) -> &Tab {
            &self.app.tabs[self.app.active]
        }

        /// A place in the view of the pages, in the window.
        fn on_pages(&self, at: egui::Vec2) -> egui::Pos2 {
            (self.size - self.tab().view_size() + at).to_pos2()
        }

        /// Clicks `n` times at one place, `gap` ms apart.
        fn clicks(&mut self, at: egui::Pos2, n: usize, gap: u64) {
            self.frame(vec![Event::PointerMoved(at)]);
            for i in 0..n {
                if i > 0 {
                    // egui counts 1/60 s for each frame, texpeek has a clock.
                    std::thread::sleep(Duration::from_millis(gap));
                    self.wait(gap as usize * 60 / 1000);
                }
                for pressed in [true, false] {
                    self.frame(vec![Event::PointerButton {
                        pos: at,
                        button: Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    }]);
                }
            }
            self.wait(2);
        }
    }

    fn opened(name: &str) -> Window {
        let pdf = fixture(name);
        let mut w = Window::new(Message::Open { pdf: pdf.clone() });
        w.until(shows(&pdf));
        w.wait(3);
        w.until(|app| app.tabs[0].knows_page(0));
        w
    }

    /// The arrow for the next slide is at the same place on the next one.
    #[test]
    fn clicks_on_a_link_that_stays_under_the_pointer_all_count() {
        // Beamer names the places these go to: Navigation2 is the next slide.
        let next = "Navigation2";
        let there = |app: &App| app.tabs[0].link_to(0, next).is_some();
        let mut w = opened("beamer.pdf");
        w.until(there);
        let at = w.on_pages(w.tab().link_to(0, next).unwrap());
        let mut seen = vec![w.tab().place().y];
        for _ in 0..3 {
            w.clicks(at, 1, 0);
            seen.push(w.tab().place().y);
            std::thread::sleep(Duration::from_millis(400));
            w.wait(20);
        }
        assert!(seen.windows(2).all(|s| s[1] > s[0] + 50.0), "{seen:?}");
        // As a double click it goes one slide on, and does not ask for the
        // source of what comes up. A busy machine may be too slow for one.
        let quick = Duration::from_millis(250);
        let (mut w, mut tries) = (opened("beamer.pdf"), 0);
        loop {
            w.until(there);
            let start = Instant::now();
            w.clicks(at, 2, 10);
            if start.elapsed() < quick {
                break;
            }
            tries += 1;
            assert!(tries < 20, "too slow");
            w = opened("beamer.pdf");
        }
        assert_eq!(w.tab().place().y, seen[1]);
        assert_eq!(w.tab().sources_asked, 0);
    }

    /// A PDF without a SyncTeX file has no source to go to: a double click
    /// selects the word there, and nothing is reported.
    #[test]
    fn a_double_click_selects_a_word() {
        let mut w = opened("links.pdf");
        let at = |w: &Window, word: &str| w.on_pages(w.tab().words_at(0, word).unwrap());
        for (word, gap) in [("Introduction", 100), ("resting", 400)] {
            let place = at(&w, word);
            w.clicks(place, 2, gap);
            w.until(|app| app.tabs[0].has_selection());
            assert_eq!(w.tab().selected_text().as_deref(), Some(word));
            assert!(!w.tab().has_error());
            w.wait(90);
        }
        // A third click leaves it, and one after that drops it.
        let place = at(&w, "document tests");
        w.clicks(place, 3, 100);
        w.until(|app| app.tabs[0].has_selection());
        w.wait(90);
        assert!(w.tab().has_selection());
        w.clicks(place, 1, 0);
        assert!(!w.tab().has_selection());
        w.wait(90);
        // One that is over by the time the answer comes selects nothing.
        w.clicks(place, 2, 100);
        w.wait(90);
        let other = at(&w, "Introduction");
        w.clicks(other, 1, 0);
        let end = Instant::now() + Duration::from_millis(300);
        w.until(|_| Instant::now() > end);
        assert!(!w.tab().has_selection());
        // It waits for the text of the page.
        w.wait(90);
        w.app.tabs[0].take_page(0);
        w.clicks(other, 2, 100);
        w.until(|app| app.tabs[0].has_selection());
        assert_eq!(w.tab().selected_text().as_deref(), Some("Introduction"));

        // With a SyncTeX file it is for the source, whatever comes of it.
        let dir = folder("double-click", &["other.pdf"]);
        std::fs::copy(fixture("links.pdf"), dir.join("links.pdf")).unwrap();
        std::fs::write(dir.join("links.synctex"), "not one").unwrap();
        w.open(&dir.join("links.pdf"));
        w.until(shows(&dir.join("links.pdf")));
        w.until(|app| app.tabs[1].knows_page(0));
        w.wait(90);
        let place = at(&w, "Introduction");
        w.clicks(place, 2, 100);
        w.until(|app| app.tabs[1].has_error());
        assert!(!w.tab().has_selection());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// To egui it is the end of three clicks then.
    #[test]
    fn a_double_click_counts_whatever_was_clicked_before() {
        let mut w = opened("sample.pdf");
        let (here, there) = (vec2(200.0, 150.0), vec2(300.0, 250.0));
        let (here, there) = (w.on_pages(here), w.on_pages(there));
        for gap in [100, 400] {
            let before = w.tab().sources_asked;
            w.clicks(here, 1, 0);
            w.wait(15);
            w.clicks(there, 2, gap);
            assert_eq!(w.tab().sources_asked, before + 1, "{gap}");
            // And one after the other.
            w.wait(15);
            w.clicks(there, 4, gap);
            assert_eq!(w.tab().sources_asked, before + 3, "{gap}");
            w.wait(90);
        }
        // A slow frame has all of it.
        let two = [true, false, true, false].map(|p| press(here, p));
        w.frame(two.to_vec());
        assert_eq!(w.tab().sources_asked, 7);
    }

    /// As after a first click beside it, or one of the Back button.
    #[test]
    fn a_link_is_followed_whatever_was_clicked_before() {
        let mut w = opened("refs.pdf");
        w.until(|app| app.tabs[0].link_to(0, "figure.1").is_some());
        let at = w.on_pages(w.tab().link_to(0, "figure.1").unwrap());
        w.clicks(at + vec2(0.0, 8.0), 1, 0);
        assert_eq!(w.tab().place().y, 0.0);
        w.wait(10);
        w.clicks(at + vec2(0.0, 3.0), 1, 0);
        assert!(w.tab().place().y > 100.0);
        for with in [egui::PointerButton::Extra1, Middle] {
            w.key(Modifiers::NONE, Key::Home);
            w.wait(90);
            for pressed in [true, false] {
                let Event::PointerButton { pos, modifiers, .. } = press(at, pressed) else {
                    unreachable!()
                };
                w.frame(vec![Event::PointerButton {
                    pos,
                    button: with,
                    pressed,
                    modifiers,
                }]);
            }
            w.wait(10);
            assert_eq!(w.tab().place().y, 0.0);
            w.clicks(at, 1, 0);
            assert!(w.tab().place().y > 100.0, "{with:?}");
        }
        assert_eq!(w.tab().sources_asked, 0);
    }

    /// The last slide stops lower than the others: its arrow is not under the
    /// pointer of who clicks from slide to slide.
    #[test]
    fn clicks_on_past_the_last_slide_do_not_ask_for_the_source() {
        let mut w = opened("beamer.pdf");
        w.size.y = 600.0;
        w.wait(3);
        let at = w.on_pages(w.tab().link_to(0, "Navigation2").unwrap());
        let mut places = vec![w.tab().place().y];
        for _ in 0..7 {
            w.clicks(at, 1, 0);
            std::thread::sleep(Duration::from_millis(330));
            w.wait(18);
            places.push(w.tab().place().y);
        }
        // There are four.
        assert!(places[..4].is_sorted_by(|a, b| a < b), "{places:?}");
        assert!(places[3..].iter().all(|p| *p == places[3]), "{places:?}");
        assert_eq!(w.tab().sources_asked, 0);
        // A double click after a pause does.
        w.wait(90);
        w.clicks(at, 2, 50);
        assert_eq!(w.tab().sources_asked, 1);
    }

    /// The render thread can be at a picture that takes seconds when a page
    /// comes into view.
    #[test]
    fn clicks_before_the_links_are_known_count() {
        let mut w = opened("refs.pdf");
        let figure = w.tab().link_to(0, "figure.1").unwrap();
        let (link, text) = (w.on_pages(figure), w.on_pages(figure + vec2(0.0, 40.0)));
        // Where the view is, and how often the source was asked for, once
        // the links come.
        let known = |w: &mut Window, links: &Vec<crate::text::Link>| {
            w.app.tabs[0].give_links(0, links.clone());
            w.wait(3);
            let is = (w.tab().place().y, w.tab().sources_asked);
            w.key(Modifiers::NONE, Key::Home);
            w.wait(90);
            is
        };
        // On a link: it is followed, once for a double click.
        for n in [1, 2] {
            let links = w.app.tabs[0].take_links(0);
            w.clicks(link, n, 10);
            assert_eq!(w.tab().place().y, 0.0);
            let (place, asked) = known(&mut w, &links);
            assert!(place > 100.0 && asked == 0, "{n}: {place} {asked}");
        }
        // On the page: a double click asks for the source, and one more
        // click does not take that back.
        for (n, asked) in [(1, 0), (2, 1), (3, 2)] {
            let links = w.app.tabs[0].take_links(0);
            w.clicks(text, n, 50);
            assert_eq!(known(&mut w, &links), (0.0, asked), "{n}");
        }
    }

    #[test]
    fn a_click_before_the_links_are_known_ends_when_the_reader_goes_on() {
        let key = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        for (other, counts) in [
            (None, true),
            (Some(key(Key::N, Modifiers::NONE)), false),
            (Some(key(Key::F, Modifiers::COMMAND)), false),
            (Some(press(pos2(200.0, 300.0), true)), false),
        ] {
            let mut w = opened("refs.pdf");
            let link = w.on_pages(w.tab().link_to(0, "figure.1").unwrap());
            let links = w.app.tabs[0].take_links(0);
            w.clicks(link, 1, 0);
            assert!(!w.tab().has_decided());
            w.frame(other.iter().cloned().collect());
            w.wait(2);
            let place = w.tab().place().y;
            w.app.tabs[0].give_links(0, links);
            w.wait(3);
            assert_eq!(w.tab().place().y != place, counts, "{other:?}");
        }
    }

    /// The links would have to wait for its picture otherwise.
    #[test]
    fn what_is_on_a_page_is_asked_for_in_the_frame_that_jumps_to_it() {
        let mut w = opened("sample.pdf");
        w.wait(3);
        assert!(!w.tab().asks_for(4));
        w.frame(vec![Event::Key {
            key: Key::End,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        assert!(w.tab().asks_for(4) && !w.tab().asks_for(2));
    }

    #[test]
    fn a_double_click_does_not_wait_long_for_the_links() {
        let mut w = opened("refs.pdf");
        let figure = w.tab().link_to(0, "figure.1").unwrap();
        let text = w.on_pages(figure + vec2(0.0, 40.0));
        w.app.tabs[0].take_links(0);
        // A single click has nothing to do then, however long it takes.
        w.clicks(text, 1, 0);
        std::thread::sleep(Duration::from_millis(600));
        w.wait(90);
        assert_eq!(w.tab().sources_asked, 0);
        w.clicks(text, 2, 0);
        assert_eq!(w.tab().sources_asked, 0);
        assert!(w.wakes <= Duration::from_millis(500), "{:?}", w.wakes);
        let start = Instant::now();
        w.until(|app| app.tabs[0].has_decided());
        assert_eq!(w.tab().sources_asked, 1);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    /// The answer to a search can come at any time.
    #[test]
    fn a_click_goes_on_when_the_strip_of_an_error_comes() {
        let mut w = opened("sample.pdf");
        let (here, there) = (vec2(200.0, 150.0), vec2(300.0, 250.0));
        let (here, there) = (w.on_pages(here), w.on_pages(there));
        w.frame(vec![pointer(here.x, here.y), press(here, true)]);
        w.frame(vec![press(here, false)]);
        w.frame(vec![press(here, true)]);
        let Core { windows, sh, .. } = &mut w.app;
        let tabs = &mut windows[0].tabs;
        tabs[0].show_error(sh);
        w.wait(2);
        w.frame(vec![press(here, false)]);
        assert_eq!(w.tab().sources_asked, 1);

        let mut w = opened("refs.pdf");
        w.until(|app| app.tabs[0].link_to(0, "figure.1").is_some());
        w.frame(vec![pointer(here.x, here.y), press(here, true)]);
        w.frame(vec![pointer(here.x + 30.0, here.y)]);
        let Core { windows, sh, .. } = &mut w.app;
        let tabs = &mut windows[0].tabs;
        tabs[0].show_error(sh);
        w.wait(2);
        let before = w.tab().selected_to();
        w.frame(vec![pointer(there.x, there.y)]);
        w.frame(vec![press(there, false)]);
        assert!(w.tab().selected_to() > before);
    }

    #[test]
    fn a_double_click_opens_a_web_address_once() {
        let mut w = opened("links.pdf");
        let address = "https://example.com/texpeek";
        w.until(|app| app.tabs[0].link_to(0, address).is_some());
        let at = w.on_pages(w.tab().link_to(0, address).unwrap());
        for (gap, opened) in [(100, 1), (400, 2)] {
            w.clicks(at, 2, gap);
            assert_eq!(w.tab().addresses_opened, opened, "{gap}");
            w.wait(90);
        }
        let two = [true, false, true, false].map(|p| press(at, p));
        w.frame(two.to_vec());
        assert_eq!(w.tab().addresses_opened, 3);
        assert_eq!(w.tab().sources_asked, 0);
    }

    /// Neither does its second click follow the link below the card.
    #[test]
    fn a_double_click_on_a_card_closes_it() {
        let mut w = opened("refs.pdf");
        for gap in [100, 400] {
            let (_, card) = card_of(&mut w, "equation.2.6");
            let below = w.on_pages(w.tab().link_to(0, "figure.1").unwrap());
            assert!(card.contains(below));
            w.clicks(below, 2, gap);
            assert_eq!(w.tab().card_shown(), None);
            assert_eq!(w.tab().place().y, 0.0, "{gap}");
            assert_eq!(w.tab().sources_asked, 0, "{gap}");
            w.frame(vec![pointer(3.0, 490.0)]);
            w.wait(90);
        }
    }

    /// winit's events of a finger: the pointer is gone once it is lifted.
    #[test]
    fn a_finger_follows_links_too() {
        let tap = |w: &mut Window, at: egui::Pos2| {
            let touch = |phase| Event::Touch {
                device_id: egui::TouchDeviceId(1),
                id: egui::TouchId(1),
                phase,
                pos: at,
                force: None,
            };
            w.frame(vec![
                touch(egui::TouchPhase::Start),
                Event::PointerMoved(at),
                press(at, true),
            ]);
            w.wait(3);
            w.frame(vec![
                touch(egui::TouchPhase::End),
                press(at, false),
                Event::PointerGone,
            ]);
            w.wait(3);
        };
        let next = "Navigation2";
        let mut w = opened("beamer.pdf");
        w.until(|app| app.tabs[0].link_to(0, next).is_some());
        let at = w.on_pages(w.tab().link_to(0, next).unwrap());
        tap(&mut w, at);
        assert!(w.tab().place().y > 50.0);
        assert_eq!(w.tab().sources_asked, 0);

        let mut w = opened("sample.pdf");
        let at = w.on_pages(vec2(200.0, 150.0));
        tap(&mut w, at);
        tap(&mut w, at);
        assert_eq!(w.tab().sources_asked, 1);
    }

    #[test]
    fn a_line_searched_for_is_not_under_the_search_bar() {
        let pdf = fixture("sync/main.pdf");
        let search = Message::Forward {
            pdf: pdf.clone(),
            tex: fixture("sync/main.tex"),
            line: 21,
        };
        let mut w = Window::new(search.clone());
        w.until(|app| app.tabs[0].is_marked());
        w.wait(3);
        // To the top of the view with it, where the search bar comes.
        let at = w.on_pages(vec2(200.0, 200.0));
        w.frame(vec![pointer(at.x, at.y)]);
        let by = 30.0 - w.tab().marked_at().unwrap();
        w.frame(vec![wheel(by, Modifiers::NONE)]);
        w.wait(60);
        let again = |w: &mut Window| {
            w.ask(search.clone());
            let end = Instant::now() + Duration::from_millis(300);
            w.until(|app| Instant::now() > end && app.tabs[0].is_marked());
            w.wait(3);
            w.tab().marked_at().unwrap()
        };
        let top = again(&mut w);
        assert!((25.0..35.0).contains(&top), "{top}");
        w.key(Modifiers::COMMAND, Key::F);
        let top = again(&mut w);
        assert!(top > 52.0, "{top}");
    }

    #[test]
    fn a_click_that_closes_the_search_bar_is_not_the_first_of_two() {
        let mut w = opened("slides.pdf");
        // Where the cross is.
        w.key(Modifiers::COMMAND, Key::F);
        let y = w.on_pages(vec2(0.0, 24.0)).y;
        let mut x = w.size.x - 4.0;
        while w.tab().finds() {
            x -= 6.0;
            assert!(x > 300.0, "no cross");
            w.clicks(pos2(x, y), 1, 0);
        }
        w.wait(90);
        for gap in [100, 400] {
            w.key(Modifiers::COMMAND, Key::F);
            assert!(w.tab().finds());
            w.clicks(pos2(x - 2.0, y), 2, gap);
            assert!(!w.tab().finds() && w.tab().sources_asked == 0, "{gap}");
            w.wait(90);
        }
        // On the page, both count.
        for (gap, asked) in [(100, 1), (400, 2)] {
            w.clicks(pos2(x - 2.0, y + 60.0), 2, gap);
            assert_eq!(w.tab().sources_asked, asked, "{gap}");
            w.wait(90);
        }
    }

    impl Window {
        /// Several files, all of them opened, the first one shown.
        fn with(files: &[PathBuf]) -> Window {
            let mut w = Window::new(Message::Activate);
            SYSTEM.with_borrow_mut(|s| {
                s.place(
                    ViewportId::ROOT,
                    Rect::from_min_size(pos2(100.0, 200.0), w.size),
                )
            });
            w.app.show_files(0, files.to_vec());
            w.until(|app| app.tabs.iter().all(|t| t.doc.is_some()));
            w.until(|app| !app.tabs[app.active].waits());
            w
        }

        /// The middle of a tab of the first window.
        fn tab_at(&self, i: usize) -> Pos2 {
            let id = egui::Id::unique(("tab", self.app.tabs[i].id));
            self.ctx.read_response(id).unwrap().rect.center()
        }

        /// Presses the mouse button on a tab of the first window, and moves
        /// it to `to`, some way at a time.
        fn drag(&mut self, i: usize, to: Pos2) {
            let from = self.tab_at(i);
            self.frame(vec![Event::PointerMoved(from)]);
            self.frame(vec![press(from, true)]);
            for part in [0.3, 0.6, 1.0] {
                self.frame(vec![Event::PointerMoved(from + (to - from) * part)]);
            }
        }

        /// What eframe does for the first window if that is not drawn for a
        /// while.
        fn without_a_frame(&mut self, events: Vec<Event>) {
            let mut input = egui::RawInput {
                viewports: SYSTEM.with_borrow(|s| s.known.iter().cloned().collect()),
                focused: self.focused,
                events,
                ..Default::default()
            };
            input.events.splice(0..0, std::mem::take(&mut self.kept));
            self.app.before(&self.ctx, &mut input);
            let app = &mut self.app;
            let _ = self.ctx.run_logic(&input, |ctx| app.logic(ctx));
            self.kept = input.events;
        }

        /// The system does not say where that window is, and it is seen and
        /// has the keyboard by now: the system is to move it.
        fn has_no_place(&mut self, id: ViewportId) {
            SYSTEM.with_borrow_mut(|s| {
                s.info(id).outer_rect = None;
                s.info(id).focused = Some(true);
            });
            let at = self.app.place_of(id).unwrap();
            while self.app.windows[at].veiled > 0 {
                self.frame_of(id, Vec::new());
            }
        }

        /// Drags a tab of the first window down into a window of its own,
        /// and lets go of it.
        fn take_out(&mut self, i: usize) -> ViewportId {
            let to = pos2(300.0, 300.0);
            self.drag(i, to);
            self.frame(vec![press(to, false)]);
            self.frame(Vec::new());
            assert!(self.app.drag.is_none());
            self.app.windows.last().unwrap().id
        }

        /// Draws frames as Windows has them drawn, until `done`: of the
        /// windows that want one, the one on top gets it. The others wait,
        /// if need be for ever. `below` are the windows from the top down;
        /// new ones come up above them.
        fn top_first_until(&mut self, below: &[ViewportId], done: impl Fn(&App) -> bool) {
            for _ in 0..50 {
                if done(&self.app) {
                    return;
                }
                let new = self.app.windows.iter().rev().map(|w| w.id);
                let new = new.filter(|id| !below.contains(id));
                let order: Vec<_> = new.chain(below.iter().copied()).collect();
                let wants = |id: &&ViewportId| {
                    let mut wanted = self.wanted.iter();
                    wanted.any(|(of, delay)| of == *id && delay.is_zero())
                };
                match order.iter().find(wants) {
                    Some(id) => self.frame_of(*id, Vec::new()),
                    None => panic!("no window wants to be drawn"),
                }
            }
            panic!("the windows further down have no chance");
        }

        /// Presses the mouse button on a tab of a window that is not the
        /// first one, and moves it off the strip, without a frame of any
        /// other window.
        fn drag_in(&mut self, id: ViewportId, i: usize, to: Pos2) {
            let row = Row::new(Rect::from_min_size(Pos2::ZERO, self.size), false).tabs;
            let tabs = &self.app.windows[self.app.place_of(id).unwrap()].tabs;
            let width = strip::tab_width(row.width(), tabs.len());
            let from = row.left() + strip::width_of(i, width) + width / 2.0;
            let from = pos2(from, row.center().y);
            self.frame_of(id, vec![Event::PointerMoved(from)]);
            self.frame_of(id, vec![press(from, true)]);
            for part in [0.3, 0.6, 1.0] {
                let at = from + (to - from) * part;
                self.frame_of(id, vec![Event::PointerMoved(at)]);
            }
        }

        /// Holds a window by its only tab, with the pointer `x` along the
        /// content of window `to`, in its strip.
        fn hold(&mut self, id: ViewportId, to: ViewportId, x: f32) {
            let over = Over {
                window: Some(to),
                x,
                let_go: false,
            };
            SYSTEM.with_borrow_mut(|s| s.over = Some((id, over)));
            self.wanted = vec![(to, Duration::ZERO)];
        }

        /// Lets go of it there.
        fn let_go(&mut self) {
            let (id, to) = SYSTEM.with_borrow_mut(|s| {
                let (id, over) = s.over.as_mut().unwrap();
                over.let_go = true;
                (*id, over.window.unwrap())
            });
            self.wanted = vec![(id, Duration::ZERO), (to, Duration::ZERO)];
        }

        /// The names on the tabs in the last frame, from left to right.
        fn names_shown(&self) -> Vec<String> {
            let mut names: Vec<(f32, String)> = Vec::new();
            for s in &self.shapes {
                if let egui::Shape::Text(t) = &s.shape
                    && t.pos.y < strip::STRIP
                    && t.galley.text().ends_with(".pdf")
                {
                    names.push((t.pos.x, t.galley.text().to_owned()));
                }
            }
            names.sort_by(|a, b| a.0.total_cmp(&b.0));
            names.into_iter().map(|(_, name)| name).collect()
        }

        /// Draws frames of all windows until `done`.
        fn until_all(&mut self, done: impl Fn(&App) -> bool) {
            let end = Instant::now() + Duration::from_secs(20);
            while !done(&self.app) {
                assert!(Instant::now() < end, "waited too long");
                std::thread::sleep(Duration::from_millis(5));
                let ids: Vec<_> = self.app.windows.iter().map(|w| w.id).collect();
                for id in ids {
                    self.frame_of(id, Vec::new());
                }
            }
        }

        fn focus_on(&mut self, id: ViewportId) {
            self.focused = id == ViewportId::ROOT;
            SYSTEM.with_borrow_mut(|s| {
                for (known, info) in &mut s.known {
                    info.focused = Some(*known == id);
                }
            });
            let ids: Vec<_> = self.app.windows.iter().map(|w| w.id).collect();
            for id in ids {
                self.frame_of(id, Vec::new());
            }
        }
    }

    /// What a window has been told since this was asked last.
    fn told(id: ViewportId) -> Vec<ViewportCommand> {
        SYSTEM.with_borrow_mut(|s| {
            let of_it = s.told.extract_if(.., |(to, _)| *to == id);
            of_it.map(|(_, command)| command).collect()
        })
    }

    fn forget_told() {
        SYSTEM.with_borrow_mut(|s| s.told.clear());
    }

    fn content_of(id: ViewportId) -> Rect {
        SYSTEM.with_borrow_mut(|s| s.info(id).inner_rect.unwrap())
    }

    /// Whether the tabs of a window are these.
    fn has(app: &App, w: usize, files: &[&PathBuf]) -> bool {
        let tabs = &app.windows[w].tabs;
        tabs.len() == files.len() && tabs.iter().zip(files).all(|(t, f)| t.is_for(f))
    }

    /// Dragged off the strip, a tab becomes a window: with its page drawn,
    /// and under the pointer, before it is seen.
    #[test]
    fn a_tab_dragged_out_is_a_window() {
        let dir = folder("take-out", &["a.pdf", "b.pdf", "c.pdf"]);
        let [a, b, c] = ["a.pdf", "b.pdf", "c.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&[a.clone(), b.clone(), c.clone()]);
        // Along the strip, it is moved among the others.
        w.drag(0, w.tab_at(1) + vec2(0.0, 20.0));
        assert!(has(&w.app, 0, &[&b, &a, &c]));
        assert_eq!(w.app.windows.len(), 1);
        w.frame(vec![press(w.tab_at(1), false)]);
        // It is shown, and all of its pages in view are drawn.
        w.until(|app| app.active == 1 && !app.tabs[1].waits());

        let to = pos2(350.0, 260.0);
        w.drag(1, to);
        assert!(has(&w.app, 0, &[&b, &c]));
        assert!(has(&w.app, 1, &[&a]));
        let id = w.app.windows[1].id;
        assert!(!w.app.windows[1].tabs[0].waits(), "drawn at once");
        let content = content_of(id);
        assert_eq!(content.size(), w.size);
        let said = told(id);
        let title =
            |c: &ViewportCommand| matches!(c, ViewportCommand::Title(t) if t == "a.pdf - texpeek");
        assert!(said.iter().any(title), "{said:?}");
        let seen = said
            .iter()
            .position(|c| *c == ViewportCommand::Visible(true));
        let placed = |c: &ViewportCommand| matches!(c, ViewportCommand::OuterPosition(_));
        assert!(said.iter().position(placed) < seen, "{said:?}");
        // The pointer is on the tab in it.
        let on_tab = |w: &Window, at: Pos2| {
            let at = content_of(ViewportId::ROOT).min + at.to_vec2() - content_of(id).min;
            let row = Row::new(Rect::from_min_size(Pos2::ZERO, w.size), false);
            let tab = Rect::from_min_size(row.tabs.min, vec2(200.0, strip::STRIP));
            tab.contains(at.to_pos2())
        };
        assert!(on_tab(&w, to), "{content:?}");
        // Until the system moves it, it goes along with the pointer, also
        // where that is far outside of the old window.
        for at in [pos2(400.0, 500.0), pos2(-300.0, 900.0)] {
            w.frame(vec![Event::PointerMoved(at)]);
            assert!(on_tab(&w, at), "{:?}", content_of(id));
        }
        assert!(told(id).iter().all(placed));
        w.frame(vec![press(pos2(-300.0, 900.0), false)]);
        assert!(told(id).contains(&ViewportCommand::Focus));
        let stays = content_of(id);
        w.frame(vec![Event::PointerMoved(pos2(10.0, 200.0))]);
        assert_eq!(content_of(id), stays);
        assert!(w.app.drag.is_none());
        // The rest is as before: another drag in the old window does nothing
        // to the new one.
        w.until_all(|app| !app.windows[1].tabs[0].waits());
        w.drag(0, w.tab_at(1));
        assert!(has(&w.app, 0, &[&c, &b]));
        assert_eq!(content_of(id), stays);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same out of a window that is not the first one, which has been
    /// closed. That one has it come up in its next frame.
    #[test]
    fn a_tab_is_dragged_out_of_any_window() {
        let dir = folder("out-of-any", &["a.pdf", "b.pdf", "c.pdf"]);
        let [a, b, c] = ["a.pdf", "b.pdf", "c.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&[a, b.clone()]);
        let id = w.take_out(1);
        w.focus_on(id);
        w.open(&c);
        w.until_all(|app| app.windows[1].active == 1);
        close(&mut w, ViewportId::ROOT);
        assert!(has(&w.app, 1, &[&b, &c]));
        w.frame_of(id, Vec::new());
        let tab = egui::Id::unique(("tab", w.app.windows[1].tabs[0].id));
        let from = w.ctx.read_response(tab);
        // Of the window drawn last.
        let from = from.map_or(pos2(150.0, 18.0), |r| r.rect.center());
        let to = pos2(200.0, 300.0);
        w.frame_of(id, vec![Event::PointerMoved(from)]);
        w.frame_of(id, vec![press(from, true)]);
        w.frame_of(id, vec![Event::PointerMoved(from + vec2(0.0, 20.0))]);
        w.frame_of(id, vec![Event::PointerMoved(to)]);
        assert!(has(&w.app, 1, &[&c]) && has(&w.app, 2, &[&b]));
        assert!(!w.app.windows[2].unborn);
        // The file can be asked for right away.
        w.ask(Message::Open { pdf: b.clone() });
        w.frame_of(id, Vec::new());
        let new = w.app.windows[2].id;
        assert!(told(new).contains(&ViewportCommand::Visible(true)));
        w.frame_of(id, vec![press(to, false)]);
        assert_ne!(w.app.windows[2].veiled, 0);
        w.until_all(|app| {
            let new = &app.windows[2];
            // It can be seen.
            new.veiled == 0 && !new.tabs[0].waits() && app.drag.is_none()
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The system moves the new window once that has the keyboard. The old
    /// one does not hear any more that the button is let go of.
    #[test]
    fn the_system_takes_the_new_window_over() {
        let dir = folder("take-over", &["a.pdf", "b.pdf"]);
        let files = ["a.pdf", "b.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&files);
        w.drag(1, pos2(300.0, 300.0));
        let id = w.app.windows[1].id;
        w.frame(Vec::new());
        assert!(!told(id).contains(&ViewportCommand::StartDrag), "too early");
        SYSTEM.with_borrow_mut(|s| {
            s.info(id).focused = Some(true);
            s.info(id).outer_rect = None;
        });
        w.frame(Vec::new());
        assert!(!told(id).contains(&ViewportCommand::StartDrag), "not seen");
        w.has_no_place(id);
        w.frame(Vec::new());
        assert!(told(id).contains(&ViewportCommand::StartDrag));
        assert!(w.app.drag.is_none());
        w.frame(Vec::new());
        assert!(!w.ctx.input(|i| i.pointer.any_down()));
        // What the pointer does next there is not taken for dragging.
        let place = w.app.tabs[0].place();
        w.frame(vec![Event::PointerMoved(pos2(300.0, 320.0))]);
        w.frame(vec![Event::PointerMoved(pos2(300.0, 480.0))]);
        assert!(!w.app.tabs[0].has_selection());
        assert_eq!(w.app.tabs[0].place(), place);
        let told = told(id);
        assert!(told.is_empty(), "{told:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The window does not hear that the button is let go of once the new one
    /// is under the pointer. Another tab can be dragged out of it all the
    /// same.
    #[test]
    fn one_tab_after_another_is_dragged_out() {
        let files = ["a.pdf", "b.pdf", "c.pdf", "d.pdf", "e.pdf"];
        let dir = folder("one-after-another", &files);
        let files = files.map(|f| dir.join(f));
        let mut w = Window::with(&files);
        let to = pos2(300.0, 300.0);
        for n in 1..=4 {
            w.drag(1, to);
            assert_eq!(w.app.windows.len(), n + 1);
            let id = w.app.windows[n].id;
            // It looks where the pointer is.
            let moved = Event::PointerMoved(to);
            for _ in 0..2 {
                w.frame_of(id, vec![Event::WindowFocused(true), moved.clone()]);
                w.frame(Vec::new());
                assert!(w.app.drag.is_some(), "still held");
            }
            w.frame(vec![moved.clone()]);
            if n == 2 {
                // The next press comes first.
                continue;
            }
            if n == 4 {
                // The last one is let go of so late that the system moves it.
                w.has_no_place(id);
                w.frame(Vec::new());
                assert!(told(id).contains(&ViewportCommand::StartDrag));
            } else {
                for _ in 0..3 {
                    assert!(w.app.drag.is_some());
                    w.frame_of(id, vec![moved.clone()]);
                }
                w.frame(Vec::new());
                assert!(!told(id).contains(&ViewportCommand::StartDrag));
            }
            assert!(w.app.drag.is_none());
        }
        // The release comes before what has come since.
        let tab = w.tab_at(0);
        w.frame(vec![Event::PointerMoved(tab), press(tab, true)]);
        assert!(w.ctx.input(|i| i.pointer.primary_down()));
        w.frame(vec![Event::PointerMoved(tab + vec2(0.0, 200.0))]);
        assert!(told(ViewportId::ROOT).contains(&ViewportCommand::StartDrag));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// While the new window is drawn, the first one may have to wait. What
    /// comes for it meanwhile is not for the new one.
    #[test]
    fn a_window_hears_what_is_meant_for_it() {
        let dir = folder("meant-for-it", &["a.pdf", "b.pdf", "c.pdf"]);
        let files = ["a.pdf", "b.pdf", "c.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&files);
        let to = pos2(300.0, 300.0);
        w.drag(1, to);
        let id = w.app.windows[1].id;
        w.without_a_frame(vec![press(to, false), Event::PointerGone]);
        w.without_a_frame(vec![Event::Text("n".into())]);
        w.frame_of(id, vec![Event::Text("m".into())]);
        let texts = |w: &Window, id| {
            w.ctx.input_for(id, |i| {
                let events = i.events.iter();
                let text = events.filter_map(|e| match e {
                    Event::Text(t) => Some(t.clone()),
                    _ => None,
                });
                text.collect::<Vec<_>>()
            })
        };
        assert_eq!(texts(&w, id), ["m"]);
        assert!(!w.ctx.input_for(id, |i| i.pointer.any_released()));
        assert!(w.app.drag.is_some());
        w.frame(vec![Event::Text("o".into())]);
        assert_eq!(texts(&w, ViewportId::ROOT), ["n", "o"]);
        assert!(!w.ctx.input(|i| i.pointer.any_down()));
        assert!(w.app.drag.is_none());
        // Once is enough.
        w.frame(Vec::new());
        assert!(texts(&w, ViewportId::ROOT).is_empty());
        w.drag(1, to);
        assert_eq!(w.app.windows.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file opened after a tab was dragged out is in the new window, and
    /// can be dragged out of that one, too: nothing has to be done for it by
    /// the first window, which may be out of turn as long as the one above it
    /// is drawn again and again.
    #[test]
    fn a_tab_out_of_a_further_window_needs_no_other() {
        let dir = folder("further", &["a.pdf", "b.pdf", "c.pdf", "d.pdf"]);
        let [a, b, c, d] = ["a.pdf", "b.pdf", "c.pdf", "d.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&[a.clone(), b.clone()]);
        let mut below = vec![ViewportId::ROOT];
        let to = pos2(300.0, 300.0);
        let mut top = w.take_out(1);
        // Out of the second window, and then out of the third one.
        for (n, (old, new)) in [(&b, &c), (&c, &d)].into_iter().enumerate() {
            w.focus_on(top);
            w.open(new);
            let at = n + 1;
            assert!(has(&w.app, at, &[old, new]), "in the window used last");
            w.until_all(|app| app.windows[at].active == 1 && !app.windows[at].tabs[1].waits());
            below.insert(0, top);
            forget_told();

            w.drag_in(top, 1, to);
            assert_eq!(w.app.windows.len(), at + 2);
            let id = w.app.windows[at + 1].id;
            w.top_first_until(&below, |app| !app.windows[at + 1].unborn);
            assert!(has(&w.app, at + 1, &[new]));
            assert!(told(id).contains(&ViewportCommand::Visible(true)));
            // It stays, whichever of the others is drawn, and whichever not.
            for _ in 0..3 {
                w.frame_of(top, Vec::new());
                w.frame_of(id, Vec::new());
                assert!(SYSTEM.with_borrow(|s| s.there.contains(&id)));
            }
            w.frame_of(top, vec![press(to, false)]);
            w.frame_of(top, Vec::new());
            assert!(w.app.drag.is_none());
            top = id;
        }
        // The first window has not been drawn since, and is now.
        w.frame(Vec::new());
        w.frame(Vec::new());
        let ids: Vec<_> = w.app.windows.iter().map(|w| w.id).collect();
        for id in ids {
            w.frame_of(id, Vec::new());
            assert_eq!(SYSTEM.with_borrow(|s| s.there.len()), 4);
        }
        assert!(has(&w.app, 0, &[&a]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A window can be closed right after a tab was dragged out of it: the
    /// new one does not go with it, even if the first window has not been
    /// drawn since the one that is closed came up.
    #[test]
    fn a_window_outlives_the_one_its_tab_came_from() {
        let dir = folder("outlives", &["a.pdf", "b.pdf", "c.pdf", "d.pdf"]);
        let [a, b, c, d] = ["a.pdf", "b.pdf", "c.pdf", "d.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&[a.clone(), b.clone()]);
        let second = w.take_out(1);
        w.focus_on(second);
        let to = pos2(300.0, 300.0);
        let mut ids = vec![second];
        for (at, file) in [(1, &c), (2, &d)] {
            // Into the one that came up last, and out of it.
            let old = *ids.last().unwrap();
            w.app.show_file(at, file.clone(), false);
            w.drag_in(old, 1, to);
            w.frame_of(old, vec![press(to, false)]);
            w.frame_of(old, Vec::new());
            assert!(w.app.drag.is_none());
            ids.push(w.app.windows.last().unwrap().id);
        }
        let there = |id| SYSTEM.with_borrow(|s| s.there.contains(&id));
        let [second, third, fourth] = ids[..] else {
            panic!("{ids:?}")
        };
        w.app.close_tabs(2, |_| true);
        for id in [third, fourth, second, third, second, fourth, second] {
            w.frame_of(id, Vec::new());
            assert!(there(fourth));
        }
        for _ in 0..3 {
            w.frame(Vec::new());
            assert!(there(second) && there(fourth));
        }
        assert!(!there(third));
        assert!(has(&w.app, 0, &[&a]) && has(&w.app, 1, &[&b]) && has(&w.app, 2, &[&d]));
        // They can be closed themselves.
        for id in [second, fourth] {
            close(&mut w, id);
            w.frame(Vec::new());
            w.frame(Vec::new());
            assert!(!there(id));
        }
        assert_eq!(w.app.windows.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The only tab of a window is not taken out of it: the window moves.
    #[test]
    fn the_only_tab_moves_its_window() {
        let dir = folder("only-tab", &["a.pdf"]);
        let mut w = Window::with(&[dir.join("a.pdf")]);
        w.drag(0, pos2(300.0, 300.0));
        assert_eq!(w.app.windows.len(), 1);
        let starts = told(ViewportId::ROOT);
        let starts = starts.iter().filter(|c| **c == ViewportCommand::StartDrag);
        assert_eq!(starts.count(), 1, "once");
        assert!(!w.ctx.input(|i| i.pointer.any_down()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What is pressed is what was under the pointer then, however far it has
    /// come by the time the next frame is drawn.
    #[test]
    fn a_quick_drag_is_one_of_the_tab() {
        let dir = folder("quick-drag", &["a.pdf", "b.pdf"]);
        let mut w = Window::with(&[dir.join("a.pdf"), dir.join("b.pdf")]);
        let tab = w.tab_at(1);
        let to = pos2(300.0, 300.0);
        let quick = |tab: Pos2| {
            let step = Event::PointerMoved(tab + vec2(30.0, 40.0));
            vec![Event::PointerMoved(tab), press(tab, true), step]
        };
        w.frame(quick(tab));
        assert!(w.again, "the rest is still to come");
        w.frame(vec![Event::PointerMoved(to)]);
        w.frame(Vec::new());
        assert_eq!(w.app.windows.len(), 2);
        assert_eq!(w.labels(), ["a.pdf"]);
        w.frame(vec![press(to, false), Event::PointerGone]);
        w.frame(Vec::new());

        // The same for the tab that is left, also where the button was
        // pressed in a turn without a frame.
        let starts = || {
            let told = told(ViewportId::ROOT);
            let starts = told.iter().filter(|c| **c == ViewportCommand::StartDrag);
            starts.count()
        };
        let before = starts();
        let tab = w.tab_at(0);
        w.without_a_frame(quick(tab));
        w.frame(vec![Event::PointerMoved(to)]);
        w.frame(Vec::new());
        assert_eq!(starts(), before + 1);
        assert_eq!(w.app.windows.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A search shows its place in the window that has the document, and a
    /// file that is open is not opened again. New ones go to the window that
    /// was used last.
    #[test]
    fn requests_find_the_window() {
        let dir = folder("which-window", &["a.pdf", "b.pdf", "c.pdf", "d.pdf"]);
        let [a, b, c, d] = ["a.pdf", "b.pdf", "c.pdf", "d.pdf"].map(|f| dir.join(f));
        let tex = fixture("sync/main.tex");
        let search = |pdf: &PathBuf| Message::Forward {
            pdf: pdf.clone(),
            tex: tex.clone(),
            line: 3,
        };
        let mut w = Window::with(&[a.clone(), b.clone()]);
        let id = w.take_out(1);
        w.focus_on(id);
        w.focus_on(ViewportId::ROOT);
        forget_told();

        // Nobody reads in texpeek: the window with the document comes up.
        w.focus_on(ViewportId::from_hash_of("the editor"));
        w.ask(search(&b));
        assert!(w.app.windows[1].tabs[0].last_forward.is_some());
        assert!(w.app.windows[1].raise && !w.app.windows[0].raise);
        w.ask(search(&a));
        assert!(w.app.windows[0].raise);
        w.frame(Vec::new());
        assert!(w.app.windows.iter().all(|w| !w.raise));
        // Someone reads the other document: it is not covered.
        w.focus_on(ViewportId::ROOT);
        w.ask(search(&b));
        assert!(w.app.windows.iter().all(|w| !w.raise));
        // In the window where it is, it comes to the front all the same.
        w.app.windows[1].raise = false;
        w.ask(search(&a));
        assert!(w.app.windows[0].raise);

        // Opened again, a file is where it was.
        w.open(&b);
        w.frame(Vec::new());
        assert!(told(id).contains(&ViewportCommand::Focus));
        assert!(!told(ViewportId::ROOT).contains(&ViewportCommand::Focus));
        assert!(has(&w.app, 0, &[&a]) && has(&w.app, 1, &[&b]));
        w.focus_on(id);
        w.open(&c);
        w.until_all(|app| app.windows[1].active == 1);
        assert!(has(&w.app, 1, &[&b, &c]));
        assert!(told(id).contains(&ViewportCommand::Focus));
        w.focus_on(ViewportId::ROOT);
        w.open(&d);
        w.until_all(|app| app.windows[0].active == 1);
        assert!(has(&w.app, 0, &[&a, &d]));
        // Without a file, texpeek itself is asked for.
        told(ViewportId::ROOT);
        w.ask(Message::Activate);
        w.frame(Vec::new());
        assert!(told(ViewportId::ROOT).contains(&ViewportCommand::Focus));
        // Chosen or dropped in one window, a file open in the other is
        // shown there.
        told(id);
        w.app.show_files(0, vec![b.clone()]);
        w.frame(Vec::new());
        assert!(told(id).contains(&ViewportCommand::Focus));
        assert_eq!(w.app.windows[1].active, 0);
        assert!(has(&w.app, 0, &[&a, &d]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The pinned cards of a tab go with it to its new window.
    #[test]
    fn pinned_cards_go_with_their_tab() {
        let dir = folder("pinned-out", &["a.pdf"]);
        let refs = dir.join("refs.pdf");
        std::fs::copy(fixture("refs.pdf"), &refs).unwrap();
        let mut w = Window::with(&[refs, dir.join("a.pdf")]);
        let card = pin(&mut w, "table.3");
        let id = w.take_out(0);
        w.until_all(|app| !app.windows[1].tabs[0].waits());
        for _ in 0..3 {
            w.frame_of(id, Vec::new());
        }
        let pins = |w: &Window, i: usize| -> Vec<Rect> {
            let pins = w.app.windows[i].tabs[0].pins().iter();
            pins.filter_map(|p| p.on_screen()).collect()
        };
        assert_eq!(pins(&w, 1), [card]);
        assert!(pins(&w, 0).is_empty());
        // It is closed there.
        let at = button_of(card);
        w.frame_of(id, vec![Event::PointerMoved(at)]);
        w.frame_of(id, Vec::new());
        w.frame_of(id, vec![press(at, true)]);
        w.frame_of(id, vec![press(at, false)]);
        w.frame_of(id, Vec::new());
        assert!(pins(&w, 1).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The document in a new window is reloaded there, by its own frames,
    /// and marks what a search found.
    #[test]
    fn a_new_window_follows_the_file() {
        let dir = folder("follows", &["a.pdf"]);
        let (a, main) = (dir.join("a.pdf"), dir.join("main.pdf"));
        for f in ["main.pdf", "main.synctex.gz", "main.tex"] {
            std::fs::copy(fixture("sync").join(f), dir.join(f)).unwrap();
        }
        let mut w = Window::with(&[a, main.clone()]);
        let id = w.take_out(1);
        w.until_all(|app| !app.windows[1].tabs[0].waits());
        let doc = |app: &App| app.windows[1].tabs[0].docs().next();
        let before = doc(&w.app);
        let woken = Arc::new(Mutex::new(Vec::new()));
        let note = Arc::clone(&woken);
        w.ctx.set_request_repaint_callback(move |i| {
            note.lock().unwrap().push(i.viewport_id);
        });
        std::fs::write(&main, std::fs::read(&main).unwrap()).unwrap();
        // Only this window is drawn: it takes no other to notice.
        let end = Instant::now() + Duration::from_secs(20);
        while doc(&w.app) == before || w.app.windows[1].tabs[0].holds() {
            assert!(Instant::now() < end, "waited too long");
            std::thread::sleep(Duration::from_millis(5));
            w.frame_of(id, Vec::new());
        }
        let woken = std::mem::take(&mut *woken.lock().unwrap());
        assert!(woken.iter().all(|to| *to == id), "{woken:?}");
        w.ask(Message::Forward {
            pdf: main,
            tex: dir.join("main.tex"),
            line: 30,
        });
        w.until_all(|app| app.windows[1].tabs[0].is_marked());
        assert!(!w.app.tabs[0].is_marked());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// While a window is minimized nothing runs for it but the first one.
    #[test]
    fn a_minimized_window_is_looked_after() {
        let dir = folder("looked-after", &["a.pdf", "b.pdf"]);
        let [a, b] = ["a.pdf", "b.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&[a, b.clone()]);
        let id = w.take_out(1);
        w.until_all(|app| !app.windows[1].tabs[0].waits());
        // Scrolled just before.
        let at = Event::PointerMoved(pos2(300.0, 300.0));
        let wheel = Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -200.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        w.frame_of(id, vec![at, wheel]);
        for _ in 0..30 {
            w.frame_of(id, Vec::new());
        }
        let place = w.app.windows[1].tabs[0].place();
        assert!(place.y > 0.0);
        w.app.windows[1].asleep.store(true, Ordering::Relaxed);
        SYSTEM.with_borrow_mut(|s| s.info(id).minimized = Some(true));
        let noted = |app: &App| {
            app.sh
                .store
                .position(&b)
                .is_some_and(|p| p.at.page > 0 || p.at.y_pt > 0.0)
        };
        w.until(noted);
        // It is rebuilt meanwhile.
        let doc = |app: &App| app.windows[1].tabs[0].docs().next();
        let before = doc(&w.app);
        std::fs::write(&b, std::fs::read(&b).unwrap()).unwrap();
        w.until(|app| doc(app) != before);
        // Closed from the taskbar, it goes.
        SYSTEM.with_borrow_mut(|s| {
            let info = s.info(id);
            info.occluded = Some(false);
            info.events.push(egui::ViewportEvent::Close);
        });
        w.frame(Vec::new());
        assert_eq!(w.app.windows.len(), 1);
        let there = SYSTEM.with_borrow(|s| s.there.clone());
        assert_eq!(there, [ViewportId::ROOT]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Held over the strip of another window by its tab, a window shows
    /// where that would go, and let go of there, the tab goes into it.
    #[test]
    fn a_tab_is_dragged_into_another_window() {
        const ROOT: ViewportId = ViewportId::ROOT;
        let dir = folder("into", &["a.pdf", "b.pdf", "c.pdf"]);
        let [a, b, c] = ["a.pdf", "b.pdf", "c.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&[a.clone(), b.clone(), c.clone()]);
        let id = w.take_out(1);
        w.until_all(|app| app.windows.iter().all(|w| !w.shown().waits()));
        w.focus_on(id);
        w.frame(Vec::new());
        assert_eq!(w.names_shown(), ["a.pdf", "c.pdf"]);
        let (left, right) = (w.tab_at(0).x, w.tab_at(1).x);
        let moved = w.app.windows[1].tabs[0].id;

        // The others make room for it as it is moved along.
        for (x, names) in [
            (2.0, ["b.pdf", "a.pdf", "c.pdf"]),
            (right, ["a.pdf", "b.pdf", "c.pdf"]),
            (590.0, ["a.pdf", "c.pdf", "b.pdf"]),
        ] {
            w.hold(id, ROOT, x);
            w.frame(Vec::new());
            assert_eq!(w.names_shown(), names, "{x}");
        }
        assert!(has(&w.app, 0, &[&a, &c]) && has(&w.app, 1, &[&b]));
        // Off the strip, nothing has changed.
        SYSTEM.with_borrow_mut(|s| s.over = None);
        w.frame(Vec::new());
        assert_eq!(w.names_shown(), ["a.pdf", "c.pdf"]);
        w.frame(Vec::new());
        assert_eq!((w.tab_at(0).x, w.tab_at(1).x), (left, right));

        // Let go of, it is shown there, and its window is gone.
        told(id);
        told(ROOT);
        w.hold(id, ROOT, right);
        w.let_go();
        w.top_first_until(&[id, ROOT], |app| app.windows.len() == 1);
        assert!(has(&w.app, 0, &[&a, &b, &c]));
        assert_eq!((w.app.active, w.app.tabs[1].id), (1, moved));
        assert!(told(id).contains(&ViewportCommand::Visible(false)));
        assert!(told(ROOT).contains(&ViewportCommand::Focus));
        SYSTEM.with_borrow(|s| assert_eq!(s.settled, [(id, false)]));
        w.focus_on(ROOT);
        w.until(|app| !app.tabs[1].waits());
        assert_eq!(w.title(), "b.pdf - texpeek");
        // It was not closed: there is nothing to have back.
        assert!(w.app.closed.is_empty());
        w.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
        assert!(has(&w.app, 0, &[&a, &b, &c]));
        // It can be dragged out again.
        let again = w.take_out(1);
        assert_ne!(again, id);
        assert!(has(&w.app, 0, &[&a, &c]) && has(&w.app, 1, &[&b]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The first window can go into another one too. It is only out of sight
    /// then, and texpeek goes on without it.
    #[test]
    fn the_first_window_goes_into_another_one() {
        const ROOT: ViewportId = ViewportId::ROOT;
        let dir = folder("first-into", &["a.pdf", "b.pdf", "c.pdf"]);
        let [a, b, c] = ["a.pdf", "b.pdf", "c.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&[a.clone(), b.clone()]);
        let id = w.take_out(1);
        w.until_all(|app| app.windows.iter().all(|w| !w.shown().waits()));
        w.focus_on(ROOT);
        w.hold(ROOT, id, 2.0);
        w.frame_of(id, Vec::new());
        assert_eq!(w.names_shown(), ["a.pdf", "b.pdf"]);
        told(ROOT);
        w.let_go();
        w.top_first_until(&[ROOT, id], |app| app.windows[0].hidden);
        assert!(has(&w.app, 1, &[&a, &b]));
        assert_eq!(w.app.windows[1].active, 0);
        let said = told(ROOT);
        assert!(said.contains(&ViewportCommand::Visible(false)), "{said:?}");
        assert!(!said.contains(&ViewportCommand::Close), "{said:?}");
        // Files go to the window that is left, and the tabs come out of it.
        w.open(&c);
        w.until_all(|app| app.windows[1].active == 2);
        assert!(has(&w.app, 1, &[&a, &b, &c]));
        w.frame_of(id, Vec::new());
        w.drag_in(id, 2, pos2(200.0, 300.0));
        assert!(has(&w.app, 1, &[&a, &b]) && has(&w.app, 2, &[&c]));
        let new = w.app.windows[2].id;
        w.frame_of(id, vec![press(pos2(200.0, 300.0), false)]);
        // And in again, where nothing is drawn of the first window.
        w.until_all(|app| app.drag.is_none() && !app.windows[2].shown().waits());
        w.hold(new, id, 590.0);
        w.let_go();
        w.top_first_until(&[new, id], |app| app.windows.len() == 2);
        assert!(has(&w.app, 1, &[&a, &b, &c]));
        close(&mut w, id);
        assert!(told(ROOT).contains(&ViewportCommand::Close));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The window a tab goes back into may be the one it has just come out
    /// of, with the first one minimized all the time: that is drawn no more,
    /// but has to take new windows over.
    #[test]
    fn a_tab_goes_back_while_the_first_window_is_minimized() {
        let dir = folder("goes-back", &["a.pdf", "b.pdf", "c.pdf"]);
        let [a, b, c] = ["a.pdf", "b.pdf", "c.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&[a.clone(), b.clone()]);
        let two = w.take_out(1);
        w.focus_on(two);
        w.open(&c);
        w.until_all(|app| app.windows[1].active == 1);
        w.app.windows[0].asleep.store(true, Ordering::Relaxed);
        w.frame_of(two, Vec::new());
        w.drag_in(two, 1, pos2(200.0, 300.0));
        let three = w.app.windows[2].id;
        w.frame_of(two, vec![press(pos2(200.0, 300.0), false)]);
        assert!(has(&w.app, 1, &[&b]) && has(&w.app, 2, &[&c]));
        assert_eq!(w.app.windows[2].host, two);
        // The one that has the other as a part of it goes into that.
        w.hold(two, three, 590.0);
        w.let_go();
        w.frame_of(two, Vec::new());
        assert!(has(&w.app, 2, &[&c, &b]));
        // It is gone once the first window has taken that over.
        assert!(w.app.windows[1].closing);
        assert_eq!(w.app.last_used(), 2);
        SYSTEM.with_borrow(|s| assert_eq!(s.settled, [(two, false)]));
        w.frame(Vec::new());
        assert_eq!(w.app.windows.len(), 2);
        assert!(has(&w.app, 0, &[&a]) && has(&w.app, 1, &[&c, &b]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Nothing is lost if things are no longer as they were when a window
    /// came over a strip.
    #[test]
    fn a_window_that_cannot_go_into_another_one_is_seen_again() {
        const ROOT: ViewportId = ViewportId::ROOT;
        let dir = folder("cannot-go", &["a.pdf", "b.pdf", "c.pdf", "d.pdf"]);
        let [a, b, c, d] = ["a.pdf", "b.pdf", "c.pdf", "d.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&[a.clone(), b.clone(), c.clone()]);
        let two = w.take_out(1);
        let three = w.take_out(1);
        // The other one has been closed.
        w.hold(three, two, 100.0);
        close(&mut w, two);
        w.let_go();
        w.frame_of(three, Vec::new());
        SYSTEM.with_borrow_mut(|s| assert_eq!(std::mem::take(&mut s.settled), [(three, true)]));
        assert!(has(&w.app, 0, &[&a]) && has(&w.app, 1, &[&c]));
        // Another file has been opened in this one: that stays.
        w.focus_on(three);
        w.open(&d);
        w.until_all(|app| app.windows[1].active == 1);
        w.hold(three, ROOT, 590.0);
        w.let_go();
        w.frame(Vec::new());
        SYSTEM.with_borrow(|s| assert_eq!(s.settled, [(three, true)]));
        assert!(has(&w.app, 0, &[&a, &c]) && has(&w.app, 1, &[&d]));
        assert_eq!(w.app.active, 1);
        w.until_all(|app| app.windows.iter().all(|w| !w.shown().waits()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Where there are more tabs than fit, the strip goes on to those at its
    /// end while a tab is held there.
    #[test]
    fn a_tab_is_dragged_into_a_full_strip() {
        let (dir, mut w) = full_strip("into-full", 9);
        w.wait(30);
        let id = w.take_out(0);
        w.wait(30);
        w.click(w.left_of(0) + 30.0, egui::PointerButton::Primary);
        w.wait(60);
        assert!(w.is_in_view(0) && !w.is_in_view(7));
        let end = w.app.strip_width + w.left_of(0) - 4.0;
        w.hold(id, ViewportId::ROOT, end);
        w.wait(200);
        assert!(w.is_in_view(7));
        w.let_go();
        w.frame(Vec::new());
        assert_eq!((w.app.tabs.len(), w.app.active), (9, 8));
        w.wait(60);
        assert!(w.is_in_view(8));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn close(w: &mut Window, id: ViewportId) {
        SYSTEM.with_borrow_mut(|s| s.info(id).events.push(egui::ViewportEvent::Close));
        w.frame_of(id, Vec::new());
    }

    /// A window that is closed leaves the others as they are, the first one
    /// too. texpeek ends with the last one.
    #[test]
    fn windows_close_one_by_one() {
        let dir = folder("one-by-one", &["a.pdf", "b.pdf", "c.pdf"]);
        let [a, b, c] = ["a.pdf", "b.pdf", "c.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&[a.clone(), b.clone(), c.clone()]);
        let two = w.take_out(1);
        let three = w.take_out(1);
        assert!(has(&w.app, 0, &[&a]) && has(&w.app, 1, &[&b]) && has(&w.app, 2, &[&c]));
        forget_told();

        close(&mut w, two);
        assert_eq!(told(two), [ViewportCommand::Visible(false)]);
        assert!(has(&w.app, 0, &[&a]) && has(&w.app, 1, &[&c]));
        // It may be drawn once more before it is gone.
        w.frame_of(two, Vec::new());
        // Its file can be had back, in the window where that is asked for.
        w.key(Modifiers::COMMAND | Modifiers::SHIFT, Key::T);
        assert!(has(&w.app, 0, &[&a, &b]));

        told(ViewportId::ROOT);
        close(&mut w, ViewportId::ROOT);
        let said = told(ViewportId::ROOT);
        assert!(said.contains(&ViewportCommand::CancelClose), "{said:?}");
        assert!(said.contains(&ViewportCommand::Visible(false)), "{said:?}");
        assert!(w.app.windows[0].hidden && has(&w.app, 1, &[&c]));
        assert_eq!(w.app.closed, [a.clone(), b]);
        // What comes is for the window that is left.
        w.focus_on(ViewportId::from_hash_of("the editor"));
        w.open(&a);
        w.until_all(|app| app.windows[1].tabs.len() == 2);
        w.frame(Vec::new());
        assert!(told(three).contains(&ViewportCommand::Focus));
        assert!(!told(ViewportId::ROOT).contains(&ViewportCommand::Focus));

        close(&mut w, three);
        assert!(told(ViewportId::ROOT).contains(&ViewportCommand::Close));
        w.frame(Vec::new());
        let said = told(ViewportId::ROOT);
        assert!(!said.contains(&ViewportCommand::CancelClose), "{said:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The first window is minimized when it is closed: no frame of it is
    /// drawn any more.
    #[test]
    fn the_first_window_can_close_unseen() {
        let dir = folder("unseen", &["a.pdf", "b.pdf"]);
        let files = ["a.pdf", "b.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&files);
        w.take_out(1);
        let mut info = egui::ViewportInfo::default();
        info.events.push(egui::ViewportEvent::Close);
        let input = egui::RawInput {
            viewports: [(ViewportId::ROOT, info)].into_iter().collect(),
            ..Default::default()
        };
        let mut said = Vec::new();
        for input in [input, egui::RawInput::default()] {
            let out = w.ctx.run_logic(&input, |ctx| w.app.logic(ctx));
            for (id, commands) in out.viewport_commands {
                if id == ViewportId::ROOT {
                    said.extend(commands);
                }
            }
        }
        assert_eq!(said[0], ViewportCommand::CancelClose);
        assert!(said.contains(&ViewportCommand::Visible(false)), "{said:?}");
        assert!(w.app.windows[0].hidden);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A window goes with its last tab, but not the last window.
    #[test]
    fn a_window_goes_with_its_last_tab() {
        let dir = folder("last-tab", &["a.pdf", "b.pdf"]);
        let [a, b] = ["a.pdf", "b.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&[a.clone(), b.clone()]);
        let id = w.take_out(1);
        let ctrl_w = Event::Key {
            key: Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        };
        w.frame_of(id, vec![ctrl_w.clone()]);
        assert_eq!(w.app.windows.len(), 1);
        assert!(told(id).contains(&ViewportCommand::Visible(false)));
        assert_eq!(w.app.closed, [b]);
        w.frame(vec![ctrl_w]);
        assert_eq!(w.app.windows.len(), 1);
        assert!(!w.app.hidden && w.app.tabs[0].path.is_none());
        assert!(!told(ViewportId::ROOT).contains(&ViewportCommand::Close));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What is open over one window, and what the wheel does there, is
    /// nothing to the others. The settings are those of all.
    #[test]
    fn windows_do_not_disturb_each_other() {
        let dir = folder("others", &["a/main.pdf", "b/main.pdf"]);
        let files = ["a/main.pdf", "b/main.pdf"].map(|f| dir.join(f));
        let mut w = Window::with(&files);
        let id = w.take_out(1);
        w.until_all(|app| app.windows.iter().all(|w| !w.tabs[0].waits()));
        // Files of one name are told apart across windows.
        let labels = w.app.windows.iter().map(|w| w.tabs[0].label.as_str());
        assert_eq!(labels.collect::<Vec<_>>(), ["a · main.pdf", "b · main.pdf"]);
        w.app.choose(0, top::Choice::Shortcuts);
        w.frame(Vec::new());
        let at = pos2(300.0, 300.0);
        let turn = Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, 1.0),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::CTRL | Modifiers::COMMAND,
        };
        let zoomed = |w: &mut Window, i: usize| {
            let id = w.app.windows[i].id;
            let before = w.app.windows[i].tabs[0].fixed_zoom();
            w.frame_of(id, vec![Event::PointerMoved(at)]);
            w.frame_of(id, vec![turn.clone()]);
            for _ in 0..20 {
                w.frame_of(id, Vec::new());
            }
            w.app.windows[i].tabs[0].fixed_zoom() != before
        };
        assert!(!zoomed(&mut w, 0), "under the dialog");
        assert!(zoomed(&mut w, 1));
        w.key(Modifiers::NONE, Key::Escape);
        assert!(w.app.dialog.is_none());
        assert!(zoomed(&mut w, 0));

        let woken = Arc::new(Mutex::new(Vec::new()));
        let note = Arc::clone(&woken);
        w.until_all(|app| app.windows.iter().all(|w| !w.tabs[0].waits()));
        for _ in 0..3 {
            w.frame_of(id, Vec::new());
            w.frame(Vec::new());
        }
        w.ctx.set_request_repaint_callback(move |i| {
            note.lock().unwrap().push(i.viewport_id);
        });
        w.key(Modifiers::COMMAND, Key::I);
        assert_eq!(w.app.sh.settings.paper, Paper::Night);
        assert!(woken.lock().unwrap().contains(&id), "drawn in dark too");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
