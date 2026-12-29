//! The card that shows what a link leads to, next to the link: the page the
//! place is on, scrolled to what the link refers to, which is marked. The
//! pointer can go into the card, to scroll it. A number in the text that is
//! that of an equation or of an entry of the references has one as well,
//! without a link (see [`crate::mention`]).

use super::*;
use crate::render::Question;

/// How long the pointer rests on a link before what it leads to is shown.
const DELAY: Duration = Duration::from_millis(350);
/// How long a card stays while the pointer is neither on it nor on its
/// link: it may be on its way from one to the other.
const GRACE: Duration = Duration::from_millis(300);
/// How long a card waits for its page to be drawn.
const DRAWN: Duration = Duration::from_millis(150);

/// The line below the page that says which one it is.
pub(super) const FOOT: f32 = 24.0;
/// Between the border of the card and the page in it, so that its corners
/// can be round.
pub(super) const PAD: f32 = 4.0;
/// Between the card and its link, and the edges of the view.
pub(super) const GAP: f32 = 6.0;
pub(super) const EDGE: f32 = 8.0;
/// The size of the page in the card: at least this, and not wider than that.
const SMALLEST: Vec2 = vec2(160.0, 44.0);
pub(super) const WIDEST: f32 = 760.0;
/// The margin around what is shown of a page, in points.
const MARGIN: Vec2 = vec2(10.0, 2.0);

/// What a link leads to, being looked at.
pub struct Preview {
    pub id: u64,
    pub source: Source,
    /// What was asked.
    what: Question,
    /// The place it leads to. That of a number in the text is not known at
    /// first, and may not be known at all: there is no card then.
    target: Option<outline::Target>,
    /// What it refers to, once known, and when that was.
    found: Option<(Option<refer::Found>, Instant)>,
    /// Where the card is, once that is known.
    card: Option<Card>,
    /// Whether the card is there to be seen, and for how many frames it
    /// has been, up to a few.
    shown: bool,
    frames: u8,
    /// Since when the pointer is neither on the card nor on the link.
    left: Option<Instant>,
    /// How far the page in the card is scrolled.
    #[cfg(test)]
    pub offset: Vec2,
}

impl Preview {
    pub fn found(&mut self, to: Option<outline::Target>, found: Option<refer::Found>) {
        self.target = to;
        self.found = Some((found, Instant::now()));
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    #[cfg(test)]
    pub fn page(&self) -> Option<usize> {
        self.target.map(|to| to.page)
    }

    #[cfg(test)]
    pub fn rect(&self) -> Option<Rect> {
        self.card.as_ref().filter(|_| self.shown).map(|c| c.rect)
    }

    fn is_on(&self, p: Pos2) -> bool {
        self.shown && self.card.as_ref().is_some_and(|c| c.rect.contains(p))
    }
}

/// Where a card is and what it shows. It stays as it is while it is open.
#[derive(Clone, Debug)]
struct Card {
    /// On screen, border and all.
    rect: Rect,
    /// The link, on screen.
    link: Rect,
    frame: Framing,
    /// The view the card is in, where the pages were scrolled to and how
    /// they looked.
    view: Rect,
    scroll: Vec2,
    look: Look,
}

impl Card {
    /// Next to `link`, in `view`: below it, or above it if there is more
    /// room.
    fn new(
        link: Rect,
        view: Rect,
        (scroll, look): (Vec2, Look),
        frame: impl Fn(Vec2) -> Framing,
    ) -> Card {
        let around = vec2(2.0 * PAD, PAD + FOOT);
        let below = view.bottom() - EDGE - (link.bottom() + GAP);
        let above = (link.top() - GAP) - (view.top() + EDGE);
        let width = (view.width() - 2.0 * EDGE).min(WIDEST);
        // Not less than a strip, over the link if it has to be.
        let room = |height: f32| (vec2(width, height) - around).max(vec2(60.0, 40.0));
        let mut frame_below = frame(room(below));
        let mut is_below = true;
        if above > below {
            let frame_above = frame(room(above));
            let more =
                |a: &Framing, b: &Framing| a.size.y > b.size.y + 0.5 || a.scale > b.scale + 0.01;
            if more(&frame_above, &frame_below) {
                (frame_below, is_below) = (frame_above, false);
            }
        }
        let frame = frame_below;
        let size = frame.size + around;
        let x = (link.left() - 12.0)
            .min(view.right() - EDGE - size.x)
            .max(view.left() + EDGE);
        let y = if is_below {
            (link.bottom() + GAP).min(view.bottom() - EDGE - size.y)
        } else {
            link.top() - GAP - size.y
        };
        Card {
            rect: Rect::from_min_size(pos2(x, y.max(view.top() + EDGE)), size),
            link,
            frame,
            view,
            scroll,
            look,
        }
    }

