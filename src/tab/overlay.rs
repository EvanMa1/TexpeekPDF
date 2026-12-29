//! What another program has on the pages, as notes of its own: it draws them
//! over the picture of each page, and the mouse is for them first. texpeek's
//! own windows have none.

use super::*;
use crate::render::{IsHidden, page_content, sync_transform};
use crate::text::Cursor;

/// What a program has on the pages of a PDF. Places on a page are in points
/// from its top left corner, as it is shown; those in the PDF itself, as of its
/// annotations, are others: see [`Space`].
pub trait Overlay {
    /// Draws on a page in view: over its picture, and under what is marked
    /// there by a search and as selected.
    fn paint(&mut self, page: &OnPage);

    /// The mouse on the pages, in each frame: `response` is that of all of
    /// them. If this returns true, what it does there is for the program:
    /// texpeek follows no link then, selects no text and has no menu. While
    /// the pointer only rests on something of the program's, false leaves the
    /// card of a link below to come up.
    ///
    /// A drag starts a little after the button was pressed, and what is under
    /// the pointer by then can be something else: ask egui for the
    /// `press_origin`. This is not called while text is being selected, nor
    /// while the menu of texpeek is open or the pointer is on one of its
    /// cards. As long as a menu that was opened here with
    /// [`egui::Response::context_menu`] is open, the mouse is for the program.
    fn pointer(&mut self, _pages: &OnPages, _response: &egui::Response) -> bool {
        false
    }
}

/// How places on a page as it is shown belong to those that the PDF has for
/// them. There, y goes up, mostly from the bottom left corner, and the page is
/// not cropped or turned yet. Rectangles are `[x0, y0, x1, y1]`, with the lower
/// numbers first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Space {
    /// From the top left corner of the media box, y down, to the page.
    to_page: PageTransform,
    to_media: PageTransform,
    corner: (f32, f32),
}

impl Space {
    /// A place of the PDF on the page as it is shown.
    pub fn to_page(&self, [x, y]: [f32; 2]) -> Pos2 {
        let (x, y) = self.to_page.apply(x - self.corner.0, self.corner.1 - y);
        pos2(x, y)
    }

    /// A place on the page as it is shown, for the PDF.
    pub fn to_pdf(&self, at: Pos2) -> [f32; 2] {
        let (x, y) = self.to_media.apply(at.x, at.y);
        [self.corner.0 + x, self.corner.1 - y]
    }

    /// The same for rectangles.
    pub fn rect_to_page(&self, [x0, y0, x1, y1]: [f32; 4]) -> Rect {
        Rect::from_two_pos(self.to_page([x0, y0]), self.to_page([x1, y1]))
    }

    pub fn rect_to_pdf(&self, r: Rect) -> [f32; 4] {
        let ([ax, ay], [bx, by]) = (self.to_pdf(r.min), self.to_pdf(r.max));
        [ax.min(bx), ay.min(by), ax.max(bx), ay.max(by)]
    }
}

impl Space {
    fn new(to_page: PageTransform, corner: (f32, f32)) -> Option<Space> {
        Some(Space {
            to_page,
            to_media: to_page.invert()?,
            corner,
        })
    }
}

impl Doc {
    pub fn space(&self, page: usize) -> Option<Space> {
        Space::new(*self.sync.get(page)?, *self.corners.get(page)?)
    }
}

/// The text of a page, for a program that reads PDFs without showing them. It
/// is the same as when text is selected there: so are the numbers of letters.
pub struct PageText {
    content: PageContent,
    space: Space,
}

impl PageText {
    pub fn read(page: &mupdf::Page) -> Result<PageText, String> {
        let bounds = page.bounds().map_err(|e| e.to_string())?;
        let (to_page, corner) = sync_transform(page.clone(), bounds);
        Ok(PageText {
            content: page_content(page, bounds)?,
            space: Space::new(to_page, corner).ok_or("the page has no size")?,
        })
    }

    /// How places on the page belong to those in the PDF.
    pub fn space(&self) -> Space {
        self.space
    }

    /// The text of the letters whose middle is in one of these rectangles on
    /// the page, with what is between them on a line, and how many letters
    /// there are on the page before it. None if there are none.
    pub fn within(&self, rects: &[Rect]) -> Option<(String, usize)> {
        let (text, from) = self.content.text_in(rects)?;
        Some((text, self.content.before(from)))
    }

    /// How many letters there are on the page before a place on it, as
    /// [`Reader::text_between`](crate::reader::Reader::text_between) has it for
    /// that place alone.
    pub fn before(&self, at: Pos2) -> usize {
        self.content.before(nearest(&self.content, at))
    }
}

/// The place in the text of a page nearest to `at`: the start of it if the
/// page has none.
fn nearest(content: &PageContent, at: Pos2) -> Cursor {
    content.cursor_at(at).unwrap_or(content.start())
}

