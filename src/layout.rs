//! Page layout math, kept free of GUI and PDF types so it can be unit-tested.
//!
//! Coordinates:
//! - Page sizes are in PDF points (1/72 inch).
//! - Layout positions are in egui logical pixels ("points" in egui terms),
//!   measured from the top-left corner of the scrollable content.
//! - `zoom` is logical pixels per PDF point. 100% zoom is 96/72 px per pt,
//!   so a page is shown at its physical size on a 96 DPI screen.

use std::ops::Range;

/// Space between consecutive pages, in logical pixels.
pub const PAGE_GAP: f32 = 10.0;
/// Space around the column of pages, in logical pixels.
pub const MARGIN: f32 = 10.0;

/// How far down the view the part being read is taken to be.
pub const READING_LINE: f32 = 0.3;

/// Logical pixels per point at 100% zoom.
pub const ZOOM_100: f32 = 96.0 / 72.0;
pub const MIN_ZOOM: f32 = ZOOM_100 * 0.10;
pub const MAX_ZOOM: f32 = ZOOM_100 * 16.0;

/// Zoom levels (in percent) used by the zoom-in / zoom-out commands.
pub const ZOOM_STEPS_PERCENT: &[f32] = &[
    10.0, 25.0, 33.0, 50.0, 67.0, 75.0, 100.0, 125.0, 150.0, 200.0, 300.0, 400.0, 600.0, 800.0,
    1200.0, 1600.0,
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageSize {
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl PageRect {
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
}

/// A position inside the document that does not depend on zoom: a page and
/// an offset from that page's top-left corner, in PDF points. It may lie
/// outside the page (in the gap or margin next to it).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub page: usize,
    pub x_pt: f32,
    pub y_pt: f32,
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub zoom: f32,
    pub pages: Vec<PageRect>,
    pub content_w: f32,
    pub content_h: f32,
}

pub fn clamp_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() {
        zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    } else {
        ZOOM_100
    }
}

pub fn zoom_to_percent(zoom: f32) -> f32 {
    zoom / ZOOM_100 * 100.0
}

pub fn percent_to_zoom(percent: f32) -> f32 {
    percent / 100.0 * ZOOM_100
}

/// The zoom at which the widest page fills `viewport_w`.
pub fn fit_width_zoom(sizes: &[PageSize], viewport_w: f32) -> f32 {
    let max_w = sizes.iter().map(|s| s.w).fold(0.0_f32, f32::max);
    if max_w <= 0.0 {
        return ZOOM_100;
    }
    clamp_zoom((viewport_w - 2.0 * MARGIN) / max_w)
}

/// The next zoom step above (`dir > 0`) or below (`dir < 0`) `zoom`.
pub fn step_zoom(zoom: f32, dir: i32) -> f32 {
    let cur = zoom_to_percent(zoom);
    // Tolerate rounding so that 100% steps to 125%, not back to 100%.
    let eps = 0.5;
    let next = if dir > 0 {
        ZOOM_STEPS_PERCENT.iter().copied().find(|&p| p > cur + eps)
    } else {
        ZOOM_STEPS_PERCENT
            .iter()
            .rev()
            .copied()
            .find(|&p| p < cur - eps)
    };
    match next {
        Some(p) => clamp_zoom(percent_to_zoom(p)),
        None => zoom,
    }
}

impl Layout {
    /// Lays pages out in one vertical column, each centered horizontally.
    /// The content is at least `viewport_w` wide so narrow pages stay centered.
    pub fn new(sizes: &[PageSize], zoom: f32, viewport_w: f32) -> Layout {
        let zoom = clamp_zoom(zoom);
        let max_w = sizes.iter().map(|s| s.w * zoom).fold(0.0_f32, f32::max);
        let content_w = (max_w + 2.0 * MARGIN).max(viewport_w.max(0.0));
        let mut pages = Vec::with_capacity(sizes.len());
        let mut y = MARGIN;
        for s in sizes {
            let w = s.w * zoom;
            let h = s.h * zoom;
            let x = ((content_w - w) / 2.0).max(MARGIN);
            pages.push(PageRect { x, y, w, h });
            y += h + PAGE_GAP;
        }
        let content_h = if pages.is_empty() {
            0.0
        } else {
            y - PAGE_GAP + MARGIN
        };
        Layout {
            zoom,
            pages,
            content_w,
            content_h,
        }
    }

    /// Indices of pages that intersect the vertical span `[top, bottom)`.
    pub fn visible_range(&self, top: f32, bottom: f32) -> Range<usize> {
        // Pages are sorted by y, so binary search for the first page whose
        // bottom is below `top` and the first page whose top is at or below `bottom`.
        let start = self.pages.partition_point(|p| p.bottom() <= top);
        let end = self.pages.partition_point(|p| p.y < bottom);
        start..end.max(start)
    }

    /// The page at vertical position `y`; in a gap or margin, the nearest page.
    pub fn page_at_y(&self, y: f32) -> usize {
        if self.pages.is_empty() {
            return 0;
        }
        // First page whose bottom (plus half the gap) is below y.
        let i = self
            .pages
            .partition_point(|p| p.bottom() + PAGE_GAP / 2.0 <= y);
        i.min(self.pages.len() - 1)
    }

