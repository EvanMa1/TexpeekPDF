//! Cards that were pinned: they stay beside the text while it is read on.
//! They can be moved about, go with their tab, and show what they are about
//! in each new version of the PDF.

use super::preview::{EDGE, FOOT, Framing, GAP, PAD, Pane, WIDEST, draw_card};
use super::*;
use crate::render::Question;

/// How much of the view a card takes when it is pinned, at most.
const SHARE: Vec2 = vec2(0.62, 0.5);
/// Clear of the scroll bar of the pages.
const RIGHT: f32 = 16.0;
/// How wide the search bar is, with what is right of it.
const FIND_WIDTH: f32 = 330.0;

/// A place in a version of the document, and what is there.
#[derive(Clone, Debug)]
struct Shown {
    doc: u64,
    page: usize,
    size: PageSize,
    found: Option<refer::Found>,
    frame: Framing,
    /// How far the page is scrolled in the card.
    offset: Vec2,
}

impl Shown {
    /// Whether it is where the card first showed it.
    fn is_at_start(&self) -> bool {
        (self.offset - self.frame.offset).length() < 1.0
    }

    /// The corner of what was found, in logical pixels.
    fn corner(&self) -> Option<Vec2> {
        let found = self.found.as_ref()?;
        Some(found.whole.min.to_vec2() * self.frame.scale)
    }
}

/// A card that is pinned.
pub struct Pin {
    id: u64,
    /// What it is about, to find it again.
    what: Question,
    shown: Shown,
    /// The place in a newer version, to be shown once that is drawn, and
    /// the request for it.
    next: Option<Shown>,
    asked: Option<u64>,
    /// How the pages in it are drawn.
    look: Look,
    /// The zoom of the pages when it was pinned, and the room it had.
    zoom: f32,
    room: Vec2,
    /// From the upper right corner of the view to its own: to the left, and
    /// down.
    at: Vec2,
    /// Where it was last drawn on screen.
    rect: Option<Rect>,
    /// How many frames it was drawn in, with the page scrolled to where it
    /// is to be.
    frames: u8,
}

/// A place asked for, found on page `page` in `doc`.
fn frame_of(
    doc: &Doc,
    to: outline::Target,
    found: Option<refer::Found>,
    pin: (f32, Vec2),
) -> Option<Shown> {
    let size = *doc.sizes.get(to.page)?;
    // What was found by itself, without the lines around it: there is not
    // much room beside the text.
    let alone = found.map(|f| refer::Found {
        around: f.whole.expand2(vec2(0.0, 5.0)),
        ..f
    });
    let (zoom, room) = pin;
    let frame = Framing::new(vec2(size.w, size.h), &to, alone.as_ref(), zoom, room);
    Some(Shown {
        doc: doc.id,
        page: to.page,
        size,
        found,
        frame,
        offset: frame.offset,
    })
}

impl Pin {
    /// The size of the card, border and all.
    fn size(shown: &Shown) -> Vec2 {
        shown.frame.size + vec2(2.0 * PAD, PAD + FOOT)
    }

    /// Whether it is below the search bar, if there is one in `view`.
    fn is_below_find(&self, view: Rect) -> bool {
        self.at.x < FIND_WIDTH.min(view.width())
    }

    /// Where it is in `view`, `down` below where it was put.
    fn place(&self, view: Rect, down: f32) -> Rect {
        let size = Pin::size(&self.shown).min(view.size() - Vec2::splat(4.0));
        let size = size.max(vec2(40.0, FOOT + PAD));
        let right = (view.right() - self.at.x).min(view.right() - 2.0);
        let left = (right - size.x).max(view.left() + 2.0);
        let lowest = view.bottom() - 2.0 - size.y;
        let top = (view.top() + self.at.y + down)
            .min(lowest)
            .max(view.top() + 2.0);
        Rect::from_min_size(pos2(left, top), size)
    }

    pub fn is_on(&self, p: Pos2) -> bool {
        self.rect.is_some_and(|r| r.contains(p))
    }

    fn docs(&self) -> impl Iterator<Item = u64> {
        let next = self.next.as_ref().map(|n| n.doc);
        std::iter::once(self.shown.doc).chain(next)
    }

    #[cfg(test)]
    pub fn on_screen(&self) -> Option<Rect> {
        self.rect
    }

    /// The version and the page it shows, and how far that is scrolled.
    #[cfg(test)]
    pub fn shows(&self) -> (u64, usize, Vec2) {
        (self.shown.doc, self.shown.page, self.shown.offset)
    }

    #[cfg(test)]
    pub fn is_dark(&self) -> bool {
        self.look.dark
    }
}