    /// Whether the pointer at `p` is on the link, on the card, or on the way
    /// between them.
    fn is_near(&self, p: Pos2) -> bool {
        let both = self.rect.union(self.link);
        let between = if self.rect.top() >= self.link.bottom() {
            self.link.bottom()..=self.rect.top()
        } else {
            self.rect.bottom()..=self.link.top()
        };
        self.rect.contains(p)
            || self.link.expand(1.0).contains(p)
            || (both.contains(p) && between.contains(&p.y))
    }
}

/// How much of a page a card shows, and which part.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Framing {
    /// Of the part of the page that is shown, on screen.
    pub size: Vec2,
    /// Logical pixels per point.
    pub scale: f32,
    /// How far the page is scrolled at first.
    pub offset: Vec2,
}

impl Framing {
    /// Frames what is `found` at `target` on a page of `page` points, in at
    /// most `room`; `zoom` is that of the pages. What is found is in the
    /// middle, unless that is too close to the edge of the page.
    pub fn new(
        page: Vec2,
        target: &outline::Target,
        found: Option<&refer::Found>,
        zoom: f32,
        room: Vec2,
    ) -> Framing {
        let nearby = Framing::nearby(page, target);
        let whole = found.map_or(nearby, |f| f.whole);
        let around = found.map_or(nearby, |f| f.around);
        let least_wanted = (whole.size() + 2.0 * MARGIN).min(page).max(Vec2::ONE);
        // As large as the pages are read, if that is a size to read at. A
        // picture is better small than in part and without its caption.
        let least = if found.is_some_and(|f| f.is_picture) {
            0.6
        } else {
            1.0
        };
        let fitting = (room.x / least_wanted.x).min(room.y / least_wanted.y);
        let mut scale = zoom.clamp(1.2, 2.0).min(fitting.max(least));
        // The lines around it are shown whole, if they can be read at the size
        // at which there is room for that.
        let lines = room.x / (around.width() + 2.0 * MARGIN.x);
        if lines >= 1.0 {
            scale = scale.min(lines);
        }
        // Else as much of them as there is room for, from where they begin if
        // what is found is in that.
        let width = (room.x / scale).min(page.x) - 2.0 * MARGIN.x;
        let mut lines = around.x_range();
        if width < lines.span() && whole.width() <= width {
            let middle = whole.center().x - width / 2.0;
            if whole.right() > lines.min + width {
                lines.min = middle.max(lines.min).min(lines.max - width);
            }
            lines.max = lines.min + width;
        }
        // From where on how much is shown, across and down the page.
        let span = |whole: egui::Rangef, around: egui::Rangef, margin: f32, room, least, page| {
            let room = f32::min(room, page * scale);
            // The text around it, if there is room for that.
            let length = |r: egui::Rangef| (r.span() + 2.0 * margin) * scale;
            let shown = if length(around) <= room + 0.1 {
                around
            } else {
                whole
            };
            let size = length(shown).max(least).min(room);
            // What does not fit is shown from where it begins.
            let start = if length(shown) <= room {
                shown.center() * scale - size / 2.0
            } else {
                (shown.min - margin) * scale
            };
            (start.clamp(0.0, page * scale - size), size)
        };
        let x = span(whole.x_range(), lines, MARGIN.x, room.x, SMALLEST.x, page.x);
        let y = span(
            whole.y_range(),
            around.y_range(),
            MARGIN.y,
            room.y,
            SMALLEST.y,
            page.y,
        );
        Framing {
            size: vec2(x.1, y.1),
            scale,
            offset: vec2(x.0, y.0),
        }
    }