/// What there is to draw on the pages, for `paint_pages`.
pub(super) struct Over<'a> {
    pub overlay: &'a mut dyn Overlay,
    pub doc: &'a Doc,
}

/// Text that is selected.
#[derive(Clone, Debug, PartialEq)]
pub struct Selected {
    pub text: String,
    /// What of it is on each page.
    pub parts: Vec<SelectedPart>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectedPart {
    pub page: usize,
    /// How many letters there are on the page before it.
    pub before: usize,
    /// Its lines, on the page as it is shown.
    pub lines: Vec<Rect>,
}

/// A page that is being drawn.
pub struct OnPage<'a> {
    /// Which one it is, from 0 on.
    pub page: usize,
    pub space: Space,
    pub painter: &'a egui::Painter,
    /// Where it is on screen.
    pub screen: Rect,
    /// Logical pixels in a point.
    pub zoom: f32,
    /// Its ink is light on dark.
    pub is_dark: bool,
    pub(super) look: Look,
    /// The pictures drawn of it, if it is there as a whole.
    pub(super) tiles: Option<&'a [(egui::TextureId, Rect)]>,
}

impl OnPage<'_> {
    /// A rectangle on the page, on screen.
    pub fn on_screen(&self, r: Rect) -> Rect {
        on_screen(self.screen.min, self.zoom, r)
    }

    /// Goes over rectangles on the page with a felt pen, as over the lines of
    /// a text: the text in them stays as dark as it is. On a dark page, the
    /// color is laid over it, only once where two of them overlap.
    pub fn mark(&self, rects: &[Rect], color: [u8; 3]) {
        let on_screen = rects.iter().map(|r| self.on_screen(*r));
        let in_view = on_screen.filter(|r| r.intersects(self.painter.clip_rect()));
        match self.tiles.filter(|_| !self.look.dark) {
            Some(tiles) => {
                let color = rgb(self.look.tinted(color));
                in_view.for_each(|r| redraw(self.painter, tiles, r, color));
            }
            None => lay_over(self.painter, in_view, chrome::faded(rgb(color), 0.4)),
        }
    }
}

/// Where the pages are on screen.
pub struct OnPages<'a> {
    doc: &'a Doc,
    links: &'a HashMap<usize, Vec<Link>>,
    lay: &'a Layout,
    /// Where the top left corner of the first one would be.
    origin: Pos2,
}

impl OnPages<'_> {
    /// Logical pixels in a point.
    pub fn zoom(&self) -> f32 {
        self.lay.zoom
    }

    /// The place on a page belongs to this in the PDF.
    pub fn space(&self, page: usize) -> Option<Space> {
        self.doc.space(page)
    }

    /// The page at a point of the screen, and the place on it. Between two
    /// pages, that is outside of the page it is next to.
    pub fn place(&self, at: Pos2) -> Option<(usize, Pos2)> {
        let at = at - self.origin;
        let page = self.lay.page_at_y(at.y);
        let r = self.lay.pages.get(page)?;
        let zoom = self.lay.zoom;
        Some((page, pos2((at.x - r.x) / zoom, (at.y - r.y) / zoom)))
    }

    /// Whether there is a link at a place on a page, which a click follows if
    /// the program leaves it to texpeek. The links of a page are known a little
    /// after it comes into view.
    pub fn has_link(&self, page: usize, at: Pos2) -> bool {
        let links = self.links.get(&page);
        links.is_some_and(|l| text::link_at(l, at).is_some())
    }

    /// A rectangle on a page, on screen.
    pub fn on_screen(&self, page: usize, r: Rect) -> Option<Rect> {
        let p = self.lay.pages.get(page)?;
        Some(on_screen(self.origin + vec2(p.x, p.y), self.lay.zoom, r))
    }
}

fn on_screen(corner: Pos2, zoom: f32, r: Rect) -> Rect {
    Rect::from_min_max(
        corner + r.min.to_vec2() * zoom,
        corner + r.max.to_vec2() * zoom,
    )
}

impl Tab {
    /// Lets the program have the mouse first. Returns whether it has taken it.
    pub(super) fn ask_overlay(
        &mut self,
        overlay: &mut dyn Overlay,
        lay: &Layout,
        response: &egui::Response,
        origin: Pos2,
    ) -> bool {
        // The menu of a right click belongs to whoever opened it.
        let has_menu = response.context_menu_opened() && !response.secondary_clicked();
        let on_card = response.hover_pos().is_some_and(|p| self.is_on_card(p));
        let was_taken = std::mem::take(&mut self.is_taken);
        // It hears of the end of a drag wherever that is.
        let goes_on = was_taken && (response.dragged() || response.drag_stopped());
        if !goes_on && (self.selecting || on_card || (has_menu && !was_taken)) {
            return false;
        }
        let Some(doc) = &self.doc else { return false };
        let pages = OnPages {
            doc,
            links: &self.links,
            lay,
            origin,
        };
        self.is_taken = overlay.pointer(&pages, response) || (has_menu && was_taken);
        if self.is_taken {
            if response.clicked() {
                self.selection = None;
                self.word = None;
            }
            if response.ctx.input(|i| i.pointer.any_click()) {
                // The second of two is not for the pages below either.
                (self.clicked, self.early) = (Clicked::Elsewhere, None);
            }
        }
        self.is_taken
    }