/// Where a card of size `size` is put in `view`, whose others are `taken`:
/// at the right if there is room, else at the left, and not over `link`.
fn free_place(size: Vec2, view: Rect, taken: &[Rect], link: Rect) -> Pos2 {
    let right = view.right() - RIGHT - size.x;
    let left = (view.left() + EDGE).min(right);
    let is_free = |r: &Rect| {
        view.contains_rect(*r)
            && !r.intersects(link.expand(4.0))
            && !taken.iter().any(|t| t.intersects(*r))
    };
    for x in [right, left] {
        // From the top on, then below each of the others, then at the bottom.
        let below = taken.iter().map(|t| t.bottom() + GAP);
        let mut tops: Vec<f32> = below.collect();
        tops.sort_by(f32::total_cmp);
        tops.insert(0, view.top() + EDGE);
        tops.push(view.bottom() - EDGE - size.y);
        let places = tops
            .into_iter()
            .map(|y| Rect::from_min_size(pos2(x, y), size));
        if let Some(place) = places.into_iter().find(is_free) {
            return place.min;
        }
    }
    // Over the others, each a little further down.
    let down = GAP * 4.0 * taken.len() as f32;
    pos2(right, view.top() + EDGE + down)
}

impl Tab {
    /// The numbers of the versions of the document that pinned cards show.
    pub(super) fn docs_of_pins(&self) -> impl Iterator<Item = u64> {
        self.pins.iter().flat_map(Pin::docs)
    }

    /// Lets go of the tiles of versions of the document, but for those that
    /// are still shown on a pinned card.
    pub(super) fn forget_docs(&self, sh: &mut Shared, gone: &[u64]) {
        let is_shown = |doc: &u64| self.docs_of_pins().any(|d| d == *doc);
        let gone: Vec<u64> = gone.iter().copied().filter(|d| !is_shown(d)).collect();
        sh.cache.forget_docs(&gone);
    }

    /// Pins a card with what `what` refers to, which is `found` at `to`.
    /// `link` is what it is about on screen, and `view` where it can be.
    pub(super) fn pin(
        &mut self,
        what: Question,
        (to, found): (outline::Target, Option<refer::Found>),
        zoom: f32,
        link: Rect,
        view: Rect,
    ) {
        let around = vec2(2.0 * PAD, PAD + FOOT);
        let room = (view.size() * SHARE - around).min(vec2(WIDEST, f32::MAX));
        let room = room.max(vec2(60.0, 40.0));
        let Some(doc) = &self.doc else { return };
        let Some(shown) = frame_of(doc, to, found, (zoom, room)) else {
            return;
        };
        // Not the same twice.
        self.pins.retain(|p| p.what != what);
        let taken: Vec<Rect> = self.pins.iter().filter_map(|p| p.rect).collect();
        let place = free_place(Pin::size(&shown), view, &taken, link);
        let right = place.x + Pin::size(&shown).x;
        let id = self.next_id();
        self.pins.push(Pin {
            id,
            what,
            shown,
            next: None,
            asked: None,
            look: self.pages_look,
            zoom,
            room,
            at: vec2(self.view.right() - right, place.y - self.view.top()),
            rect: None,
            frames: 0,
        });
    }

    /// There is a new version of the document: asks where what the pinned
    /// cards are about is in it.
    pub(super) fn find_pins_again(&mut self) {
        let Some(doc) = self.doc.as_ref().map(|d| d.id) else {
            return;
        };
        for pin in &mut self.pins {
            self.next_id += 1;
            let (id, what) = (self.next_id, pin.what.clone());
            pin.next = None;
            pin.asked = Some(id);
            self.worker.send(Request::ReferAgain { doc, id, what });
        }
    }

    /// The answer to that. A card about something that is gone is closed.
    pub(super) fn found_again(
        &mut self,
        sh: &mut Shared,
        id: u64,
        to: Option<outline::Target>,
        found: Option<refer::Found>,
    ) {
        let Some(i) = self.pins.iter().position(|p| p.asked == Some(id)) else {
            return;
        };
        let pin = &mut self.pins[i];
        pin.asked = None;
        let doc = self.doc.as_ref();
        let next = to.and_then(|to| frame_of(doc?, to, found, (pin.zoom, pin.room)));
        let Some(mut next) = next else {
            let pin = self.pins.remove(i);
            self.forget_unused(sh, pin.docs());
            return;
        };
        if !pin.shown.is_at_start() {
            // It was scrolled on from there, and stays so.
            next.frame.size = pin.shown.frame.size;
            if let (Some(before), Some(after)) = (pin.shown.corner(), next.corner()) {
                next.offset = pin.shown.offset + after - before;
            }
        }
        pin.next = Some(next);
    }

    /// Lets go of those of `docs` that nothing in the tab shows any more.
    fn forget_unused(&self, sh: &mut Shared, docs: impl Iterator<Item = u64>) {
        let gone: Vec<u64> = docs
            .filter(|d| !self.docs().any(|used| used == *d))
            .collect();
        sh.cache.forget_docs(&gone);
    }