    /// What is shown if it is not known what a link refers to: a piece of
    /// the page around the place.
    fn nearby(page: Vec2, target: &outline::Target) -> Rect {
        let paper = Rect::from_min_size(Pos2::ZERO, page);
        // A slide is shown whole.
        if page.y < 400.0 {
            return paper;
        }
        let y = target.y.unwrap_or(0.0).clamp(0.0, page.y) - 40.0;
        let (x, width) = match target.x {
            Some(x) => (x.clamp(0.0, page.x), 280.0),
            None => (0.1 * page.x, 0.8 * page.x),
        };
        Rect::from_min_size(pos2(x, y), vec2(width, 160.0)).intersect(paper)
    }
}

impl Tab {
    /// Whether there is a card at `p`, pinned or not: it is not the pages the
    /// wheel is for there.
    pub(super) fn is_on_card(&self, p: Pos2) -> bool {
        self.is_on_preview(p) || self.pins.iter().any(|c| c.is_on(p))
    }

    fn is_on_preview(&self, p: Pos2) -> bool {
        self.preview.as_ref().is_some_and(|c| c.is_on(p))
    }

    /// Whether the pointer has just left a card. What is left of a turn of
    /// the wheel made there is not for the pages.
    pub fn left_card(&mut self, ctx: &egui::Context) -> bool {
        let pointer = ctx.input(|i| i.pointer.hover_pos());
        let on = pointer.is_some_and(|p| self.is_on_card(p));
        std::mem::replace(&mut self.was_on_card, on) && !on
    }

    /// Closes the card, if there is one to be seen. Its link does not open
    /// it again before the pointer has left the link.
    pub(super) fn close_card(&mut self) -> bool {
        let Some(card) = self.preview.take_if(|p| p.shown) else {
            return false;
        };
        self.quiet = Some(card.source);
        true
    }

