//! PDFs in the window of another program, shown as texpeek shows them in its
//! tabs: with the toolbar, the outline, the search bar and the previews.
//!
//! The program makes one [`Reader`] for all of its PDFs, and calls it from the
//! functions of the same names of its [`eframe::App`]:
//!
//! ```no_run
//! use std::path::Path;
//! use texpeek::{reader, state::Store};
//!
//! const NAME: &str = "example";
//!
//! struct App {
//!     reader: reader::Reader,
//!     pdf: reader::DocId,
//! }
//!
//! impl eframe::App for App {
//!     fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
//!         self.reader.raw_input_hook(ctx, input);
//!     }
//!
//!     fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
//!         self.reader.logic();
//!     }
//!
//!     fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
//!         egui::Panel::left("list").show(ui, |ui| ui.label("Papers"));
//!         self.reader.ui(self.pdf, ui);
//!     }
//!
//!     fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
//!         self.reader.on_exit();
//!     }
//! }
//!
//! let run = |cc: &eframe::CreationContext| {
//!     let mut reader = reader::Reader::new(NAME, &cc.egui_ctx, Store::open(NAME));
//!     let pdf = reader.open(Path::new("paper.pdf"));
//!     Ok(Box::new(App { reader, pdf }) as Box<dyn eframe::App>)
//! };
//! eframe::run_native(NAME, eframe::NativeOptions::default(), Box::new(run)).unwrap();
//! ```
//!
//! It is for the first window of the program, the root viewport of egui, and
//! shows one PDF at a time there. With an [`Overlay`], the program has something
//! of its own on the pages, such as notes.

use std::path::Path;
use std::sync::mpsc::Receiver;

use egui::{Key, Modifiers, Pos2, Rect};

use crate::app::{self, Outcome, Shared};
pub use crate::chrome::Chrome;
use crate::editor::Editor;
pub use crate::layout::Anchor;
pub use crate::paper::Look;
pub use crate::render::{Annotation, IsHidden};
use crate::state::{self, Position, Settings, Store};
use crate::synctex::Answer;
pub use crate::tab::overlay::{OnPage, OnPages, Overlay, PageText};
pub use crate::tab::overlay::{Selected, SelectedPart, Space};
use crate::tab::{ErrorKind, Tab};
use crate::wheel::Wheel;
pub use crate::words::Words;

/// One of the PDFs that are open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DocId(u64);

/// The PDFs that are open, and what they share.
pub struct Reader {
    sh: Shared,
    docs: Vec<Tab>,
    /// The one that is shown.
    shown: Option<DocId>,
    /// Where to go in one once it is open and shown.
    go_to: Option<(DocId, usize, Option<[f32; 4]>)>,
    /// It was drawn since [`Reader::logic`] ran last.
    drawn: bool,
    outcome_rx: Receiver<Outcome>,
    wheel: Wheel,
    /// What is left of a turn of the wheel was not for these pages.
    wheel_was_before: bool,
    /// In the last frame, the keyboard was on something.
    focused: bool,
    /// In the last frame, something was open over the pages.
    covered: bool,
    /// In the last frame, the pointer was on something that lay over them.
    was_above: bool,
    /// Of what is around the pages, in a light window and in a dark one.
    colors: [Chrome; 2],
}

impl Reader {
    /// `program` is what the program is called in messages. The page color,
    /// the outline and the places where files were being read are kept in the
    /// store: [`Store::open`] with a name of the program's own,
    /// [`Store::open_in`] with a folder, or [`Store::in_memory`] with the
    /// default settings if the program keeps them itself.
    ///
    /// This gives egui the fonts and the looks of texpeek, and changes some of
    /// its options that the pages need so.
    pub fn new(program: &str, ctx: &egui::Context, kept: (Store, Settings)) -> Reader {
        app::set_up(ctx);
        let (mut sh, outcome_rx) = Shared::new(program, ctx, Editor::default(), kept);
        sh.opens = false;
        Reader {
            sh,
            docs: Vec::new(),
            shown: None,
            go_to: None,
            drawn: false,
            outcome_rx,
            wheel: Wheel::default(),
            wheel_was_before: false,
            focused: false,
            covered: false,
            was_above: false,
            colors: [false, true].map(|dark| *Chrome::of(dark)),
        }
    }

    /// What is said to the user on and around the pages, in another language.
    /// Call it before the first file is opened. If egui has no font for it,
    /// see [`Reader::load_font_for`].
    pub fn set_words(&mut self, words: &'static Words) {
        self.sh.words = words;
    }

    /// The colors of what is around the pages, in a light window and in a dark
    /// one, in place of those of texpeek. [`Chrome::of`] gives those, for what
    /// is to stay.
    ///
    /// Menus and scroll bars have the looks of egui, which are the program's to
    /// set after [`Reader::new`].
    pub fn set_colors(&mut self, light: Chrome, dark: Chrome) {
        self.colors = [light, dark];
    }

    /// Whether the outline can be shown on the left of the pages, with a button
    /// and F9. Without that, the program shows it where it likes, with
    /// [`Reader::outline_ui`], and F9 is its own.
    pub fn set_sidebar(&mut self, has_one: bool) {
        self.sh.has_sidebar = has_one;
    }

    /// Leaves this much free at the start of the toolbar, which is 8 points in
    /// from the left, for buttons of the program, such as one for the outline.
    /// They are drawn after [`Reader::ui`], over it.
    pub fn set_bar_start(&mut self, width: f32) {
        self.sh.bar_start = width;
    }

    /// How much memory the pictures of the pages may take, in bytes, of all
    /// PDFs together. Those not seen for longest go first, but never one that
    /// is on screen.
    pub fn set_limit(&mut self, bytes: usize) {
        self.sh.cache.set_budget(bytes);
        let on_screen = self.shown.map(|_| self.sh.frame);
        self.sh.cache.evict(on_screen.as_slice());
    }

    /// Opens a file at a place that [`Reader::place`] gave.
    pub fn open_at(&mut self, path: &Path, place: Position) -> DocId {
        let full = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        let file = state::File::new(full, place, state::now());
        self.sh.store.remember(file);
        self.open(path)
    }

    /// Opens a file, unless it is open already. It is read on a thread of its
    /// own, and again whenever it changes.
    pub fn open(&mut self, path: &Path) -> DocId {
        // The working directory could change later.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
        if let Some(tab) = self.docs.iter_mut().find(|t| t.is_for(&path)) {
            tab.retry(&mut self.sh);
            return DocId(tab.id);
        }
        let mut tab = Tab::new(&self.sh);
        tab.open(&mut self.sh, path);
        let id = DocId(tab.id);
        self.docs.push(tab);
        id
    }

    pub fn close(&mut self, id: DocId) {
        for mut tab in self.docs.extract_if(.., |t| t.id == id.0) {
            tab.note_position(&mut self.sh, true);
            let versions: Vec<u64> = tab.docs().collect();
            self.sh.cache.forget_docs(&versions);
        }
        self.shown.take_if(|shown| *shown == id);
    }

    /// The title that a PDF gives itself, once it is open.
    pub fn title(&self, id: DocId) -> Option<&str> {
        self.tab(id)?.title()
    }

    /// How many pages it has: 0 until it is open.
    pub fn pages(&self, id: DocId) -> usize {
        self.tab(id).map_or(0, Tab::pages)
    }

    /// The page being read, from 0 on.
    pub fn page(&self, id: DocId) -> usize {
        self.tab(id).map_or(0, Tab::current_page)
    }

    /// What a page is called in the PDF, as `iv` or `S-3`. That is looked up
    /// when it is asked for the first time, and is not known at once.
    pub fn page_label(&mut self, id: DocId, page: usize) -> Option<&str> {
        let tab = at(&self.docs, id)?;
        self.docs[tab].label_of(page)
    }

    /// Where the PDF is being read, and how large.
    pub fn place(&self, id: DocId) -> Option<Position> {
        self.tab(id)?.read_at()
    }

    /// How places on a page belong to those in the PDF, once it is open.
    pub fn space(&self, id: DocId, page: usize) -> Option<Space> {
        self.tab(id)?.space(page)
    }

    /// Why it could not be opened, if it could not.
    pub fn error(&self, id: DocId) -> Option<&str> {
        self.tab(id)?.failure()
    }

    /// Leaves annotations that are in the PDF out of its pages, as those that
    /// the program draws itself: the ones of which `which` says so. The file
    /// stays as it is. The function is to be the same for as long as there is
    /// one, and is called on another thread.
    ///
    /// Best call it right after [`Reader::open`]: once the PDF is open, the
    /// file is read again for this.
    pub fn hide_annotations(&mut self, id: DocId, which: Option<IsHidden>) {
        if let Some(tab) = at(&self.docs, id) {
            self.docs[tab].hide(which);
        }
    }

    /// Goes to a page, or to a rectangle on it as the PDF has it (see
    /// [`Space`]), once the PDF is shown and open. `Alt+Left` goes back.
    pub fn go_to(&mut self, id: DocId, page: usize, place: Option<[f32; 4]>) {
        self.go_to = Some((id, page, place));
        self.sh.ctx.request_repaint();
    }

    /// The text that is selected, once the mouse button is let go of.
    pub fn selected(&self, id: DocId) -> Option<Selected> {
        self.tab(id)?.selected()
    }

    /// The text between two places, each a page and a point on it, as if it
    /// had been selected from the one to the other. If they are the same, or
    /// there is no text, it is empty and has one part without lines.
    ///
    /// None while the text of the pages is not known: it is read then, and the
    /// window drawn again once it is there. None also without such pages.
    pub fn text_between(
        &mut self,
        id: DocId,
        from: (usize, Pos2),
        to: (usize, Pos2),
    ) -> Option<Selected> {
        let tab = at(&self.docs, id)?;
        self.docs[tab].text_between(from, to)
    }