    pub fn anchor_at(&self, x: f32, y: f32) -> Option<Anchor> {
        if self.pages.is_empty() {
            return None;
        }
        let page = self.page_at_y(y);
        let r = self.pages[page];
        Some(Anchor {
            page,
            x_pt: (x - r.x) / self.zoom,
            y_pt: (y - r.y) / self.zoom,
        })
    }

    /// Where `a` is in this layout. Returns None if its page does not exist.
    pub fn pos_of(&self, a: Anchor) -> Option<(f32, f32)> {
        let r = self.pages.get(a.page)?;
        Some((r.x + a.x_pt * self.zoom, r.y + a.y_pt * self.zoom))
    }

    /// The vertical position being read, in a view `viewport_h` high that
    /// is scrolled to `scroll_y`: [`READING_LINE`] of the way down it. Near
    /// the end of the document, where the view cannot scroll further, the
    /// line moves down the view instead and is at its bottom at the very
    /// end. So every place in the document is passed on the way to the end,
    /// the last page and its last heading too, however short they are.
    pub fn reading_y(&self, scroll_y: f32, viewport_h: f32) -> f32 {
        let line = viewport_h * READING_LINE;
        let max_y = self.content_h - viewport_h;
        // The stretch of scrolling over which the line moves down.
        let sweep = (viewport_h - line).min(max_y);
        let left = max_y - scroll_y;
        if sweep > 0.0 && left < sweep {
            let done = 1.0 - left.max(0.0) / sweep;
            scroll_y + line + (viewport_h - line) * done
        } else {
            scroll_y + line
        }
    }

    /// The scroll offset that shows `page` at the top of the viewport.
    pub fn page_scroll_y(&self, page: usize) -> f32 {
        match self.pages.get(page) {
            Some(r) => (r.y - MARGIN).max(0.0),
            None => 0.0,
        }
    }