    /// Shows what `on`, which is under the pointer, leads to, once it has
    /// rested there: a place in the document in a card, or an address. `busy` if
    /// the pointer is doing something else on the pages. Returns the tiles
    /// the card still needs.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn preview(
        &mut self,
        sh: &mut Shared,
        chrome: &Chrome,
        lay: &Layout,
        on: Option<Source>,
        busy: bool,
        origin: Pos2,
        view: Rect,
    ) -> Vec<TileKey> {
        let ctx = &sh.ctx.clone();
        let (pointer, pressed) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.press_origin()));
        // Its scroll bars can be dragged.
        let on_card = pointer.is_some_and(|p| self.is_on_preview(p))
            || pressed.is_some_and(|p| self.is_on_preview(p));
        let busy = busy && !on_card;
        // Clear of the search bar, which the card would lie on.
        let mut view = view;
        if self.find.open {
            view.min.y = (view.min.y + FIND_ROOM).min(view.max.y);
        }
        let zooming = self
            .layout
            .as_ref()
            .is_some_and(|l| (l.zoom - lay.zoom).abs() > 1e-6);

        // What the pointer rests on. While the pages move under it, cards
        // would come and go.
        self.quiet.take_if(|q| Some(&*q) != on.as_ref());
        self.hover = match on.filter(|on| !busy && Some(on) != self.quiet.as_ref()) {
            Some(on) => {
                let same = self
                    .hover
                    .take()
                    .filter(|h| h.on == on && h.scroll == self.scroll && !zooming);
                Some(same.unwrap_or(Hover {
                    on,
                    scroll: self.scroll,
                    since: Instant::now(),
                }))
            }
            None => None,
        };

        // Whether the card stays.
        if let Some(p) = &mut self.preview {
            let stays = match &p.card {
                Some(card) if p.shown => {
                    let near = on_card || pointer.is_some_and(|at| card.is_near(at));
                    if near {
                        p.left = None;
                    }
                    let left = (!near).then(|| *p.left.get_or_insert_with(Instant::now));
                    let grace = left.map(|t| GRACE.saturating_sub(t.elapsed()));
                    if let Some(rest) = grace.filter(|t| !t.is_zero()) {
                        ctx.request_repaint_after(rest);
                    }
                    !busy
                        && !zooming
                        && card.scroll == self.scroll
                        && card.view == view
                        && card.look == self.pages_look
                        && grace.is_none_or(|t| !t.is_zero())
                }
                _ => self.hover.as_ref().is_some_and(|h| h.on == p.source),
            };
            if !stays {
                self.preview = None;
                // The link is not marked any more.
                ctx.request_repaint();
            }
        }

        if let Some(h) = &self.hover
            && self.preview.as_ref().is_none_or(|p| p.source != h.on)
        {
            let on = h.on.clone();
            let rest = DELAY.saturating_sub(h.since.elapsed());
            if rest.is_zero() {
                self.preview = None;
                self.preview_of(sh, chrome, lay, on, origin, view);
            } else {
                ctx.request_repaint_after(rest);
            }
        }
        self.card(sh, chrome, lay, origin, view)
    }

    /// Where it is on screen.
    fn on_screen(&self, lay: &Layout, source: &Source, origin: Pos2) -> Option<Rect> {
        let (page, rect) = match source {
            Source::Link((page, i)) => (*page, self.links.get(page)?.get(*i)?.rect),
            Source::Mention(page, m) => (*page, m.rect),
        };
        let page = lay.pages.get(page)?;
        let corner = origin + vec2(page.x, page.y);
        Some(Rect::from_min_max(
            corner + rect.min.to_vec2() * lay.zoom,
            corner + rect.max.to_vec2() * lay.zoom,
        ))
    }

    /// Asks what it refers to, or shows the address of a link.
    fn preview_of(
        &mut self,
        sh: &mut Shared,
        chrome: &Chrome,
        lay: &Layout,
        source: Source,
        origin: Pos2,
        view: Rect,
    ) {
        let Some(doc) = self.doc.as_ref().map(|d| d.id) else {
            return;
        };
        let id = self.next_id();
        let (what, target) = match &source {
            Source::Link((page, i)) => {
                let Some(l) = self.links.get(page).and_then(|l| l.get(*i)) else {
                    return;
                };
                let to = match &l.to {
                    LinkTo::Place(to) => *to,
                    LinkTo::Uri(uri) => {
                        if let Some(at) = self.on_screen(lay, &source, origin) {
                            show_address(sh, chrome, uri, at, view);
                        }
                        return;
                    }
                };
                // The words of the link tell what to look for.
                let Some(content) = self.pages.get(page) else {
                    return;
                };
                let (name, text) = (l.name.clone(), content.words_in(l.rect));
                (Question::Link { to, name, text }, Some(to))
            }
            Source::Mention(page, mention) => {
                let (page, mention) = (*page, mention.clone());
                (Question::Mention { page, mention }, None)
            }
        };
        self.worker.send(Request::Refer {
            doc,
            id,
            what: what.clone(),
        });
        self.preview = Some(Preview {
            id,
            source,
            what,
            target,
            found: None,
            card: None,
            shown: false,
            frames: 0,
            left: None,
            #[cfg(test)]
            offset: Vec2::ZERO,
        });
    }

    /// Shows the card, once it is known what is in it. Returns the tiles
    /// that are still to be drawn for it.
    fn card(
        &mut self,
        sh: &mut Shared,
        chrome: &Chrome,
        lay: &Layout,
        origin: Pos2,
        view: Rect,
    ) -> Vec<TileKey> {
        let ctx = &sh.ctx.clone();
        let link = self.preview.as_ref();
        let link = link.and_then(|p| self.on_screen(lay, &p.source, origin));
        let look = self.pages_look;
        let pages = (self.scroll, look);
        let (Some(link), Some(p), Some(doc)) = (link, &mut self.preview, &self.doc) else {
            self.preview = None;
            return Vec::new();
        };
        let (Some((found, since)), Some(target)) = (p.found, p.target) else {
            return Vec::new();
        };
        let Some(size) = doc.sizes.get(target.page) else {
            return Vec::new();
        };
        let paper = vec2(size.w, size.h);
        let card = p.card.get_or_insert_with(|| {
            Card::new(link, view, pages, |room| {
                Framing::new(paper, &target, found.as_ref(), lay.zoom, room)
            })
        });
        let card = card.clone();
        let mut pane = Pane {
            cache: &mut sh.cache,
            frame: sh.frame,
            doc: doc.id,
            page: target.page,
            size: *size,
            scale: card.frame.scale,
            ppp: ctx.pixels_per_point(),
            look,
            mark: found.and_then(|f| f.mark),
        };
        if !p.shown {
            // It comes with its page drawn, not blank or blurred, unless
            // that takes long.
            let visible = Rect::from_min_size(card.frame.offset.to_pos2(), card.frame.size);
            let missing = pane.missing(visible);
            let rest = DRAWN.saturating_sub(since.elapsed());
            if !missing.is_empty() && !rest.is_zero() {
                ctx.request_repaint_after(rest);
                return missing;
            }
            p.shown = true;
        }

        let area = egui::Area::new(egui::Id::unique(("link-preview", p.id)))
            .order(egui::Order::Tooltip)
            .constrain(false)
            .sense(Sense::hover())
            .fixed_pos(card.rect.min);
        // The first frame only finds out how large the card is.
        let offset = (p.frames < 2).then_some(card.frame.offset);
        p.frames = (p.frames + 1).min(2);
        let drawn = area.show(ctx, |ui| {
            draw_card(ui, chrome, card.rect, &mut pane, offset, false)
        });
        let drawn = drawn.inner;
        #[cfg(test)]
        (p.offset = drawn.offset);
        if drawn.button {
            let what = p.what.clone();
            self.pin(what, (target, found), lay.zoom, link, view);
        }
        if drawn.button || drawn.clicked {
            // The second click of two is not for the pages either.
            self.clicked = Clicked::Elsewhere;
            self.close_card();
            ctx.request_repaint();
        }
        drawn.missing
    }
}

