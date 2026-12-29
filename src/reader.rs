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
//! shows one PDF at a time there.

use std::path::Path;
use std::sync::mpsc::Receiver;

use egui::{Key, Modifiers};

use crate::app::{self, Outcome, Shared};
use crate::chrome::Chrome;
use crate::editor::Editor;
use crate::state::{Settings, Store};
use crate::synctex::Answer;
use crate::tab::{ErrorKind, Tab};
use crate::wheel::Wheel;

/// One of the PDFs that are open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DocId(u64);

/// The PDFs that are open, and what they share.
pub struct Reader {
    sh: Shared,
    docs: Vec<Tab>,
    /// The one that is shown.
    shown: Option<DocId>,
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
}

impl Reader {
    /// `program` is what the program is called in messages. The page color,
    /// the outline and the places where files were being read are kept in the
    /// store: [`Store::open`] with a name of the program's own, or
    /// [`Store::open_in`] with a folder.
    ///
    /// This gives egui the fonts and the looks of texpeek, and changes some of
    /// its options that the pages need so.
    pub fn new(program: &str, ctx: &egui::Context, kept: (Store, Settings)) -> Reader {
        app::set_up(ctx);
        let (sh, outcome_rx) = Shared::new(program, ctx, Editor::default(), kept);
        Reader {
            sh,
            docs: Vec::new(),
            shown: None,
            drawn: false,
            outcome_rx,
            wheel: Wheel::default(),
            wheel_was_before: false,
            focused: false,
            covered: false,
        }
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

    /// Why it could not be opened, if it could not.
    pub fn error(&self, id: DocId) -> Option<&str> {
        self.tab(id)?.failure()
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
        sh.frame += 1;
        app::update_input_options(ctx);
        // Behind a dialog of the program, nothing is for the pages.
        let behind = !ctx.memory(|m| m.allows_interaction(ui.layer_id()));
        // egui has taken the keyboard from what had it by now, if Escape was
        // pressed: what counts is the frame before.
        sh.keys_taken = self.focused || behind || egui::Popup::is_any_open(ctx);
        self.wheel_was_before |= tab.left_card(ctx);
        app::ignore_old_wheel(&mut self.wheel_was_before, ctx);
        sh.no_zoom = self.wheel_was_before || behind;
        sh.loading = tab.loading.is_some();
        if !behind {
            if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::I)) {
                sh.toggle_night();
            }
            tab.handle_global_input(sh);
        }
        tab.ui(sh, ui, Chrome::of(ui.visuals().dark_mode));

        self.focused = ctx.memory(|m| m.focused().is_some());
        self.covered = behind || egui::Popup::is_any_open(ctx);
        sh.cache.evict(&[sh.frame]);
        if let Some(wait) = tab.note_position(sh, false) {
            sh.repaint_after(wait);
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

    use egui::{Event, PointerButton, Pos2, Rect, Vec2, vec2};

    use super::*;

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

        fn frame(&mut self, events: Vec<Event>) {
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
                if let Some(id) = self.shown {
                    self.reader.ui(id, ui);
                }
                if self.has_dialog {
                    egui::Modal::new(egui::Id::unique("dialog")).show(ui.ctx(), |ui| {
                        ui.label("Delete it?");
                    });
                }
            });
            out.textures_delta.clear();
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

        fn click(&mut self, at: Pos2) {
            for pressed in [true, false] {
                self.frame(vec![
                    Event::PointerMoved(at),
                    Event::PointerButton {
                        pos: at,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ]);
            }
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
}