    /// The colors that the pages are shown in. The user chooses them in a menu.
    pub fn look(&self, id: DocId) -> Option<Look> {
        Some(self.docs[at(&self.docs, id)?].look())
    }

    /// Asks for a picture of a part of a page, `scale` pixels a point, without
    /// what the program has on it. `look`: that of [`Reader::look`], or
    /// [`Look::WHITE`] for the colors of the PDF. The pages in view are drawn
    /// first. A part that is too large for one picture has fewer pixels.
    ///
    /// The picture comes with [`Reader::pictures`], under the number that this
    /// returns; None if the PDF is not open yet.
    pub fn ask_picture(
        &mut self,
        id: DocId,
        page: usize,
        part: Rect,
        scale: f32,
        look: Look,
    ) -> Option<u64> {
        let tab = at(&self.docs, id)?;
        self.docs[tab].ask_picture(page, part, scale, look)
    }

    /// The pictures that have come since this was last called; None for one
    /// of which there is nothing on the page. The window is drawn again when
    /// one comes.
    pub fn pictures(&mut self, id: DocId) -> Vec<(u64, Option<egui::ColorImage>)> {
        let tab = at(&self.docs, id).map(|i| &mut self.docs[i]);
        tab.map_or(Vec::new(), |t| std::mem::take(&mut t.pictures))
    }

    pub fn clear_selection(&mut self, id: DocId) {
        if let Some(tab) = at(&self.docs, id) {
            self.docs[tab].clear_selection();
        }
    }

    /// Where a rectangle on a page was on screen when the PDF was last drawn,
    /// to show something beside it. It can be out of view.
    pub fn on_screen(&self, id: DocId, page: usize, place: Rect) -> Option<Rect> {
        self.tab(id)?.place_on_screen(page, place)
    }

    /// Has a font be there for the program's own text, if it has Chinese,
    /// Japanese or Korean in it: that of the system is large, and loaded only
    /// when it is needed.
    pub fn load_font_for(&mut self, text: &str) {
        self.sh.cjk.ensure_for(&self.sh.ctx, text);
    }

    /// Has a fast turn of the wheel go further. For the program's
    /// [`eframe::App::raw_input_hook`].
    pub fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        let tab = self.shown.and_then(|id| at(&self.docs, id));
        if input.viewport_id == self.sh.window
            && !self.covered
            && let Some(tab) = tab
        {
            app::turn_wheel(&mut self.wheel, &self.docs[tab], ctx, input);
        }
    }

    /// Takes in what other threads have done. For the program's
    /// [`eframe::App::logic`].
    pub fn logic(&mut self) {
        let sh = &mut self.sh;
        if !std::mem::take(&mut self.drawn)
            && let Some(tab) = self.shown.take().and_then(|id| at(&self.docs, id))
        {
            self.docs[tab].leave(sh);
        }
        while let Some(answer) = sh.searcher.try_recv() {
            // A double click is for the word there. The source of a PDF is of
            // use only next to the editor.
            if let Answer::Inverse { pdf, .. } = answer
                && let Some(tab) = self.docs.iter_mut().find(|t| t.is_for(&pdf))
            {
                tab.select_word();
                sh.ctx.request_repaint();
            }
        }
        while let Ok(Outcome { pdf, result, .. }) = self.outcome_rx.try_recv() {
            let Some(tab) = self.shown.and_then(|id| at(&self.docs, id)) else {
                continue;
            };
            match result {
                Ok(()) => self.docs[tab].clear_outside_error(),
                Err(e) => self.docs[tab].report(sh, ErrorKind::Outside, e, Some(&pdf)),
            }
            sh.ctx.request_repaint();
        }
        for tab in &mut self.docs {
            tab.process_replies(sh);
            tab.tick(sh);
        }
    }

    /// Shows a PDF in what is left of `ui`. While nothing else has the
    /// keyboard, the keys are for it.
    pub fn ui(&mut self, id: DocId, ui: &mut egui::Ui) {
        self.show(id, ui, None);
    }

    /// The same with something of the program's on the pages.
    pub fn ui_with(&mut self, id: DocId, ui: &mut egui::Ui, overlay: &mut dyn Overlay) {
        self.show(id, ui, Some(overlay));
    }

    fn show(&mut self, id: DocId, ui: &mut egui::Ui, overlay: Option<&mut dyn Overlay>) {
        let Some(tab) = at(&self.docs, id) else {
            return;
        };
        let ctx = &ui.ctx().clone();
        if self.shown != Some(id) {
            if let Some(before) = self.shown.replace(id).and_then(|id| at(&self.docs, id)) {
                self.docs[before].leave(&mut self.sh);
                // A menu or a text box belongs to that one.
                egui::Popup::close_all(ctx);
                ctx.memory_mut(|m| m.stop_text_input());
            }
            self.docs[tab].enter(&self.sh);
            self.wheel_was_before = true;
        }
        let (sh, tab) = (&mut self.sh, &mut self.docs[tab]);
        self.drawn = true;
        if let Some((_, page, place)) = self.go_to.take_if(|to| to.0 == id && tab.pages() > 0) {
            tab.show_place(page, place);
        }
        sh.frame += 1;
        app::update_input_options(ctx);
        // Behind a dialog of the program, nothing is for the pages.
        let behind = !ctx.memory(|m| m.allows_interaction(ui.layer_id()));
        // egui has taken the keyboard from what had it by now, if Escape was
        // pressed: what counts is the frame before.
        sh.keys_taken = self.focused || behind || egui::Popup::is_any_open(ctx);
        // What lies over them, as a card of the program's, has the wheel to
        // itself.
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let above = pointer
            .and_then(|p| ctx.layer_id_at(p))
            .is_some_and(|layer| layer != ui.layer_id());
        let left = std::mem::replace(&mut self.was_above, above) && !above;
        self.wheel_was_before |= tab.left_card(ctx) || left;
        app::ignore_old_wheel(&mut self.wheel_was_before, ctx);
        sh.no_zoom = self.wheel_was_before || behind || above;
        sh.loading = tab.loading.is_some();
        if !behind {
            if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::I)) {
                sh.toggle_night();
            }
            tab.handle_global_input(sh);
        }
        let chrome = &self.colors[usize::from(ui.visuals().dark_mode)];
        tab.ui(sh, ui, chrome, overlay);

        self.focused = ctx.memory(|m| m.focused().is_some());
        self.covered = behind || above || egui::Popup::is_any_open(ctx);
        sh.cache.evict(&[sh.frame]);
        if let Some(wait) = tab.note_position(sh, false) {
            sh.repaint_after(wait);
        }
    }

    /// Whether a PDF has an outline, once it is open.
    pub fn has_outline(&self, id: DocId) -> Option<bool> {
        self.tab(id)?.has_outline()
    }

    /// Shows the outline of a PDF in what is left of `ui`, with the part being
    /// read marked: a click goes there. Beside the pages, before them or after
    /// them in a frame, and with no caption. It is made for a background of
    /// the color [`Chrome::side`]. See [`Reader::set_sidebar`].
    pub fn outline_ui(&mut self, id: DocId, ui: &mut egui::Ui) {
        if let Some(tab) = at(&self.docs, id) {
            let chrome = &self.colors[usize::from(ui.visuals().dark_mode)];
            self.docs[tab].outline_ui(ui, chrome, self.sh.words, false);
        }
    }

    /// Keeps the places where the files are being read. For the program's
    /// [`eframe::App::on_exit`].
    pub fn on_exit(&mut self) {
        for tab in &mut self.docs {
            tab.note_position(&mut self.sh, true);
        }
        self.sh.store.flush();
    }

    fn tab(&self, id: DocId) -> Option<&Tab> {
        self.docs.iter().find(|t| t.id == id.0)
    }
}