/// What came of drawing a card.
pub(super) struct Drawn {
    /// The tiles that are still to be drawn for it.
    pub missing: Vec<TileKey>,
    /// How far the page in it is scrolled.
    pub offset: Vec2,
    /// It was clicked, or its button was.
    pub clicked: bool,
    pub button: bool,
    /// How far it was dragged.
    pub moved: Option<Vec2>,
}

/// Draws a card at `rect` with the page `pane` in it, scrolled to `offset`
/// if there is one. At its foot is a button: one to pin it, or to close it if
/// it `is_pinned`, and it can be dragged there then.
pub(super) fn draw_card(
    ui: &mut egui::Ui,
    chrome: &Chrome,
    rect: Rect,
    pane: &mut Pane,
    offset: Option<Vec2>,
    is_pinned: bool,
) -> Drawn {
    let paper_color = rgb(pane.look.paper);
    let round = |top: u8, bottom: u8| egui::CornerRadius {
        nw: top,
        ne: top,
        sw: bottom,
        se: bottom,
    };
    // It takes the presses: with a card that only senses the pointer over it,
    // those near its edge would be for the pages below.
    let sense = Sense::CLICK | Sense::DRAG;
    let (rect, response) = ui.allocate_exact_size(rect.size(), sense);
    let painter = ui.painter().clone();
    painter.add(chrome.card_shadow().as_shape(rect, 8));
    painter.rect_filled(rect, 8, paper_color);
    let (top, foot) = rect.split_top_bottom_at_y(rect.bottom() - FOOT);
    painter.rect_filled(foot, round(0, 8), chrome.bar);
    let line = Stroke::new(1.0, chrome.line);
    painter.hline(foot.x_range(), foot.top(), line);
    painter.rect_stroke(rect, 8, line, egui::StrokeKind::Inside);
    painter.text(
        foot.left_center() + vec2(10.0, 0.0),
        egui::Align2::LEFT_CENTER,
        format!("Page {}", pane.page + 1),
        egui::FontId::proportional(11.0),
        chrome.text2,
    );
    let mut moved = None;
    if is_pinned {
        let bar = ui.interact(foot, response.id.with("foot"), Sense::drag());
        if bar.dragged() {
            ui.set_cursor_icon(egui::CursorIcon::Grabbing);
            moved = Some(bar.drag_delta());
        } else if bar.hovered() {
            ui.set_cursor_icon(egui::CursorIcon::Grab);
        }
    }
    let corner = Rect::from_center_size(
        foot.right_center() - vec2(4.0 + 10.0, 0.0),
        Vec2::splat(20.0),
    );
    let (icon, tip) = match is_pinned {
        true => (Icon::Close, "Close"),
        false => (Icon::Pin, "Pin: keep this card beside the text"),
    };
    let button = IconButton::new(chrome, icon, tip).tiny();
    let button = button.show(&mut ui.new_child(egui::UiBuilder::new().max_rect(corner)));

    let window = Rect::from_min_max(top.min + Vec2::splat(PAD), top.max - vec2(PAD, 0.0));
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(window));
    color_scroll_bars(&mut ui, chrome.thumb(paper_color));
    // A card can be lower than such an area is by itself.
    let pages = egui::ScrollArea::both().auto_shrink(false).id_salt("page");
    let mut pages = pages.min_scrolled_height(0.0).min_scrolled_width(0.0);
    if let Some(offset) = offset {
        pages = pages.scroll_offset(offset);
    }
    let output = pages.show_viewport(&mut ui, |ui, visible| {
        let page = vec2(pane.size.w, pane.size.h) * pane.scale;
        let (rect, _) = ui.allocate_exact_size(page, Sense::hover());
        pane.paint(ui.painter(), rect.min, visible);
        pane.missing(visible)
    });
    Drawn {
        missing: output.inner,
        offset: output.state.clamped_offset(),
        clicked: response.clicked(),
        button: button.clicked(),
        moved,
    }
}