    /// The cards are drawn anew: in another window, or after another tab.
    pub(super) fn show_pins_anew(&mut self) {
        for pin in &mut self.pins {
            (pin.frames, pin.rect) = (0, None);
            pin.look = self.pages_look;
        }
    }

    /// Shows the pinned cards. Returns the tiles that are still to be drawn
    /// for them.
    pub(super) fn show_pins(
        &mut self,
        sh: &mut Shared,
        chrome: &Chrome,
        view: Rect,
    ) -> Vec<TileKey> {
        let mut pins = std::mem::take(&mut self.pins);
        // Those below the search bar make way for it together.
        let below = pins.iter().filter(|p| p.is_below_find(view));
        let highest = below.map(|p| p.at.y).fold(f32::MAX, f32::min);
        let down = match self.find.open {
            true => (FIND_ROOM - highest).max(0.0),
            false => 0.0,
        };
        let (mut want, mut gone) = (Vec::new(), Vec::new());
        pins.retain_mut(|pin| {
            let before = pin.shown.doc;
            let down = if pin.is_below_find(view) { down } else { 0.0 };
            let stays = self.show_pin(sh, chrome, view, down, pin, &mut want);
            if !stays {
                gone.extend(pin.docs());
            }
            if pin.shown.doc != before {
                gone.push(before);
            }
            stays
        });
        self.pins = pins;
        self.forget_unused(sh, gone.into_iter());
        want
    }

    /// Shows one, and adds to `want` the tiles it still needs. Returns
    /// whether it stays.
    fn show_pin(
        &self,
        sh: &mut Shared,
        chrome: &Chrome,
        view: Rect,
        down: f32,
        pin: &mut Pin,
        want: &mut Vec<TileKey>,
    ) -> bool {
        let ctx = &sh.ctx.clone();
        let ppp = ctx.pixels_per_point();
        let current = self.doc.as_ref().map(|d| d.id);
        fn pane<'a>(sh: &'a mut Shared, shown: &Shown, look: Look, ppp: f32) -> Pane<'a> {
            Pane {
                cache: &mut sh.cache,
                frame: sh.frame,
                doc: shown.doc,
                page: shown.page,
                size: shown.size,
                scale: shown.frame.scale,
                ppp,
                look,
                mark: shown.found.and_then(|f| f.mark),
            }
        }
        // What is still to be drawn of the part of the page in the card.
        let missing = |sh: &mut Shared, shown: &Shown, look: Look| -> Vec<TileKey> {
            let visible = Rect::from_min_size(shown.offset.to_pos2(), shown.frame.size);
            let missing = pane(sh, shown, look, ppp).missing(visible);
            missing
                .into_iter()
                .filter(|k| !self.broken.contains(k))
                .collect()
        };
        // A new version, or another color: what was shown stays until that
        // is drawn, if all of it is there.
        if pin.next.is_some() || pin.look != self.pages_look {
            let next = pin.next.as_ref().unwrap_or(&pin.shown);
            let wanted = missing(sh, next, self.pages_look);
            if wanted.is_empty() || !missing(sh, &pin.shown, pin.look).is_empty() {
                if let Some(next) = pin.next.take() {
                    pin.shown = next;
                    pin.frames = 0;
                }
                pin.look = self.pages_look;
            } else if Some(next.doc) == current {
                want.extend(wanted);
            }
        }

        let place = pin.place(view, down);
        pin.rect = Some(place);
        let area = egui::Area::new(egui::Id::unique(("pinned-card", self.id, pin.id)))
            .order(egui::Order::Middle)
            .constrain(false)
            .sense(Sense::hover())
            .fixed_pos(place.min);
        // The first frame only finds out how large the card is.
        let offset = (pin.frames < 2).then_some(pin.shown.offset);
        pin.frames = (pin.frames + 1).min(2);
        let words = sh.words;
        let mut pane = pane(sh, &pin.shown, pin.look, ppp);
        let drawn = area.show(ctx, |ui| {
            draw_card(ui, chrome, words, place, &mut pane, offset, true)
        });
        let drawn = drawn.inner;
        if offset.is_none() {
            pin.shown.offset = drawn.offset;
        }
        if Some(pin.shown.doc) == current {
            want.extend(drawn.missing);
        }
        if let Some(by) = drawn.moved {
            // From where it is seen, which can be less far out than it was
            // put, in a smaller window.
            let place = place.translate(by);
            let left = view.left() + 2.0 - place.left();
            let place = place.translate(vec2(left.max(0.0), 0.0));
            let at = vec2(
                view.right() - place.right(),
                place.top() - down - view.top(),
            );
            pin.at = at.max(vec2(2.0, 2.0 - down));
            ctx.request_repaint();
        }
        !drawn.button
    }
}