    /// Leaves annotations out of the pages, those of which this says so.
    pub fn hide(&mut self, which: Option<IsHidden>) {
        if self.hides == which.is_some() {
            return;
        }
        self.hides = which.is_some();
        self.worker.send(Request::Hide(which));
        // Pages that were drawn, or are being drawn, are drawn anew.
        if let Some(doc) = &self.doc {
            self.worker.send(Request::Reload { doc: doc.id });
        }
    }

    pub fn space(&self, page: usize) -> Option<Space> {
        self.doc.as_ref()?.space(page)
    }

    /// Where the document is being read, or was before a jump that is on its
    /// way.
    pub fn read_at(&self) -> Option<state::Position> {
        let now = self.position().map(|(_, at)| at);
        now.or(self.seen.map(|(at, _)| at))
    }

    /// What a page is called in the PDF. Asks for it the first time.
    pub fn label_of(&mut self, page: usize) -> Option<&str> {
        let doc = self.doc.as_ref()?.id;
        if self.labels.as_ref().is_none_or(|(d, _)| *d != doc) {
            self.labels = Some((doc, Vec::new()));
            self.worker.send(Request::Labels { doc });
        }
        Some(self.labels.as_ref()?.1.get(page)?)
    }

    /// The colors of the pages.
    pub fn look(&self) -> Look {
        self.pages_look
    }

    /// Asks for a picture of a part of a page, which comes in `pictures`
    /// under this number.
    pub fn ask_picture(&mut self, page: usize, part: Rect, scale: f32, look: Look) -> Option<u64> {
        self.doc.as_ref()?;
        self.pictures_asked += 1;
        let id = self.pictures_asked;
        self.worker.send(Request::Picture {
            id,
            page: page as u32,
            part,
            scale,
            look,
        });
        Some(id)
    }

    /// Scrolls to a place on a page of the document, in the coordinates of
    /// the PDF, or to the top of the page. It may not have been drawn yet.
    pub fn show_place(&mut self, page: usize, place: Option<[f32; 4]>) {
        self.note_jump();
        let space = self.space(page);
        match place.zip(space).map(|(at, space)| space.rect_to_page(at)) {
            Some(place) => self.scroll_to = Some((page, place)),
            None if self.layout.is_some() => self.go_to_page(page),
            None => {
                self.reload_anchor = Some(layout::Anchor {
                    page,
                    x_pt: 0.0,
                    y_pt: 0.0,
                });
            }
        }
    }

    /// The text selected, once the mouse button is let go of and that of all
    /// its pages is known.
    pub fn selected(&self) -> Option<Selected> {
        let selection = self
            .selection
            .filter(|s| !s.is_empty() && !self.selecting)?;
        self.selected_by(&selection)
    }

    fn selected_by(&self, selection: &Selection) -> Option<Selected> {
        let part = |page| {
            let content = self.pages.get(&page)?;
            Some(SelectedPart {
                page,
                before: content.before(selection.on_page(page, content)?.0),
                lines: selection.rects(page, content),
            })
        };
        Some(Selected {
            text: selection.text(&self.pages)?,
            parts: selection.pages().map(part).collect::<Option<_>>()?,
        })
    }

    /// The text between two places on pages. Asks for that of pages that is
    /// not known yet.
    pub fn text_between(&mut self, a: (usize, Pos2), b: (usize, Pos2)) -> Option<Selected> {
        let doc = self.doc.as_ref()?;
        let last = a.0.max(b.0);
        if last >= doc.sizes.len() {
            return None;
        }
        for page in a.0.min(b.0)..=last {
            if !self.pages.contains_key(&page) && self.pages_asked.insert(page) {
                self.worker.send(Request::Content {
                    doc: doc.id,
                    page: page as u32,
                });
            }
        }
        let cursor = |(page, at): (usize, Pos2)| {
            let content = self.pages.get(&page)?;
            Some((page, nearest(content, at)))
        };
        self.selected_by(&Selection {
            anchor: cursor(a)?,
            focus: cursor(b)?,
        })
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.word = None;
    }

    /// Where a rectangle on a page was on screen in the last frame.
    pub fn place_on_screen(&self, page: usize, r: Rect) -> Option<Rect> {
        let pages = OnPages {
            doc: self.doc.as_ref()?,
            links: &self.links,
            lay: self.layout.as_ref()?,
            origin: self.view.min - self.scroll,
        };
        pages.on_screen(page, r)
    }
}