/// The page in a card.
pub(super) struct Pane<'a> {
    pub cache: &'a mut TileCache<egui::TextureHandle>,
    pub frame: u64,
    pub doc: u64,
    pub page: usize,
    pub size: PageSize,
    /// Logical pixels per point.
    pub scale: f32,
    /// Device pixels per logical pixel.
    pub ppp: f32,
    pub look: Look,
    /// What to mark, in points.
    pub mark: Option<Rect>,
}

impl Pane<'_> {
    /// The page with its top left corner at `corner`, and the scale of its
    /// tiles.
    fn geometry(&self, corner: Pos2) -> (u32, PageGeom) {
        let (key, scale) = device_scale(self.scale, self.ppp);
        (key, PageGeom::at(corner, self.size, scale, self.ppp))
    }

    fn tiles(&self, visible: Rect) -> impl Iterator<Item = TileKey> + use<> {
        let (scale, geo) = self.geometry(Pos2::ZERO);
        let (doc, page, dark) = (self.doc, self.page as u32, self.look.rendered_dark());
        let tiles = tiles::tiles_in(geo.w, geo.h, geo.px_rect_of(visible));
        tiles.into_iter().map(move |(tx, ty)| TileKey {
            doc,
            page,
            scale,
            tx,
            ty,
            dark,
        })
    }

    /// The tiles of the part `visible` of the page, in logical pixels, that
    /// are not there yet.
    pub fn missing(&self, visible: Rect) -> Vec<TileKey> {
        self.tiles(visible)
            .filter(|k| !self.cache.contains(k))
            .collect()
    }

    /// Draws the part `visible` of the page, whose corner is at `corner`,
    /// with the mark.
    fn paint(&mut self, painter: &egui::Painter, corner: Pos2, visible: Rect) {
        let (_, geo) = self.geometry(corner);
        let tint = rgb(self.look.tint());
        let full_uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let missing = !self.missing(visible).is_empty();
        if missing {
            // What there is of the page at other sizes, the thumbnail first.
            let dark = self.look.rendered_dark();
            let stand_in = StandIn {
                painter,
                frame: self.frame,
                geo: &geo,
                screen_view: visible.translate(corner.to_vec2()),
                tint,
            };
            let page = self.page as u32;
            stand_in.draw(self.cache, self.doc, page, self.size, |k| k.dark == dark);
        }
        let mut drawn = Vec::new();
        for key in self.tiles(visible) {
            if let Some(t) = self.cache.get(&key, self.frame) {
                let rect = geo.tile_screen_rect(key.tx, key.ty);
                painter.image(t.id(), rect, full_uv, tint);
                drawn.push((t.id(), rect));
            }
        }
        let Some(mark) = self.mark else { return };
        let mark = Rect::from_min_max(
            geo.screen.min + mark.min.to_vec2() * self.scale,
            geo.screen.min + mark.max.to_vec2() * self.scale,
        )
        .expand2(vec2(3.0, 2.0))
        .intersect(geo.screen);
        if self.look.dark || missing {
            painter.rect_filled(mark, 2.0, chrome::faded(rgb(MARK), 0.2));
        } else {
            redraw(painter, &drawn, mark, rgb(self.look.tinted(MARK)));
        }
    }
}

/// The color of the felt pen what a link refers to is marked with.
const MARK: [u8; 3] = [255, 240, 150];