    /// Clamps a scroll offset to what the scroll area allows.
    pub fn clamp_scroll(&self, x: f32, y: f32, viewport_w: f32, viewport_h: f32) -> (f32, f32) {
        let max_x = (self.content_w - viewport_w).max(0.0);
        let max_y = (self.content_h - viewport_h).max(0.0);
        (x.clamp(0.0, max_x), y.clamp(0.0, max_y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letter() -> PageSize {
        PageSize { w: 612.0, h: 792.0 }
    }

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn empty_document() {
        let l = Layout::new(&[], ZOOM_100, 800.0);
        assert!(l.pages.is_empty());
        assert_eq!(l.content_h, 0.0);
        assert_eq!(l.visible_range(0.0, 1000.0), 0..0);
        assert_eq!(l.anchor_at(10.0, 10.0), None);
        assert_eq!(l.page_scroll_y(3), 0.0);
    }

    #[test]
    fn pages_are_stacked_and_centered() {
        let sizes = vec![letter(); 3];
        let l = Layout::new(&sizes, 1.0, 1000.0);
        assert_eq!(l.content_w, 1000.0);
        assert!(approx(l.pages[0].x, (1000.0 - 612.0) / 2.0));
        assert!(approx(l.pages[0].y, MARGIN));
        assert!(approx(l.pages[1].y, MARGIN + 792.0 + PAGE_GAP));
        assert!(approx(
            l.content_h,
            MARGIN + 3.0 * 792.0 + 2.0 * PAGE_GAP + MARGIN
        ));
    }

    #[test]
    fn wide_page_makes_content_wider_than_viewport() {
        let sizes = vec![
            letter(),
            PageSize {
                w: 1224.0,
                h: 792.0,
            },
        ];
        let l = Layout::new(&sizes, 1.0, 500.0);
        assert!(approx(l.content_w, 1224.0 + 2.0 * MARGIN));
        assert!(approx(l.pages[1].x, MARGIN));
        assert!(approx(l.pages[0].x, (l.content_w - 612.0) / 2.0));
    }

    #[test]
    fn visible_range_includes_partially_visible_pages() {
        let sizes = vec![letter(); 10];
        let l = Layout::new(&sizes, 1.0, 800.0);
        let p2 = l.pages[2];
        // A span ending exactly at page 2's top does not include it.
        assert_eq!(l.visible_range(0.0, p2.y), 0..2);
        // One pixel into page 2 does.
        assert_eq!(l.visible_range(0.0, p2.y + 1.0), 0..3);
        // A span inside the gap between page 2 and 3 shows nothing.
        assert_eq!(l.visible_range(p2.bottom() + 1.0, p2.bottom() + 2.0), 3..3);
        // A span past the end.
        assert_eq!(
            l.visible_range(l.content_h + 10.0, l.content_h + 20.0),
            10..10
        );
    }

    #[test]
    fn page_at_y_picks_nearest_page_in_gaps() {
        let sizes = vec![letter(); 3];
        let l = Layout::new(&sizes, 1.0, 800.0);
        assert_eq!(l.page_at_y(-100.0), 0);
        assert_eq!(l.page_at_y(l.pages[1].y + 5.0), 1);
        // Upper half of the gap belongs to the page above, lower half to the page below.
        assert_eq!(l.page_at_y(l.pages[0].bottom() + 1.0), 0);
        assert_eq!(l.page_at_y(l.pages[1].y - 1.0), 1);
        assert_eq!(l.page_at_y(1e9), 2);
    }

    #[test]
    fn anchor_round_trips_across_zoom() {
        let sizes = vec![letter(); 5];
        let a = Layout::new(&sizes, 1.0, 900.0);
        let b = Layout::new(&sizes, 2.5, 900.0);
        let (x, y) = (a.pages[3].x + 100.0, a.pages[3].y + 250.0);
        let anchor = a.anchor_at(x, y).unwrap();
        assert_eq!(anchor.page, 3);
        assert!(approx(anchor.x_pt, 100.0));
        assert!(approx(anchor.y_pt, 250.0));
        let (bx, by) = b.pos_of(anchor).unwrap();
        assert!(approx(bx, b.pages[3].x + 250.0));
        assert!(approx(by, b.pages[3].y + 625.0));
        // And back again.
        let (ax, ay) = a.pos_of(b.anchor_at(bx, by).unwrap()).unwrap();
        assert!(approx(ax, x) && approx(ay, y));
    }

    #[test]
    fn fit_width_fills_viewport() {
        let sizes = vec![letter(), PageSize { w: 300.0, h: 400.0 }];
        let z = fit_width_zoom(&sizes, 632.0);
        assert!(approx(z, (632.0 - 2.0 * MARGIN) / 612.0));
        let l = Layout::new(&sizes, z, 632.0);
        assert!(approx(l.content_w, 632.0));
        assert!(approx(l.pages[0].x, MARGIN));
        // Degenerate inputs stay in range.
        assert_eq!(fit_width_zoom(&[], 500.0), ZOOM_100);
        assert_eq!(fit_width_zoom(&sizes, 0.0), MIN_ZOOM);
    }

    #[test]
    fn zoom_steps() {
        let z100 = percent_to_zoom(100.0);
        assert!(approx(zoom_to_percent(step_zoom(z100, 1)), 125.0));
        assert!(approx(zoom_to_percent(step_zoom(z100, -1)), 75.0));
        // Between steps goes to the neighbouring step.
        assert!(approx(
            zoom_to_percent(step_zoom(percent_to_zoom(110.0), 1)),
            125.0
        ));
        assert!(approx(
            zoom_to_percent(step_zoom(percent_to_zoom(110.0), -1)),
            100.0
        ));
        // Stops at the ends.
        assert!(approx(step_zoom(MAX_ZOOM, 1), MAX_ZOOM));
        assert!(approx(step_zoom(MIN_ZOOM, -1), MIN_ZOOM));
        assert_eq!(clamp_zoom(f32::NAN), ZOOM_100);
    }

    #[test]
    fn scroll_clamping() {
        let sizes = vec![letter(); 2];
        let l = Layout::new(&sizes, 1.0, 800.0);
        assert_eq!(l.clamp_scroll(-5.0, -5.0, 800.0, 600.0), (0.0, 0.0));
        let (_, y) = l.clamp_scroll(0.0, 1e9, 800.0, 600.0);
        assert!(approx(y, l.content_h - 600.0));
        assert_eq!(l.page_scroll_y(0), 0.0);
        assert!(approx(l.page_scroll_y(1), l.pages[1].y - MARGIN));
    }

    #[test]
    fn the_reading_line_reaches_the_end_of_the_document() {
        // Five pages, the last one short: scrolled to the end, it never
        // reaches the line 30% down the view.
        let mut sizes = vec![letter(); 4];
        sizes.push(PageSize { w: 612.0, h: 100.0 });
        let l = Layout::new(&sizes, 1.0, 800.0);
        let view = 600.0;
        let max_y = l.content_h - view;
        // Far from the end: 30% down the view.
        assert!(approx(l.reading_y(0.0, view), 180.0));
        assert!(approx(l.reading_y(500.0, view), 680.0));
        assert_eq!(l.page_at_y(l.reading_y(max_y - 421.0, view)), 3);
        // At the end: the bottom of the document, on the last page.
        assert!(approx(l.reading_y(max_y, view), l.content_h));
        assert_eq!(l.page_at_y(l.reading_y(max_y, view)), 4);
        // On the way there it only moves down, without a jump.
        let mut last = l.reading_y(max_y - 500.0, view);
        for i in 0..=500 {
            let y = l.reading_y(max_y - 500.0 + i as f32, view);
            assert!(y >= last && y - last < 3.5, "{last} then {y}");
            last = y;
        }
        // A document hardly longer than the view: the line still starts 30%
        // down and ends at the bottom.
        let short = Layout::new(&[letter()], 1.0, 800.0);
        let view = short.content_h - 50.0;
        assert!(approx(short.reading_y(0.0, view), view * READING_LINE));
        assert!(approx(short.reading_y(50.0, view), short.content_h));
        // One that fits in the view does not scroll.
        let view = short.content_h + 100.0;
        assert!(approx(short.reading_y(0.0, view), view * READING_LINE));
    }
}