fn at(docs: &[Tab], id: DocId) -> Option<usize> {
    docs.iter().position(|t| t.id == id.0)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use egui::{Event, ImeEvent, PointerButton, Pos2, Rect, Vec2, pos2, vec2};

    use super::*;
    use crate::text::LinkTo;

    const SIZE: Vec2 = vec2(900.0, 600.0);

    /// A program with a list on the left and a PDF beside it.
    struct Program {
        reader: Reader,
        ctx: egui::Context,
        /// None: the list is all there is.
        shown: Option<DocId>,
        /// What is in the text box over the list, and whether that is to have
        /// the keyboard.
        text: String,
        types: bool,
        has_dialog: bool,
        /// A card over the pages, with more in it than there is room for.
        card: Option<Rect>,
        /// How far it is scrolled.
        card_at: f32,
        /// It has the outline in a column of its own on the right, drawn
        /// before the pages or after them.
        outline: Option<Turn>,
        /// How wide the pages and what is over them may become.
        most: f32,
        /// How wide its own button at the start of the toolbar is, if it has
        /// one, and how often that was pressed.
        button: f32,
        presses: usize,
        /// Whether egui wants another frame at once.
        goes_on: bool,
        /// The pictures of the pages that came with the last frames.
        pictures: Vec<egui::ImageData>,
        /// What it has on the pages, if anything.
        note: Option<Note>,
        shapes: Vec<egui::epaint::ClippedShape>,
        clipboard: String,
        /// What the window does next, as the program has asked it to.
        edits: Vec<Event>,
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Turn {
        Before,
        After,
    }

    /// The column with the outline.
    const COLUMN: Rect = Rect {
        min: pos2(640.0, 0.0),
        max: pos2(900.0, 600.0),
    };

    /// A note at a place of a page. It can be dragged, clicked, and has a menu.
    #[derive(Default)]
    struct Note {
        page: usize,
        rect: Option<Rect>,
        /// It marks these on the first page as well.
        lines: Vec<Rect>,
        /// The pages it was drawn on, or not, in the last frame.
        painted: Vec<usize>,
        /// It leaves clicks on links alone.
        spares_links: bool,
        clicks: usize,
        is_dragged: bool,
        has_menu: bool,
        /// How often its menu was drawn.
        menus: usize,
    }

    /// What the note is marked with.
    const PEN: [u8; 3] = [255, 200, 1];

    impl Overlay for Note {
        fn paint(&mut self, page: &OnPage) {
            self.painted.push(page.page);
            if let Some(rect) = self.rect.filter(|_| page.page == self.page) {
                page.mark(&[rect], PEN);
            }
            if page.page == 0 {
                page.mark(&self.lines, PEN);
            }
        }

        fn pointer(&mut self, pages: &OnPages, response: &egui::Response) -> bool {
            let hits = |at: Option<Pos2>| {
                let (page, at) = at.and_then(|at| pages.place(at))?;
                (page == self.page && self.rect?.contains(at)).then_some(())
            };
            let at = response
                .interact_pointer_pos()
                .and_then(|at| pages.place(at));
            let on_link = at.is_some_and(|(page, at)| pages.has_link(page, at));
            let on = hits(response.interact_pointer_pos()).is_some();
            let on = on && !(self.spares_links && on_link);
            let pressed = hits(response.ctx.input(|i| i.pointer.press_origin())).is_some();
            if response.drag_started() && pressed {
                self.is_dragged = true;
            }
            if self.is_dragged {
                let moved = response.drag_delta() / pages.zoom();
                self.rect = self.rect.map(|r| r.translate(moved));
                self.is_dragged = !response.drag_stopped();
                return true;
            }
            if response.clicked() && on {
                self.clicks += 1;
                return true;
            }
            if response.secondary_clicked() {
                self.has_menu = on;
            }
            if self.has_menu {
                response.context_menu(|ui| {
                    self.menus += 1;
                    ui.label("Delete");
                });
            }
            self.has_menu && response.secondary_clicked()
        }
    }

    impl Program {
        fn new(kept: (Store, Settings)) -> Program {
            let ctx = egui::Context::default();
            Program {
                reader: Reader::new("other", &ctx, kept),
                ctx,
                shown: None,
                text: String::new(),
                types: false,
                has_dialog: false,
                card: None,
                card_at: 0.0,
                outline: None,
                most: f32::INFINITY,
                button: 0.0,
                presses: 0,
                goes_on: false,
                pictures: Vec::new(),
                note: None,
                shapes: Vec::new(),
                clipboard: String::new(),
                edits: Vec::new(),
            }
        }

        fn with(pdf: &str) -> Program {
            let mut p = Program::new((Store::in_memory(), Settings::default()));
            p.shown = Some(p.reader.open(&fixture(pdf)));
            p.until(|p| p.reader.pages(p.shown.unwrap()) > 0 && !p.tab().waits());
            p
        }

        fn tab(&self) -> &Tab {
            self.reader.tab(self.shown.unwrap()).unwrap()
        }

        fn frame(&mut self, mut events: Vec<Event>) {
            events.splice(0..0, self.edits.drain(..));
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
                focused: true,
                events,
                ..Default::default()
            };
            let ctx = self.ctx.clone();
            self.reader.raw_input_hook(&ctx, &mut input);
            let mut out = ctx.run_ui(input, |ui| {
                self.reader.logic();
                egui::Panel::left("outline").show(ui, |ui| {
                    let text = ui.text_edit_singleline(&mut self.text);
                    if std::mem::take(&mut self.types) {
                        text.request_focus();
                    }
                });
                let mut column = ui.new_child(egui::UiBuilder::new().max_rect(COLUMN));
                let mut pages = match self.outline {
                    Some(_) => {
                        let left = ui.available_rect_before_wrap().with_max_x(COLUMN.left());
                        ui.new_child(egui::UiBuilder::new().max_rect(left))
                    }
                    None => {
                        let mut left = ui.available_rect_before_wrap();
                        left.max.x = left.max.x.min(left.min.x + self.most);
                        ui.new_child(egui::UiBuilder::new().max_rect(left))
                    }
                };
                if let (Some(Turn::Before), Some(id)) = (self.outline, self.shown) {
                    self.reader.outline_ui(id, &mut column);
                }
                match (self.shown, &mut self.note) {
                    (Some(id), Some(note)) => {
                        note.painted.clear();
                        self.reader.ui_with(id, &mut pages, note);
                    }
                    (Some(id), None) => self.reader.ui(id, &mut pages),
                    (None, _) => {}
                }
                if self.button > 0.0 {
                    let at = pages.max_rect().min + vec2(8.0, 6.0);
                    let rect = Rect::from_min_size(at, vec2(self.button, 28.0));
                    let button = pages.put(rect, egui::Button::new(""));
                    self.presses += usize::from(button.clicked());
                }
                if let (Some(Turn::After), Some(id)) = (self.outline, self.shown) {
                    self.reader.outline_ui(id, &mut column);
                }
                if let Some(card) = self.card {
                    let area = egui::Area::new(egui::Id::unique("card"));
                    area.fixed_pos(card.min).show(ui.ctx(), |ui| {
                        ui.set_max_size(card.size());
                        let all = egui::ScrollArea::vertical().auto_shrink(false);
                        let all = all.show(ui, |ui| ui.allocate_space(vec2(10.0, 500.0)));
                        self.card_at = all.state.clamped_offset().y;
                    });
                }
                if self.has_dialog {
                    egui::Modal::new(egui::Id::unique("dialog")).show(ui.ctx(), |ui| {
                        ui.label("Delete it?");
                    });
                }
            });
            for (_, deltas) in out.textures_delta.set.drain() {
                self.pictures.extend(deltas.into_iter().map(|d| d.image));
            }
            out.textures_delta.clear();
            let window = &out.viewport_output[&egui::ViewportId::ROOT];
            self.goes_on = window.repaint_delay.is_zero();
            self.edits
                .extend(window.commands.iter().filter_map(|c| match c {
                    egui::ViewportCommand::RequestCut => Some(Event::Cut),
                    egui::ViewportCommand::RequestCopy => Some(Event::Copy),
                    egui::ViewportCommand::RequestPaste => {
                        Some(Event::Paste(self.clipboard.clone()))
                    }
                    _ => None,
                }));
            for command in out.platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    self.clipboard = text;
                }
            }
            self.shapes = out.shapes;
        }

        /// The text between two places of the PDF shown, once it is there.
        fn between(&mut self, a: (usize, Pos2), b: (usize, Pos2)) -> Selected {
            let id = self.shown.unwrap();
            // Asks for it if it is not known.
            self.reader.text_between(id, a, b);
            let pages = [a.0, b.0];
            self.until(|p| pages.iter().all(|&page| p.tab().knows_page(page)));
            self.reader.text_between(id, a, b).unwrap()
        }

        fn until(&mut self, done: impl Fn(&Program) -> bool) {
            let end = Instant::now() + Duration::from_secs(20);
            while !done(self) {
                assert!(Instant::now() < end, "waited too long");
                std::thread::sleep(Duration::from_millis(5));
                self.frame(Vec::new());
            }
        }

        fn key(&mut self, modifiers: Modifiers, key: Key) {
            for pressed in [true, false] {
                self.frame(vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                }]);
            }
            self.frame(Vec::new());
        }

        fn place(&self) -> Vec2 {
            self.tab().place()
        }

        /// A place in the view of the pages, in the window.
        fn on_pages(&self, at: Vec2) -> Pos2 {
            (SIZE - self.tab().view_size() + at).to_pos2()
        }

        fn button(&mut self, at: Pos2, button: PointerButton, pressed: bool) {
            self.frame(vec![
                Event::PointerMoved(at),
                Event::PointerButton {
                    pos: at,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ]);
        }

        fn click(&mut self, at: Pos2) {
            for pressed in [true, false] {
                self.button(at, PointerButton::Primary, pressed);
            }
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            self.button(from, PointerButton::Primary, true);
            for part in [0.5, 1.0] {
                self.frame(vec![Event::PointerMoved(from + (to - from) * part)]);
            }
            self.button(to, PointerButton::Primary, false);
        }

        /// What is written in the window, but for what is on the pages.
        fn texts(&self) -> Vec<String> {
            fn add(shape: &egui::Shape, to: &mut Vec<String>) {
                match shape {
                    egui::Shape::Text(text) => to.push(text.galley.text().to_owned()),
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| add(s, to)),
                    _ => {}
                }
            }
            let mut texts = Vec::new();
            for clipped in &self.shapes {
                add(&clipped.shape, &mut texts);
            }
            texts
        }

        /// Where something is written in the window.
        fn text_rect(&self, text: &str) -> Option<Rect> {
            self.shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect()),
                _ => None,
            })
        }

        /// Draws for as long as egui wants to at once.
        fn rest(&mut self) {
            for _ in 0..100 {
                if !self.goes_on {
                    return;
                }
                self.frame(Vec::new());
            }
            panic!("it does not come to rest");
        }

        fn note(&self) -> &Note {
            self.note.as_ref().unwrap()
        }

        /// Puts a note on `words`, which are on page `page`. Returns where
        /// it is on screen.
        fn put_note(&mut self, page: usize, words: &str) -> Rect {
            self.until(|p| p.tab().knows_page(page));
            let rect = self.tab().rect_of(page, words).unwrap();
            self.note = Some(Note {
                page,
                rect: Some(rect),
                ..Default::default()
            });
            self.frame(Vec::new());
            let id = self.shown.unwrap();
            self.reader.on_screen(id, page, rect).unwrap()
        }
    }

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    /// The keys turn the pages and zoom, and the search bar opens, as in
    /// texpeek.
    #[test]
    fn a_pdf_is_read_in_another_program() {
        let mut p = Program::with("outline.pdf");
        let id = p.shown.unwrap();
        assert_eq!((p.reader.page(id), p.reader.error(id)), (0, None));
        assert!(p.reader.pages(id) > 1);
        p.key(Modifiers::NONE, Key::End);
        assert_eq!(p.reader.page(id), p.reader.pages(id) - 1);
        p.key(Modifiers::NONE, Key::Home);
        assert_eq!(p.reader.page(id), 0);
        p.key(Modifiers::COMMAND, Key::Num1);
        assert!(p.tab().fixed_zoom().is_some());
        p.key(Modifiers::COMMAND, Key::F);
        p.frame(vec![Event::Text("the".into())]);
        p.until(|p| p.tab().has_searched());
    }

    /// While an input method is at work, what is in the search bar are not the
    /// words to look for yet: the search is still for those before.
    #[test]
    fn a_search_waits_for_an_input_method() {
        let ime = |event| Event::Ime(event);
        let preedit = |text: &str| {
            ime(ImeEvent::Preedit {
                active_range_chars: Some(text.len()..text.len()),
                text: text.into(),
            })
        };
        let commit = |text: &str| ime(ImeEvent::Commit(text.into()));
        let none = Words::ENGLISH.no_matches;
        let mut p = Program::with("chinese.pdf");
        p.key(Modifiers::COMMAND, Key::F);
        for text in ["x", "xiao", "xiao'lu"] {
            p.frame(vec![preedit(text)]);
            for _ in 0..3 {
                p.frame(Vec::new());
            }
            assert!(p.text_rect(text).is_some(), "it is shown as it is typed");
            assert_eq!((p.tab().searched_for(), p.text_rect(none)), ("", None));
        }
        p.frame(vec![preedit(""), commit("小路")]);
        assert_eq!(p.tab().searched_for(), "小路");
        p.until(|p| p.tab().has_searched());
        p.frame(Vec::new());
        assert!(p.text_rect("1 / 2").is_some());

        // The next word: the matches of the first are still counted.
        p.frame(vec![preedit("yan")]);
        p.frame(Vec::new());
        assert_eq!(p.tab().searched_for(), "小路");
        assert!(p.text_rect("1 / 2").is_some());
        // Given up, nothing has changed.
        p.frame(vec![preedit("")]);
        p.frame(Vec::new());
        assert_eq!(p.tab().searched_for(), "小路");
        p.frame(vec![preedit("yan")]);
        p.frame(vec![commit("沿")]);
        assert_eq!(p.tab().searched_for(), "小路沿");
        p.until(|p| p.tab().has_searched());
        p.frame(Vec::new());
        assert!(p.text_rect("1 / 1").is_some());

        // Letters that stay when the reader goes elsewhere are words.
        p.frame(vec![preedit("zhe")]);
        p.click(p.on_pages(p.tab().view_size() - vec2(40.0, 40.0)));
        p.until(|p| p.tab().has_searched() && p.tab().searched_for() == "小路沿zhe");
        p.frame(Vec::new());
        assert!(p.text_rect(none).is_some());
    }

    /// What is selected in the search box is cut and copied from the menu, and
    /// what was copied is pasted there.
    #[test]
    fn the_search_box_has_a_menu() {
        let mut p = Program::with("chinese.pdf");
        p.key(Modifiers::COMMAND, Key::F);
        p.frame(vec![Event::Text("小路 沿".into())]);
        p.frame(Vec::new());
        let (copy, cut, paste) = (
            Words::ENGLISH.copy,
            Words::ENGLISH.cut,
            Words::ENGLISH.paste,
        );
        let click = |p: &mut Program, text: &str, button| {
            let at = p.text_rect(text).unwrap().center();
            for pressed in [true, false] {
                p.button(at, button, pressed);
            }
            for _ in 0..3 {
                p.frame(Vec::new());
            }
        };
        let (menu, choose) = (PointerButton::Secondary, PointerButton::Primary);

        // Nothing is selected.
        click(&mut p, "小路 沿", menu);
        assert!(p.text_rect(paste).is_some());
        assert_eq!((p.text_rect(cut), p.text_rect(copy)), (None, None));
        // Escape closes the menu, and the box is still written in.
        p.key(Modifiers::NONE, Key::Escape);
        assert_eq!(p.text_rect(paste), None);
        p.key(Modifiers::NONE, Key::End);
        p.frame(vec![Event::Text("路".into())]);
        p.frame(Vec::new());
        assert!(p.text_rect("小路 沿路").is_some());

        p.key(Modifiers::COMMAND, Key::A);
        click(&mut p, "小路 沿路", menu);
        click(&mut p, copy, choose);
        assert_eq!(p.clipboard, "小路 沿路");
        assert_eq!(p.text_rect(copy), None);
        assert!(p.text_rect("小路 沿路").is_some());
        // What was selected still is.
        click(&mut p, "小路 沿路", menu);
        p.clipboard.clear();
        click(&mut p, cut, choose);
        assert_eq!(p.clipboard, "小路 沿路");
        assert_eq!(p.text_rect("小路 沿路"), None);
        assert_eq!(p.tab().searched_for(), "");

        // The box is empty but for what it says about itself.
        p.clipboard = "小路".into();
        click(&mut p, Words::ENGLISH.find_what, menu);
        click(&mut p, paste, choose);
        assert_eq!(p.tab().searched_for(), "小路");
        p.until(|p| p.tab().has_searched());
        p.frame(Vec::new());
        assert!(p.text_rect("1 / 2").is_some());
        // And it goes on from there.
        p.key(Modifiers::NONE, Key::Enter);
        assert!(p.text_rect("2 / 2").is_some());
        p.key(Modifiers::NONE, Key::Escape);
        assert_eq!(p.text_rect("小路"), None);
    }

    /// It is the program that opens files, so the toolbar has no button for it.
    #[test]
    fn every_button_does_something() {
        let mut p = Program::with("outline.pdf");
        let left = p.on_pages(Vec2::ZERO).x;
        let mut hits = 0;
        for x in (0..120).step_by(12) {
            let before = p.reader.sh.settings.outline;
            p.click(pos2(left + x as f32, 20.0));
            hits += usize::from(p.reader.sh.settings.outline != before);
        }
        assert!(hits > 0, "the clicks are on the toolbar");
        assert!(p.reader.sh.asked.is_empty());
    }

    /// Keys typed in a text box of the program, or while a dialog of it is
    /// open, are not for the pages.
    #[test]
    fn the_program_can_have_the_keyboard() {
        let mut p = Program::with("outline.pdf");
        p.types = true;
        p.frame(Vec::new());
        p.frame(vec![Event::Text("a".into())]);
        p.key(Modifiers::NONE, Key::End);
        assert_eq!((p.place(), p.text.as_str()), (Vec2::ZERO, "a"));
        // Escape gives it back.
        p.key(Modifiers::NONE, Key::Escape);
        p.key(Modifiers::NONE, Key::End);
        assert!(p.place().y > 0.0);
        p.key(Modifiers::NONE, Key::Home);

        p.has_dialog = true;
        p.frame(Vec::new());
        p.frame(Vec::new());
        p.key(Modifiers::NONE, Key::End);
        p.key(Modifiers::COMMAND, Key::F);
        assert_eq!((p.place(), p.tab().finds()), (Vec2::ZERO, false));
        p.has_dialog = false;
        p.frame(Vec::new());
        p.key(Modifiers::NONE, Key::End);
        assert!(p.place().y > 0.0);
    }

    /// The wheel over a card of the program's is for the card alone: with Ctrl,
    /// and when the pointer leaves it before the turn is over, too.
    #[test]
    fn the_wheel_is_for_what_is_above() {
        let mut p = Program::with("outline.pdf");
        let card = Rect::from_min_size(p.on_pages(vec2(100.0, 100.0)), vec2(200.0, 100.0));
        p.card = Some(card);
        p.frame(Vec::new());
        p.frame(Vec::new());
        let turn = |p: &mut Program, at: Pos2, lines: f32, modifiers| {
            p.frame(vec![Event::PointerMoved(at)]);
            p.frame(vec![Event::MouseWheel {
                source: egui::MouseWheelSource::Unknown,
                unit: egui::MouseWheelUnit::Line,
                delta: vec2(0.0, lines),
                phase: egui::TouchPhase::Move,
                modifiers,
            }]);
        };
        let state = |p: &Program| (p.place(), p.tab().fixed_zoom());
        let before = state(&p);
        turn(&mut p, card.center(), -1.0, Modifiers::NONE);
        p.rest();
        assert!(p.card_at > 0.0);
        // It is scrolled to its end, and then past it.
        for _ in 0..20 {
            turn(&mut p, card.center(), -3.0, Modifiers::NONE);
        }
        p.rest();
        assert_eq!((p.card_at, state(&p)), (400.0, before));
        for lines in [2.0, -2.0] {
            turn(&mut p, card.center(), lines, Modifiers::COMMAND);
            p.rest();
            assert_eq!(state(&p), before);
        }
        let beside = card.right_center() + vec2(40.0, 0.0);
        turn(&mut p, card.center(), -3.0, Modifiers::NONE);
        p.frame(vec![Event::PointerMoved(beside)]);
        p.rest();
        assert_eq!(state(&p), before);

        // Beside it, it is for the pages.
        turn(&mut p, beside, -3.0, Modifiers::NONE);
        p.rest();
        assert!(p.place().y > before.0.y);
        turn(&mut p, beside, 2.0, Modifiers::COMMAND);
        p.rest();
        assert_ne!(p.tab().fixed_zoom(), before.1);
    }

    /// A double click never asks for an editor.
    #[test]
    fn a_double_click_is_for_the_word() {
        for (pdf, word) in [("sync/main.pdf", "section"), ("links.pdf", "Introduction")] {
            let mut p = Program::with(pdf);
            p.until(|p| p.tab().knows_page(0));
            let at = p.on_pages(p.tab().words_at(0, word).unwrap());
            for _ in 0..2 {
                p.click(at);
            }
            p.until(|p| p.tab().has_selection());
            assert_eq!(p.tab().selected_text().as_deref(), Some(word));
        }
    }

    /// What is written in the row of the outline that is marked.
    fn marked_row(p: &Program) -> Option<String> {
        let chrome = Chrome::of(p.ctx.style_of(p.ctx.theme()).visuals.dark_mode);
        let row = p.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.fill == chrome.on(chrome.side) => Some(r.rect),
            _ => None,
        })?;
        assert!(COLUMN.contains_rect(row));
        p.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if row.contains(t.visual_bounding_rect().center()) => {
                Some(t.galley.text().to_owned()).filter(|t| t.contains(char::is_alphabetic))
            }
            _ => None,
        })
    }

    /// In the column that the program has for it, the outline does what it
    /// does in the sidebar, whichever is drawn first.
    #[test]
    fn the_outline_is_shown_elsewhere() {
        let press = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        for turn in [Turn::Before, Turn::After] {
            // It was shown beside the pages once.
            let mut kept = (Store::in_memory(), Settings::default());
            kept.1.outline = true;
            let mut p = Program::new(kept);
            p.reader.set_sidebar(false);
            p.outline = Some(turn);
            let id = p.reader.open(&fixture("outline.pdf"));
            p.shown = Some(id);
            assert_eq!(p.reader.has_outline(id), None);
            p.until(|p| p.reader.pages(id) > 0 && !p.tab().waits());
            assert_eq!(p.reader.has_outline(id), Some(true));

            // Once, in the column, with no caption.
            let title = |p: &Program, i: usize| p.tab().outline_titles()[i].to_owned();
            let first = title(&p, 0);
            let texts = p.texts();
            assert_eq!(texts.iter().filter(|t| **t == first).count(), 1);
            let caption = Words::ENGLISH.outline;
            assert!(!texts.iter().any(|t| t.eq_ignore_ascii_case(caption)));
            let row = p.text_rect(&first).unwrap();
            assert!(COLUMN.contains_rect(row));

            // No button and no key for a sidebar.
            let left = COLUMN.left() - p.tab().view_size().x;
            for x in (0..60).step_by(6) {
                p.click(pos2(left + x as f32, 20.0));
            }
            p.frame(vec![press(Key::F9)]);
            assert!(p.ctx.input(|i| i.key_pressed(Key::F9)));
            assert!(p.reader.sh.settings.outline);
            assert_eq!(COLUMN.left() - p.tab().view_size().x, left);

            // The part being read is marked, without waiting for the mouse.
            // The very last one is a web page.
            let last = p.tab().outline_titles().len() - 2;
            p.frame(vec![press(Key::End)]);
            p.rest();
            assert_eq!(marked_row(&p), Some(title(&p, last)), "{turn:?}");
            let end = p.place();

            // A click goes there, and Alt+Left back.
            let row = p.text_rect(&first).unwrap();
            p.click(row.center());
            p.rest();
            assert_eq!(marked_row(&p), Some(first), "{turn:?}");
            assert!(p.place().y < end.y);
            p.key(Modifiers::ALT, Key::ArrowLeft);
            p.rest();
            assert_eq!(p.place(), end);

            let id = p.reader.open(&fixture("nolinks.pdf"));
            p.shown = Some(id);
            p.until(|p| p.reader.has_outline(id) == Some(false));
            p.frame(Vec::new());
            assert!(COLUMN.contains_rect(p.text_rect(Words::ENGLISH.no_outline).unwrap()));
        }
    }

    /// The toolbar begins after a button of the program, which gets the clicks
    /// there.
    #[test]
    fn the_program_has_a_button_in_the_toolbar() {
        let mut p = Program::with("outline.pdf");
        let id = p.shown.unwrap();
        p.reader.set_sidebar(false);
        p.reader.go_to(id, 3, None);
        p.frame(Vec::new());
        p.rest();
        let there = p.place();
        let first = p.on_pages(Vec2::ZERO).x + 8.0;
        let number = p.text_rect("/ 5").unwrap();

        // What was the button to go back is the program's now, and that one is
        // beside it. The page number stays where it is.
        p.button = 32.0;
        p.reader.set_bar_start(p.button);
        p.frame(Vec::new());
        assert_eq!(p.text_rect("/ 5").unwrap(), number);
        p.click(pos2(first + 14.0, 20.0));
        p.rest();
        assert_eq!((p.presses, p.place()), (1, there));
        p.click(pos2(first + p.button + 14.0, 20.0));
        p.rest();
        assert_eq!((p.presses, p.place()), (1, Vec2::ZERO));

        // With no room in the middle, the page number makes way.
        p.outline = Some(Turn::Before);
        p.button = 200.0;
        p.reader.set_bar_start(p.button);
        p.frame(Vec::new());
        p.rest();
        let first = COLUMN.left() - p.tab().view_size().x + 8.0;
        assert!(p.text_rect("/ 5").unwrap().left() > first + p.button);
    }

    /// Whatever room there is, nothing in the toolbar lies on something else,
    /// and the page number is always there.
    #[test]
    fn the_toolbar_has_what_there_is_room_for() {
        let mut p = Program::with("outline.pdf");
        let left = p.on_pages(Vec2::ZERO).x;
        p.reader.set_sidebar(false);
        for button in [0.0, 32.0, 150.0] {
            let mut counts = Vec::new();
            p.button = button;
            p.reader.set_bar_start(button);
            for width in (130..=700)
                .step_by(10)
                .filter(|w| *w as f32 > button + 90.0)
            {
                p.most = width as f32;
                p.frame(Vec::new());
                p.frame(Vec::new());
                let bar = Rect::from_min_size(pos2(left, 0.0), vec2(p.most, 41.0));
                let on_bar = |r: &Rect| (10.0..30.0).contains(&r.height()) && bar.intersects(*r);
                let mut rects: Vec<Rect> = p.ctx.viewport(|v| {
                    let all = v.prev_pass.widgets.layers().flat_map(|(_, w)| w);
                    all.map(|w| w.rect).filter(on_bar).collect()
                });
                // A text box is there twice.
                rects.dedup_by(|a, b| a.center().distance(b.center()) < 1.0);
                let of = p.text_rect("/ 5").unwrap();
                assert!(bar.contains_rect(of), "{width} {button}");
                for (i, a) in rects.iter().enumerate() {
                    assert!(bar.contains_rect(*a), "{width} {button}: {a}");
                    let mut others = rects[i + 1..].iter().chain([&of]);
                    let on_it = others.find(|b| a.shrink(0.5).intersects(**b));
                    assert!(on_it.is_none(), "{width} {button}: {a} and {on_it:?}");
                }
                counts.push(rects.len() - usize::from(button > 0.0));
            }
            // With the least room, the number and hardly a button. With the
            // most, back, forward, the number, -, the zoom, +, the width, a
            // line, the search and the colors.
            assert!(counts.is_sorted() && counts[0] <= 2, "{counts:?}");
            assert_eq!(counts.last(), Some(&10));
        }
    }

    /// The program draws some annotations itself: the pages come without them,
    /// if it says so before they are drawn or after.
    #[test]
    fn annotations_are_left_to_the_program() {
        const RED: egui::Color32 = egui::Color32::from_rgb(255, 0, 0);
        let mine = ("/NM(mine-1)", 10, "1 0 0");
        let dir = std::env::temp_dir().join(format!("texpeek-hidden-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("squares.pdf");
        std::fs::write(&file, crate::render::tests::squares(&[mine])).unwrap();
        let is_mine: IsHidden = |a| a.text("NM").as_deref() == Some("mine-1");

        let mut p = Program::new((Store::in_memory(), Settings::default()));
        let id = p.reader.open(&file);
        p.reader.hide_annotations(id, Some(is_mine));
        p.shown = Some(id);
        // Drawn, and with what came of it: whether there was something red.
        let red = |p: &mut Program| {
            p.pictures.clear();
            p.until(|p| p.reader.pages(id) > 0 && !p.tab().waits() && !p.pictures.is_empty());
            let is_red = |image: &egui::ImageData| match image {
                egui::ImageData::Color(image) => image.pixels().contains(&RED),
            };
            p.pictures.iter().any(is_red)
        };
        assert!(!red(&mut p));
        let version: Vec<u64> = p.tab().docs().collect();
        // The same once more changes nothing.
        p.reader.hide_annotations(id, Some(is_mine));
        p.frame(Vec::new());
        assert_eq!(p.tab().docs().collect::<Vec<_>>(), version);
        p.reader.hide_annotations(id, None);
        assert!(red(&mut p));
        p.reader.hide_annotations(id, Some(is_mine));
        assert!(!red(&mut p));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// In two columns, the outline marks what is read in the left one until it
    /// was read to the end, or until somebody goes to the right one.
    #[test]
    fn the_outline_marks_what_is_read_in_two_columns() {
        let entry = |(title, page, x, y): (&str, u32, u32, u32)| {
            format!("/Title({title})/Dest[{page} 0 R /XYZ {x} {y} 0]")
        };
        let entries = [
            ("One", 4, 20, 280),
            ("Two", 4, 20, 60),
            ("Three", 4, 110, 270),
            ("Four", 4, 110, 150),
            ("Five", 5, 20, 100),
            ("Six", 5, 110, 200),
        ];
        let entries = entries.map(entry);
        let pdf = crate::outline::tests::pdf_bytes(&entries.each_ref().map(|e| &**e), "");
        let dir = std::env::temp_dir().join(format!("texpeek-columns-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("columns.pdf");
        std::fs::write(&file, pdf).unwrap();

        let mut p = Program::new((Store::in_memory(), Settings::default()));
        p.reader.set_sidebar(false);
        p.outline = Some(Turn::Before);
        let id = p.reader.open(&file);
        p.shown = Some(id);
        p.until(|p| p.reader.pages(id) > 0 && !p.tab().waits());
        let marked = |p: &mut Program| {
            p.rest();
            marked_row(p)
        };
        // "Three" is as high as "One", and further on in the document.
        p.reader.go_to(id, 1, None);
        p.frame(Vec::new());
        assert_eq!(marked(&mut p).as_deref(), Some("One"));
        // Gone to, and on from there.
        p.click(p.text_rect("Three").unwrap().center());
        assert_eq!(marked(&mut p).as_deref(), Some("Three"));
        let there = p.place();
        p.key(Modifiers::NONE, Key::ArrowDown);
        assert_eq!(marked(&mut p).as_deref(), Some("Three"));
        assert_ne!(p.place(), there);
        while p.reader.page(id) == 1 {
            p.key(Modifiers::NONE, Key::ArrowDown);
        }
        assert_eq!(marked(&mut p).as_deref(), Some("Four"));
        // The end of the document.
        p.key(Modifiers::NONE, Key::End);
        assert_eq!(marked(&mut p).as_deref(), Some("Six"));
        // Back on the page, from the start.
        p.reader.go_to(id, 1, None);
        p.frame(Vec::new());
        assert_eq!(marked(&mut p).as_deref(), Some("One"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn several_pdfs_are_open() {
        let mut p = Program::with("outline.pdf");
        let first = p.shown.unwrap();
        p.key(Modifiers::NONE, Key::End);
        let place = p.place();
        let second = p.reader.open(&fixture("links.pdf"));
        assert_ne!(first, second);
        assert_eq!(p.reader.open(&fixture("outline.pdf")), first);
        p.shown = Some(second);
        p.until(|p| p.reader.pages(second) > 0 && !p.tab().waits());
        assert_eq!(p.place(), Vec2::ZERO);
        // The list alone, and back to the first.
        p.shown = None;
        p.frame(Vec::new());
        p.frame(Vec::new());
        p.shown = Some(first);
        p.frame(Vec::new());
        assert_eq!(p.place(), place);
        p.reader.close(first);
        assert_eq!(p.reader.pages(first), 0);
        p.frame(Vec::new());
        assert!(p.reader.pages(second) > 0);
    }

    #[test]
    fn a_file_that_does_not_open() {
        let mut p = Program::new((Store::in_memory(), Settings::default()));
        let id = p.reader.open(&fixture("sample.tex"));
        p.shown = Some(id);
        p.until(|p| p.reader.error(id).is_some());
        assert_eq!(p.reader.pages(id), 0);
    }

    /// Every text marked, to tell it from one that is still in English.
    const MARKED: Words = Words {
        show_outline: "<show outline>",
        back: "<back>",
        forward: "<forward>",
        find: "<find>",
        fit_width: "<fit width>",
        zoom_in: "<zoom in>",
        zoom_out: "<zoom out>",
        go_to_page: "<go to page>",
        page_colors: "<page colors>",
        find_what: "<find what>",
        previous_match: "<previous>",
        next_match: "<next>",
        close_find: "<close find>",
        no_matches: "<no matches>",
        outline: "<outline>",
        no_outline: "<no outline>",
        outline_advice: "",
        colors: "<colors>",
        white: "<white>",
        green: "<green>",
        sepia: "<sepia>",
        night: "<night>",
        custom: "<custom>",
        copy: "<copy>",
        cut: "<cut>",
        paste: "<paste>",
        open_folder: "<open folder>",
        page: |page| format!("<{page}>"),
        pin: "<pin>",
        close_card: "<close card>",
        not_opened: |uri, program| format!("<{program} not {uri}>"),
        loading: "<loading>",
        could_not_open: |file| format!("<not {file}>"),
        shown_when_ready: "<when ready>",
        could_not_open_as: |what, why| format!("<not {what} as {why}>"),
        the_folder: "<folder>",
        could_not_reload: |file, why| format!("<not again {file} as{why}>"),
        only_addresses: |uri, program| format!("<{program} only addresses, not {uri}>"),
        empty_file: "<empty>",
        password: "<password>",
        no_pages: "<no pages>",
        page_size: |page| format!("<size of {page}>"),
        no_address: "<no address>",
        no_folder: "<no folder>",
        folder_gone: |folder| format!("<gone {folder}>"),
        windows_error: |folder, code| format!("<{code} for {folder:?}>"),
    };

    #[test]
    fn it_has_the_colors_of_the_program() {
        let mut p = Program::with("nolinks.pdf");
        let has = |p: &Program, color: egui::Color32| {
            let mut fills = p.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) => Some(r.fill),
                _ => None,
            });
            fills.any(|fill| fill == color)
        };
        let (light, dark) = (*Chrome::of(false), *Chrome::of(true));
        let mine = Chrome {
            canvas: egui::Color32::from_rgb(1, 200, 3),
            bar: egui::Color32::from_rgb(4, 201, 6),
            ..light
        };
        let look = |p: &mut Program, theme| {
            p.ctx.set_theme(theme);
            p.frame(Vec::new());
            p.frame(Vec::new());
        };
        look(&mut p, egui::Theme::Light);
        assert!(has(&p, light.bar) && has(&p, light.canvas));
        p.reader.set_colors(mine, dark);
        look(&mut p, egui::Theme::Light);
        assert!(has(&p, mine.bar) && has(&p, mine.canvas));
        assert!(!has(&p, light.canvas));
        look(&mut p, egui::Theme::Dark);
        assert!(has(&p, dark.bar) && has(&p, dark.canvas));
    }

    /// Nothing around the pages is said in English to who reads something
    /// else.
    #[test]
    fn it_is_said_in_another_language() {
        let dir = std::env::temp_dir().join(format!("texpeek-words-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let empty = dir.join("empty.pdf");
        std::fs::write(&empty, "").unwrap();

        let mut p = Program::new((Store::in_memory(), Settings::default()));
        p.reader.set_words(&MARKED);
        p.ctx.all_styles_mut(|s| {
            s.interaction.tooltip_delay = 0.0;
            s.interaction.show_tooltips_only_when_still = false;
        });
        let mut seen = std::collections::BTreeSet::new();
        let mut listen = |p: &Program| {
            for text in p.texts() {
                let keys = ["Ctrl+X", "Ctrl+C", "Ctrl+V", "Ctrl+I", "R", "G", "B"];
                let is_marked = text.starts_with('<') && text.ends_with('>');
                let is_word = text.contains(char::is_alphabetic) && !keys.contains(&&*text);
                assert!(is_marked || !is_word, "{text:?} is in English");
                seen.insert(text);
            }
        };
        let id = p.reader.open(&empty);
        p.shown = Some(id);
        p.until(|p| p.reader.error(id) == Some("<empty>"));
        p.frame(Vec::new());
        listen(&p);

        // Every button, with nothing found and with the outline shown.
        p.shown = Some(p.reader.open(&fixture("nolinks.pdf")));
        p.until(|p| p.reader.pages(p.shown.unwrap()) > 0 && !p.tab().waits());
        p.key(Modifiers::NONE, Key::F9);
        p.key(Modifiers::COMMAND, Key::F);
        listen(&p);
        p.frame(vec![Event::Text("nowhere".into())]);
        p.until(|p| p.tab().has_searched());
        for y in [20.0, 65.0] {
            for x in (200..900).step_by(9) {
                p.frame(vec![Event::PointerMoved(pos2(x as f32, y))]);
                p.frame(Vec::new());
                let typed = |t: &String| t == "nowhere";
                assert!(p.texts().iter().any(typed));
                for shape in &mut p.shapes {
                    if matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == "nowhere")
                    {
                        shape.shape = egui::Shape::Noop;
                    }
                }
                listen(&p);
            }
        }
        // The menu of the box, with what is there selected.
        p.key(Modifiers::COMMAND, Key::F);
        let word = p.text_rect("nowhere").unwrap().center();
        for pressed in [true, false] {
            p.button(word, PointerButton::Secondary, pressed);
        }
        p.frame(Vec::new());
        p.shapes
            .retain(|s| !matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "nowhere"));
        listen(&p);
        p.key(Modifiers::NONE, Key::Escape);
        p.key(Modifiers::NONE, Key::Escape);

        // The menus.
        let (from, to) = (
            p.on_pages(vec2(150.0, 100.0)),
            p.on_pages(vec2(400.0, 300.0)),
        );
        p.drag(from, to);
        for pressed in [true, false] {
            p.button(from, PointerButton::Secondary, pressed);
        }
        p.frame(Vec::new());
        listen(&p);
        p.key(Modifiers::NONE, Key::Escape);
        p.click(pos2(SIZE.x - 20.0, 20.0));
        p.frame(Vec::new());
        listen(&p);
        p.key(Modifiers::NONE, Key::Escape);

        // The card of a link.
        p.key(Modifiers::NONE, Key::F9);
        p.shown = Some(p.reader.open(&fixture("refs.pdf")));
        p.until(|p| p.reader.pages(p.shown.unwrap()) > 0 && !p.tab().waits());
        p.until(|p| p.tab().link_to(0, "table.3").is_some());
        let link = p.on_pages(p.tab().link_to(0, "table.3").unwrap());
        p.frame(vec![Event::PointerMoved(link)]);
        p.until(|p| p.tab().card_shown().is_some());
        let card = p.tab().card_shown().unwrap();
        for at in [card.center(), card.right_bottom() - vec2(14.0, 14.0)] {
            p.frame(vec![Event::PointerMoved(at)]);
            p.frame(Vec::new());
            p.frame(Vec::new());
            listen(&p);
        }

        let all = [
            "<not empty.pdf>",
            "<empty>",
            "<when ready>",
            "<show outline>",
            "<find>",
            "<fit width>",
            "<zoom in>",
            "<zoom out>",
            "<go to page>",
            "<page colors>",
            "<find what>",
            "<close find>",
            "<no matches>",
            "<outline>",
            "<no outline>",
            "<colors>",
            "<white>",
            "<green>",
            "<sepia>",
            "<night>",
            "<custom>",
            "<copy>",
            "<cut>",
            "<paste>",
            "<open folder>",
            "<pin>",
        ];
        let missing: Vec<&str> = all.into_iter().filter(|t| !seen.contains(*t)).collect();
        assert!(missing.is_empty(), "{missing:?} of {seen:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Where a file was being read is known the next time.
    #[test]
    fn a_place_is_kept() {
        let dir = std::env::temp_dir().join(format!("texpeek-reader-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut places = Vec::new();
        for _ in 0..2 {
            let mut p = Program::new(Store::open_in(dir.clone()));
            let id = p.reader.open(&fixture("outline.pdf"));
            p.shown = Some(id);
            p.until(|p| p.reader.pages(id) > 0 && !p.tab().waits());
            places.push(p.place());
            p.key(Modifiers::NONE, Key::End);
            places.push(p.place());
            p.reader.on_exit();
        }
        assert_eq!(places[0], Vec2::ZERO);
        assert!((places[2] - places[1]).length() < 1.0, "{places:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What a program has on a page is where the page is, and only what is in
    /// view is drawn.
    #[test]
    fn notes_are_on_their_pages() {
        let mut p = Program::with("links.pdf");
        let at = p.put_note(0, "Introduction");
        let words = p.tab().words_at(0, "Introduction").unwrap();
        assert!((at.center() - p.on_pages(words)).length() < 1.0);
        assert_eq!(p.note().painted, [0]);
        // The pictures of the page again, in the color of the pen.
        let pen = egui::Color32::from_rgb(PEN[0], PEN[1], PEN[2]);
        let is_pen = |s: &egui::epaint::ClippedShape| match &s.shape {
            egui::Shape::Mesh(m) => m.vertices.iter().all(|v| v.color == pen),
            egui::Shape::Rect(r) => r.brush.is_some() && r.fill == pen,
            _ => false,
        };
        let marks: Vec<Rect> = p.shapes.iter().filter(|s| is_pen(s)).map(bounds).collect();
        assert!(!marks.is_empty());
        let marked = marks.iter().fold(Rect::NOTHING, |a, b| a | *b);
        assert!((marked.min - at.min).length() < 1.5, "{marked} {at}");
        assert!((marked.max - at.max).length() < 1.5, "{marked} {at}");
        p.key(Modifiers::NONE, Key::End);
        assert!(!p.note().painted.contains(&0));
    }

    fn bounds(shape: &egui::epaint::ClippedShape) -> Rect {
        shape.shape.visual_bounding_rect()
    }

    /// The mouse is for the note first: what is below it hears nothing.
    #[test]
    fn the_mouse_is_for_the_note_first() {
        let mut p = Program::with("links.pdf");
        let at = p.put_note(0, "Introduction").center();
        for _ in 0..2 {
            p.click(at);
        }
        for _ in 0..30 {
            p.frame(Vec::new());
        }
        assert_eq!((p.note().clicks, p.tab().has_selection()), (2, false));

        let before = p.note().rect.unwrap();
        p.drag(at, at + vec2(60.0, 30.0));
        let after = p.note().rect.unwrap();
        assert!(!p.note().is_dragged && !p.tab().has_selection());
        assert!(after.left() > before.left() && after.top() > before.top());

        // Beside it, everything is as ever, also when the pointer comes over
        // it with the text selected so far.
        let words = p.on_pages(p.tab().words_at(0, "document tests").unwrap());
        let id = p.shown.unwrap();
        let there = p.reader.on_screen(id, 0, after).unwrap().center();
        p.button(words, PointerButton::Primary, true);
        p.frame(vec![Event::PointerMoved(words.lerp(there, 0.5))]);
        p.frame(vec![Event::PointerMoved(there)]);
        assert_eq!(p.reader.selected(id), None, "the button is held");
        p.button(there, PointerButton::Primary, false);
        assert_eq!(p.note().rect, Some(after));
        assert!(p.reader.selected(id).is_some());
        p.reader.clear_selection(id);
        assert_eq!(p.reader.selected(id), None);
    }

    /// A menu stays that of whoever opened it, wherever the pointer goes.
    #[test]
    fn a_menu_belongs_to_who_opened_it() {
        let mut p = Program::with("links.pdf");
        let at = p.put_note(0, "Introduction").center();
        let beside = p.on_pages(p.tab().words_at(0, "document tests").unwrap());
        let is_open = |p: &Program| egui::Popup::is_any_open(&p.ctx);
        for (place, is_mine) in [(at, true), (beside, false), (at, true)] {
            for pressed in [true, false] {
                p.button(place, PointerButton::Secondary, pressed);
            }
            let menus = p.note().menus;
            for to in [beside, at] {
                p.frame(vec![Event::PointerMoved(to)]);
                p.frame(Vec::new());
            }
            assert!(is_open(&p));
            assert_eq!(p.note().menus > menus, is_mine);
        }
    }

    /// Text is selected with its place in the text of the page.
    #[test]
    fn text_is_selected() {
        let mut p = Program::with("links.pdf");
        p.until(|p| p.tab().knows_page(0));
        let id = p.shown.unwrap();
        assert_eq!(p.reader.selected(id), None);
        let at = p.on_pages(p.tab().words_at(0, "Introduction").unwrap());
        for _ in 0..2 {
            p.click(at);
        }
        p.until(|p| p.reader.selected(id).is_some());
        let selected = p.reader.selected(id).unwrap();
        assert_eq!(selected.text, "Introduction");
        let [part] = &selected.parts[..] else {
            panic!("{selected:?}");
        };
        assert_eq!((part.page, part.lines.len()), (0, 1));
        // "Links and text for texpeek", "texpeek tests" and "1" come first.
        assert!((38..48).contains(&part.before), "{}", part.before);
        let on_screen = p.reader.on_screen(id, 0, part.lines[0]).unwrap();
        assert!(on_screen.contains(at));
    }

    /// Between the lines of what is selected, or marked on a dark page, there
    /// are no stripes where their boxes overlap.
    #[test]
    fn lines_have_no_stripes_between_them() {
        let mut p = Program::with("nolinks.pdf");
        let id = p.shown.unwrap();
        p.until(|p| p.tab().knows_page(0));
        let fills = |p: &Program, color: egui::Color32| {
            let fills = p.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.fill == color => Some(r.rect),
                _ => None,
            });
            fills.collect::<Vec<_>>()
        };
        let overlap = |rects: &[Rect]| {
            let mut pairs = rects.iter().enumerate();
            pairs.any(|(i, a)| rects[..i].iter().any(|b| a.intersect(*b).is_positive()))
        };
        for paper in [crate::paper::Paper::White, crate::paper::Paper::Night] {
            p.reader.sh.settings.paper = paper;
            p.frame(Vec::new());
            p.until(|p| !p.tab().waits());
            let (from, to) = (vec2(20.0, 20.0), p.tab().view_size() - vec2(40.0, 40.0));
            p.drag(p.on_pages(from), p.on_pages(to));
            p.frame(Vec::new());
            let of_text = p.reader.selected(id).unwrap().parts[0].lines.clone();
            assert!(overlap(&of_text), "or there is nothing to see here");
            let is_dark = paper == crate::paper::Paper::Night;
            let accent = Chrome::of(p.ctx.global_style().visuals.dark_mode).accent;
            let color = crate::chrome::faded(accent, if is_dark { 0.4 } else { 0.28 });
            let selected = fills(&p, color);
            assert!(selected.len() >= of_text.len() && !overlap(&selected));

            // The same boxes, of the program.
            p.note = Some(Note {
                lines: of_text,
                ..Default::default()
            });
            p.frame(Vec::new());
            let [r, g, b] = PEN;
            let pen = egui::Color32::from_rgb(r, g, b);
            let marked = fills(&p, crate::chrome::faded(pen, 0.4));
            assert_eq!(marked.is_empty(), !is_dark);
            assert!(!overlap(&marked));
            p.note = None;
        }
    }

    /// The program gets pictures of parts of pages, also of those that are not
    /// in view, in the colors it asks for. They take no room from the pages.
    #[test]
    fn the_program_gets_pictures_of_the_pages() {
        let mut p = Program::new((Store::in_memory(), Settings::default()));
        let id = p.reader.open(&fixture("refs.pdf"));
        let part = Rect::from_min_size(pos2(80.0, 80.0), vec2(200.0, 100.0));
        assert_eq!(
            p.reader.ask_picture(id, 0, part, 1.0, Look::WHITE),
            None,
            "it is not open"
        );
        p.shown = Some(id);
        p.until(|p| p.reader.pages(id) > 0);
        p.reader.sh.settings.paper = crate::paper::Paper::Night;
        p.until(|p| !p.tab().waits());
        let (night, before) = (p.reader.look(id).unwrap(), p.reader.sh.cache.bytes());
        assert!(night.dark);
        let last = p.reader.pages(id) - 1;
        let asked = [
            (0, 1.0, night),
            (last, 2.0, Look::WHITE),
            (last + 1, 1.0, night),
        ];
        let asked = asked.map(|(page, scale, look)| {
            let number = p.reader.ask_picture(id, page, part, scale, look);
            number.unwrap()
        });
        p.until(|p| p.tab().pictures.len() == 3);
        let there = p.reader.pictures(id);
        assert_eq!(there.iter().map(|(n, _)| *n).collect::<Vec<_>>(), asked);
        let sizes = there
            .iter()
            .map(|(_, p)| p.as_ref().map(|p| p.resolution()));
        assert_eq!(
            sizes.collect::<Vec<_>>(),
            [Some([200, 100]), Some([400, 200]), None]
        );
        for ((_, picture), look) in there.iter().zip([night, Look::WHITE]) {
            let pixels = picture.as_ref().unwrap().pixels();
            let [r, g, b] = look.paper;
            let paper = egui::Color32::from_rgb(r, g, b);
            let empty = pixels.iter().filter(|&&c| c == paper).count();
            assert!(empty > pixels.len() / 2 && empty < pixels.len());
        }
        assert_eq!(p.reader.sh.cache.bytes(), before);
        assert!(p.reader.pictures(id).is_empty());
    }

    /// Something of the program's can lie on links, and leave the clicks there
    /// to them.
    #[test]
    fn links_can_go_before_the_program() {
        let mut p = Program::with("links.pdf");
        p.until(|p| p.tab().knows_page(0));
        let links = p.reader.docs[0].take_links(0);
        let mut inside = links.iter().filter(|l| matches!(l.to, LinkTo::Place(_)));
        let link = inside.next().unwrap().rect;
        p.reader.docs[0].give_links(0, links);
        p.note = Some(Note {
            rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 800.0))),
            ..Default::default()
        });
        let link = p.reader.on_screen(p.shown.unwrap(), 0, link).unwrap();
        let link = link.center();
        p.click(link);
        p.rest();
        assert_eq!((p.note().clicks, p.place()), (1, Vec2::ZERO));
        p.note.as_mut().unwrap().spares_links = true;
        p.click(link - vec2(0.0, 40.0));
        p.rest();
        assert_eq!((p.note().clicks, p.place()), (2, Vec2::ZERO));
        p.click(link);
        p.rest();
        assert_eq!(p.note().clicks, 2);
        assert_ne!(p.place(), Vec2::ZERO);
    }

    /// The text between two places is as if it had been selected. A program
    /// that has only the file finds the same in it.
    #[test]
    fn text_is_taken_between_two_places() {
        let mut p = Program::with("nolinks.pdf");
        let id = p.shown.unwrap();
        let file = mupdf::Document::open(fixture("nolinks.pdf").to_str().unwrap()).unwrap();
        let page = PageText::read(&file.load_page(0).unwrap()).unwrap();
        assert_eq!(p.reader.space(id, 0), Some(page.space()));
        // Down the left column, and up the right one.
        for (x, from, to) in [(150.0, 100.0, 190.0), (450.0, 190.0, 70.0)] {
            let (a, b) = ((0, pos2(x, from)), (0, pos2(x, to)));
            let there = p.between(a, b);
            assert_eq!(p.between(b, a), there);
            let [part] = &there.parts[..] else {
                panic!("{there:?}");
            };
            assert!(part.page == 0 && part.lines.len() > 5, "{there:?}");
            let is_left = |r: &Rect| r.center().x < 297.0;
            assert!(part.lines.iter().all(|r| is_left(r) == (x < 297.0)));
            let found = page.within(&part.lines);
            assert_eq!(found, Some((there.text.clone(), part.before)));

            // One place has no text, but it is somewhere in the text.
            let at = pos2(x, from.min(to));
            let none = p.between((0, at), (0, at));
            assert_eq!((none.text.as_str(), none.parts.len()), ("", 1));
            assert_eq!(none.parts[0].before, part.before);
            assert_eq!(page.before(at), part.before);
            assert!(none.parts[0].lines.is_empty());
        }
    }

    /// It does not have to be on a page in view, nor on one page.
    #[test]
    fn text_is_taken_from_any_page() {
        let mut p = Program::with("refs.pdf");
        let id = p.shown.unwrap();
        let last = p.reader.pages(id) - 1;
        assert!(!p.tab().knows_page(last));
        let (a, b) = ((last - 1, pos2(150.0, 300.0)), (last, pos2(150.0, 540.0)));
        assert_eq!(p.reader.text_between(id, a, b), None);
        let there = p.between(a, b);
        let pages: Vec<usize> = there.parts.iter().map(|p| p.page).collect();
        assert_eq!(pages, [last - 1, last]);
        assert!(there.parts[0].before > 0 && there.parts[1].before == 0);
        let nowhere = (last + 1, Pos2::ZERO);
        assert_eq!(p.reader.text_between(id, a, nowhere), None);
    }

    /// A page without text has an empty one, which does not have to be waited
    /// for.
    #[test]
    fn a_page_without_text_has_an_empty_one() {
        let dir = std::env::temp_dir().join(format!("texpeek-scan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("scan.pdf");
        std::fs::write(&file, crate::render::tests::squares(&[])).unwrap();
        let mut p = Program::new((Store::in_memory(), Settings::default()));
        let id = p.reader.open(&file);
        p.shown = Some(id);
        let (a, b) = ((0, pos2(10.0, 10.0)), (0, pos2(150.0, 80.0)));
        assert_eq!(p.reader.text_between(id, a, b), None, "it is not open");
        p.until(|p| p.reader.pages(id) > 0);
        let part = SelectedPart {
            page: 0,
            before: 0,
            lines: Vec::new(),
        };
        let nothing = Selected {
            text: String::new(),
            parts: vec![part],
        };
        assert_eq!(p.between(a, b), nothing);
        // From memory: on Windows, a file that is open cannot be deleted.
        let bytes = std::fs::read(&file).unwrap();
        let there = mupdf::Document::from_bytes(&bytes, "application/pdf").unwrap();
        let text = PageText::read(&there.load_page(0).unwrap()).unwrap();
        assert_eq!(
            (text.within(&[Rect::EVERYTHING]), text.before(a.1)),
            (None, 0)
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A program can go to a place before the file is open.
    #[test]
    fn a_place_is_gone_to() {
        let mut p = Program::new((Store::in_memory(), Settings::default()));
        let id = p.reader.open(&fixture("outline.pdf"));
        // Near the bottom of the page, in the PDF.
        let place = [100.0, 60.0, 150.0, 72.0];
        p.reader.go_to(id, 3, Some(place));
        p.shown = Some(id);
        p.until(|p| p.reader.pages(id) > 0 && !p.tab().waits());
        let at = p.reader.space(id, 3).unwrap().rect_to_page(place);
        let at = p.reader.on_screen(id, 3, at).unwrap();
        assert!(Rect::from_min_size(Pos2::ZERO, SIZE).contains_rect(at));
        let there = p.place();
        p.reader.go_to(id, 1, None);
        p.frame(Vec::new());
        p.frame(Vec::new());
        assert_eq!(p.reader.page(id), 1);
        p.key(Modifiers::ALT, Key::ArrowLeft);
        assert_eq!(p.place(), there);

        let mut p = Program::new((Store::in_memory(), Settings::default()));
        let id = p.reader.open(&fixture("outline.pdf"));
        p.reader.go_to(id, 2, None);
        p.shown = Some(id);
        p.until(|p| p.reader.pages(id) > 0 && !p.tab().waits());
        assert_eq!(p.reader.page(id), 2);
    }

    /// The program can keep the places itself.
    #[test]
    fn a_file_is_opened_at_a_place() {
        let mut p = Program::with("outline.pdf");
        p.key(Modifiers::COMMAND, Key::Num1);
        p.key(Modifiers::NONE, Key::End);
        let (at, place) = (p.reader.place(p.shown.unwrap()).unwrap(), p.place());
        assert!(at.at.page > 0 && at.zoom.is_some());
        let mut p = Program::new((Store::in_memory(), Settings::default()));
        let id = p.reader.open_at(&fixture("outline.pdf"), at);
        p.shown = Some(id);
        p.until(|p| p.reader.pages(id) > 0 && !p.tab().waits());
        assert!((p.place() - place).length() < 1.0);
    }

    /// The pictures of PDFs that are not shown go when there are too many.
    #[test]
    fn the_pictures_have_a_limit() {
        let mut p = Program::with("outline.pdf");
        let before = p.reader.sh.cache.bytes();
        assert!(before > 1);
        p.reader.set_limit(1);
        p.frame(Vec::new());
        let shown = p.reader.sh.cache.bytes();
        assert!(shown > 0 && shown < before, "what is on screen stays");
        p.shown = None;
        let other = p.reader.open(&fixture("links.pdf"));
        p.shown = Some(other);
        p.until(|p| p.reader.pages(other) > 0 && !p.tab().waits());
        let first = p.reader.docs[0].docs().next().unwrap();
        assert!(p.reader.sh.cache.keys_for_page(first, 0).is_empty());
        // Without a PDF on screen, none has to stay.
        p.shown = None;
        for _ in 0..2 {
            p.frame(Vec::new());
        }
        p.reader.set_limit(0);
        assert_eq!(p.reader.sh.cache.bytes(), 0);
    }

    #[test]
    fn pages_have_labels() {
        let mut p = Program::with("report.pdf");
        let id = p.shown.unwrap();
        assert_eq!(p.reader.page_label(id, 0), None);
        let until = Instant::now() + Duration::from_secs(20);
        while p.reader.page_label(id, 0).is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
            p.frame(Vec::new());
        }
        assert_eq!(p.reader.page_label(id, 0), Some("1"));
        assert_eq!(p.reader.page_label(id, 99), None);
    }
}