/// Shows the address a link leads to, next to the link at `link`.
fn show_address(sh: &mut Shared, chrome: &Chrome, uri: &str, link: Rect, view: Rect) {
    let ctx = &sh.ctx.clone();
    let width = 320.0_f32.min(view.width() - 2.0 * EDGE);
    let shown = if platform::web_address(uri).is_some() {
        uri.to_owned()
    } else {
        let program = &sh.program;
        format!("{uri} ({program} does not open this kind of address)")
    };
    sh.cjk.ensure_for(ctx, &shown);
    let font = chrome::small();
    let mut job = egui::text::LayoutJob::simple(shown, font, chrome.text, width - 20.0);
    job.wrap.max_rows = 3;
    job.wrap.break_anywhere = true;
    let galley = ctx.fonts_mut(|f| f.layout_job(job));
    let size = galley.size() + vec2(20.0, 14.0);
    let x = (link.left() - 12.0)
        .min(view.right() - EDGE - size.x)
        .max(view.left() + EDGE);
    let (below, above) = (link.bottom() + GAP, link.top() - GAP - size.y);
    let fits = below + size.y <= view.bottom() - EDGE || above < view.top() + EDGE;
    egui::Area::new(egui::Id::unique("link-address"))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .fixed_pos(pos2(x, if fits { below } else { above }))
        .show(ctx, |ui| {
            let frame = egui::Frame::NONE
                .fill(chrome.pop())
                .stroke(Stroke::new(1.0, chrome.line))
                .corner_radius(8)
                .shadow(chrome.card_shadow());
            frame.show(ui, |ui| {
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                let at = rect.min + vec2(10.0, 7.0);
                ui.painter().galley(at, galley, chrome.text);
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: Vec2 = vec2(595.0, 842.0);

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    fn at(y: f32) -> outline::Target {
        outline::Target {
            page: 0,
            x: Some(100.0),
            y: Some(y),
        }
    }

    fn found(whole: Rect, is_picture: bool) -> refer::Found {
        refer::Found {
            whole,
            mark: Some(whole),
            is_picture,
            around: Rect::from_min_max(
                pos2(85.0, whole.top() - 14.0),
                pos2(510.0, whole.bottom() + 14.0),
            ),
        }
    }

    /// The part of the page a framing shows, in points.
    fn shown(f: &Framing) -> Rect {
        Rect::from_min_size((f.offset / f.scale).to_pos2(), f.size / f.scale)
    }

    #[test]
    fn a_card_shows_all_of_what_a_link_refers_to() {
        let room = vec2(744.0, 500.0);
        let of = |f: &refer::Found, zoom, room| Framing::new(PAGE, &at(0.0), Some(f), zoom, room);
        // A short equation has a small card, with the lines next to it.
        let equation = found(rect(200.0, 300.0, 310.0, 14.0), false);
        let f = of(&equation, 1.3, room);
        assert_eq!(f.scale, 1.3);
        assert!(shown(&f).expand(0.1).contains_rect(equation.around));
        assert!(f.size.y < 80.0, "{f:?}");
        assert!((shown(&f).center().y - equation.whole.center().y).abs() < 1.0);
        // Where there is no room for those lines, they are not cut in half.
        let f = of(&equation, 1.3, vec2(450.0, 40.0));
        assert!(shown(&f).contains_rect(equation.whole));
        assert!(!shown(&f).contains_rect(equation.around));

        // The size of the letters follows the pages, within reason.
        assert_eq!(of(&equation, 0.4, room).scale, 1.2);
        assert_eq!(of(&equation, 5.0, vec2(2000.0, 500.0)).scale, 2.0);

        // A picture is made smaller to be seen whole, but not too small.
        let picture = found(rect(100.0, 100.0, 400.0, 500.0), true);
        let f = of(&picture, 1.3, room);
        assert!((0.9..1.0).contains(&f.scale), "{f:?}");
        assert!(shown(&f).expand(0.1).contains_rect(picture.whole));
        assert_eq!(of(&picture, 1.3, vec2(744.0, 200.0)).scale, 0.6);

        // A table is not: it is shown from its caption on.
        let table = found(rect(200.0, 90.0, 200.0, 600.0), false);
        let f = of(&table, 1.3, room);
        assert_eq!(f.scale, 1.0);
        assert_eq!(f.size.y, 500.0);
        assert!((86.0..=90.0).contains(&shown(&f).top()), "{f:?}");

        // At the edge of the page, nothing beyond it is shown.
        for y in [0.0, 830.0] {
            let f = of(&found(rect(100.0, y, 300.0, 12.0), false), 1.3, room);
            let paper = Rect::from_min_size(Pos2::ZERO, PAGE).expand(0.1);
            assert!(paper.contains_rect(shown(&f)), "{f:?}");
        }
    }

    /// The lines above and below are not cut where they begin.
    #[test]
    fn a_card_shows_whole_lines() {
        let of = |f: &refer::Found, zoom, width| {
            shown(&Framing::new(
                PAGE,
                &at(0.0),
                Some(f),
                zoom,
                vec2(width, 500.0),
            ))
        };
        let of_lines = |whole: Rect| refer::Found {
            around: Rect::from_min_max(
                pos2(72.0, whole.top() - 14.0),
                pos2(540.0, whole.bottom() + 14.0),
            ),
            ..found(whole, false)
        };
        // A little smaller than the pages are, if that is what it takes.
        let table = of_lines(rect(256.0, 300.0, 100.0, 40.0));
        for zoom in [1.0, 1.3, 1.6, 2.0, 4.0] {
            let s = of(&table, zoom, 752.0);
            assert!(s.expand(0.1).contains_rect(table.around), "{zoom}: {s:?}");
        }
        // In a narrow window, as much of them as there is room for: from where
        // they begin if all of what is found is in that.
        let s = of(&table, 1.0, 404.0);
        assert!((s.left() - 62.0).abs() < 0.1, "{s:?}");
        assert!((s.width() * 1.2 - 404.0).abs() < 0.1, "{s:?}");
        assert!(s.contains_rect(table.whole), "{s:?}");
        let equation = of_lines(rect(300.0, 300.0, 240.0, 14.0));
        let s = of(&equation, 1.0, 404.0);
        assert!(s.contains_rect(equation.whole), "{s:?}");
        assert!((s.width() * 1.2 - 404.0).abs() < 0.1, "{s:?}");
    }

    #[test]
    fn a_card_without_anything_found_shows_the_place() {
        let room = vec2(744.0, 500.0);
        let f = Framing::new(PAGE, &at(400.0), None, 1.3, room);
        assert!(shown(&f).contains(pos2(100.0, 400.0)), "{f:?}");
        // What is meant may begin a little above it.
        assert!(shown(&f).contains(pos2(100.0, 375.0)), "{f:?}");
        // Also at the foot of a page, and on one that is very small.
        let f = Framing::new(PAGE, &at(841.0), None, 1.3, room);
        assert!(shown(&f).contains(pos2(100.0, 841.0)), "{f:?}");
        // A slide is shown whole.
        let slide = vec2(362.8, 272.1);
        let f = Framing::new(slide, &at(200.0), None, 1.3, room);
        let whole = Rect::from_min_size(Pos2::ZERO, slide);
        assert!(shown(&f).expand(0.1).contains_rect(whole), "{f:?}");
        let f = Framing::new(vec2(20.0, 10.0), &at(400.0), None, 1.3, room);
        assert!(
            f.size.x <= 40.0 && f.size.y <= 20.0 && f.size.x > 0.0,
            "{f:?}"
        );
    }

    #[test]
    fn a_card_is_in_the_window_and_off_its_link() {
        let picture = found(rect(100.0, 100.0, 400.0, 300.0), true);
        let look = crate::paper::Paper::White.look([0; 3]);
        for view in [
            rect(0.0, 40.0, 1000.0, 900.0),
            rect(0.0, 40.0, 420.0, 380.0),
            rect(200.0, 40.0, 2000.0, 300.0),
        ] {
            for i in 0..=10 {
                for j in 0..=10 {
                    let k = vec2(i as f32, j as f32) / 10.0;
                    let corner = view.min + (view.size() - vec2(30.0, 12.0)) * k;
                    let link = Rect::from_min_size(corner, vec2(30.0, 12.0));
                    let card = Card::new(link, view, (Vec2::ZERO, look), |room| {
                        Framing::new(PAGE, &at(0.0), Some(&picture), 1.3, room)
                    });
                    assert!(view.contains_rect(card.rect), "{link:?}: {card:?}");
                    assert!(!card.rect.intersects(link), "{link:?}: {card:?}");
                    // The pointer finds its way into it.
                    let way = card.rect.center() - link.center();
                    for t in 0..=20 {
                        let p = link.center() + way * (t as f32 / 20.0);
                        let is_beside = !card.rect.x_range().contains(p.x) && !link.contains(p);
                        assert!(card.is_near(p) || is_beside, "{p:?}: {card:?}");
                    }
                    assert!(!card.is_near(card.rect.expand(10.0).max));
                }
            }
        }
    }
}
