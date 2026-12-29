//! What a link inside the document refers to: the equation, the figure with
//! its caption, the entry of the bibliography at the place the link leads
//! to. A link itself only says the place, often just the caption or the top
//! left corner; what belongs to it is worked out from what is on the page.
//!
//! Kept free of PDF and widget types, so that it can be tested directly.
//! All positions are in points from the top left corner of the page.

use egui::{Pos2, Rect, Vec2, pos2};

use crate::text::{Line, after_label, is_cjk};

/// How far below the place of a link the text it means may begin.
const REACH: f32 = 24.0;
/// The largest gap inside of a figure or a table, and between it and its
/// caption: to a line of text, and to something drawn.
const TEXT_GAP: f32 = 16.0;
const DRAWN_GAP: f32 = 30.0;
/// The largest gap between the lines of one equation.
const ROW_GAP: f32 = 14.0;
/// How far a line can be set in from where another one of its column begins,
/// or be out of it.
const INDENT: f32 = 60.0;
/// What of the height of a page is neither its head nor its foot.
const MAIN_PART: std::ops::Range<f32> = 0.07..0.93;
/// How much of the text after a heading is shown with it.
const AFTER_HEADING: f32 = 90.0;

/// What is on a page.
pub struct Scene<'a> {
    pub size: Vec2,
    pub lines: &'a [Line],
    /// The boxes of the pictures and of the shapes drawn.
    pub drawn: &'a [Rect],
}

/// What a link refers to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    /// All of it: a figure with its caption.
    pub whole: Rect,
    /// The part to mark: the equation, the caption, the entry. None if it
    /// was not found, and this is only what is at the place.
    pub mark: Option<Rect>,
    /// Whether it is a figure: a picture can be made smaller, where a table
    /// has to be read.
    pub is_picture: bool,
    /// All of it with the text around it, and in the middle of it: with the
    /// line above and the line below, and as wide as the column. That of a
    /// figure or a table on one side of the column is only as wide as the
    /// lines above and below it need to be shown from where they begin.
    pub around: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Equation,
    /// Its caption is below, as a rule.
    Figure,
    /// Its caption is above, as a rule.
    Table,
    Entry,
    Heading,
    /// The top of a page: nothing on it in particular.
    Page,
    Other,
}

/// What the name of a place says about what is there. LaTeX names places
/// after its counters, `equation.2.1` or `cite.knuth`; publishers have
/// names of their own, such as `fig3`.
fn kind_of(name: &str) -> Kind {
    let word: String = name
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| word.starts_with(p));
    match word.as_str() {
        "page" | "doc" => Kind::Page,
        // The slides that the table of contents of a talk leads to.
        "navigation" => Kind::Page,
        // Equations with a tag of their own.
        "ams" => Kind::Equation,
        "cr" | "ref" => Kind::Entry,
        _ if starts(&["eq", "subequation"]) => Kind::Equation,
        _ if starts(&["fig", "subfig", "wrapfig"]) => Kind::Figure,
        _ if starts(&["tab", "tbl", "longtable", "alg", "lst", "listing"]) => Kind::Table,
        _ if starts(&["cite", "bib"]) => Kind::Entry,
        _ if starts(&["part", "chap", "sec", "subsec", "subsub", "app"]) => Kind::Heading,
        _ => Kind::Other,
    }
}

/// Finds what the link to (`x`, `y`) refers to; `name` is the name of the
/// place, if it has one, and `text` are the words of the link. None if there
/// is nothing in particular.
pub fn find(page: &Scene, x: Option<f32>, y: Option<f32>, name: &str, text: &str) -> Option<Found> {
    let y = y?;
    let mut kind = kind_of(name);
    // Nor do places say much that are only a height on a page: with some old
    // files they are far from what they are for.
    if kind == Kind::Page || (x.is_none() && name.is_empty()) {
        return None;
    }
    // The box of a line is as high as the highest of its fonts, which can
    // reach over the lines next to it: here it is as high as its letters.
    let lines: Vec<Line> = page.lines.iter().map(level_off).collect();
    let view = View::new(page, &lines, x, kind == Kind::Entry);
    let at = pos2(x.unwrap_or(view.left), y);
    let seed = view.line_at(at);
    // A label can have any name.
    let by_label = !name.is_empty() && !name.contains('.');
    if kind == Kind::Other
        && by_label
        && let Some((_, first, away)) = view.caption_above(at)
        && away < 1.1 * lines[first].rect.height()
    {
        kind = caption_kind(&lines[first]).unwrap_or(kind);
    }
    let number = number_in(text);
    let number = number.as_deref();
    let marked = |r: Rect| Found {
        whole: r,
        mark: Some(r),
        is_picture: false,
        around: r,
    };
    let found = match kind {
        Kind::Equation => {
            // LaTeX's own places are above the row they are for; those of a
            // label, in beamer, are at its foot.
            let word = name.split('.').next().unwrap_or("");
            let above = name.contains('.') && word.chars().all(|c| c.is_ascii_alphabetic());
            let wide = view.with_number_beyond(at, above);
            let view = wide.as_ref().unwrap_or(&view);
            view.equation(at, above).map(marked)
        }
        Kind::Entry => view.entry(at).map(marked),
        Kind::Figure | Kind::Table => view.float(at, kind, by_label, number),
        Kind::Heading => match seed {
            Some(i) => view.heading(i),
            None => view.chapter(at),
        },
        // The name says nothing: what is there may.
        _ if seed.is_none() || view.picture_at(at) => {
            let found = view.float(at, Kind::Figure, false, number);
            found.filter(|f| f.mark != Some(f.whole))
        }
        _ => seed.and_then(|i| {
            let line = &lines[i];
            if let Some(kind) = caption_kind(line) {
                view.float(at, kind, false, number)
            } else if starts_with_label(line) && line.rect.left() <= view.left + 12.0 {
                view.entry(at).map(marked)
            } else if !view.is_body[i] && view.number_near(at, false).is_some() {
                view.equation(at, false).map(marked)
            } else {
                let block = view.block(i);
                Some(if is_statement(name) {
                    view.statement(i, block)
                } else {
                    marked(block)
                })
            }
        }),
    };
    let found = found.or_else(|| {
        let whole = view.block(seed?);
        Some(Found {
            whole,
            mark: None,
            is_picture: false,
            around: whole,
        })
    });
    // What has a caption is not a part of the text.
    let is_float = |f: &Found| {
        let first = |m: Rect| lines.iter().find(|l| m.contains(l.rect.center()));
        let caption = f.mark.filter(|m| *m != f.whole).and_then(first);
        f.is_picture || caption.is_some_and(|l| caption_kind(l).is_some())
    };
    found.map(|f| Found {
        around: view.around(&f, is_float(&f)),
        ..f
    })
}

/// The numbers of the equations on a page as they are written, each with its
/// box and whether it is at the right edge: those at the edge of a column with
/// nothing but an equation beside them. What is drawn on the page does not
/// matter.
pub fn equation_numbers(page: &Scene) -> Vec<(String, Rect, bool)> {
    let lines: Vec<Line> = page.lines.iter().map(level_off).collect();
    let mut views: Vec<View> = Vec::new();
    let mut found: Vec<(String, Rect, bool)> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let shown = || l.glyphs.iter().filter(|g| !g.c.is_whitespace());
        let round = |c: char| "()（）".contains(c);
        let ends = [shown().next_back(), shown().next()];
        for end in ends.into_iter().flatten().filter(|g| round(g.c)) {
            if !l.is_level() || l.mono {
                continue;
            }
            let x = end.rect.center().x;
            let view = match views.iter().position(|v| (v.left..=v.right).contains(&x)) {
                Some(view) => view,
                None => {
                    views.push(View::new(page, &lines, Some(x), false));
                    views.len() - 1
                }
            };
            let view = &views[view];
            let Some(number) = view.number_in(l).filter(|_| !view.is_body[i]) else {
                continue;
            };
            let inside = shown().filter(|g| number.contains(g.rect.center()));
            let label: String = inside.map(|g| g.c).filter(|&c| !round(c)).collect();
            let has_digit = label.contains(|c: char| c.is_ascii_digit());
            if has_digit && !found.iter().any(|f| f.1 == number) {
                let at_right = number.center().x > (view.left + view.right) / 2.0;
                found.push((label, number, at_right));
            }
            break;
        }
    }
    found
}

/// Whether a line consists of words, more than of symbols.
pub fn is_wordy(l: &Line) -> bool {
    let (words, shown) = count_words(l);
    2 * words > shown
}

/// Where what is shown above or below something can end, without cutting a
/// row of text in half: from where to where, as distances from it. From the
/// far side of the next row on, if that is near.
struct Ends(Vec<egui::Rangef>);

impl Ends {
    /// `rows` are where the rows begin and end, `page` the edge of the page.
    fn new(rows: impl Iterator<Item = (f32, f32)>, page: f32) -> Ends {
        let mut all: Vec<(f32, f32)> = rows.collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut rows: Vec<(f32, f32)> = Vec::new();
        for (near, far) in all {
            match rows.last_mut() {
                // Rather one row than two.
                Some(last) if near < last.1 - 0.4 * (far - near).min(last.1 - last.0) => {
                    last.1 = last.1.max(far);
                }
                _ => rows.push((near, far)),
            }
        }
        // The boxes of two lines can touch, their letters hardly do. What is
        // shown goes on for two points: not into the next one.
        let mut from = 0.0;
        let mut ends = Vec::new();
        for &(near, far) in &rows {
            // Nor out of the last one, if they are closer than that.
            let middle = (from + near) / 2.0 - 2.0;
            let start = from.min(middle.max(near - 3.0)).max(0.0);
            ends.push(egui::Rangef::new(start, start.max(near - 3.0)));
            from = far;
        }
        ends.push(egui::Rangef::new(from, from.max(page)));
        if rows.first().is_some_and(|r| r.0 < DRAWN_GAP) {
            ends.remove(0);
        }
        for e in &mut ends {
            *e = egui::Rangef::new(e.min.min(page), e.max.min(page));
        }
        Ends(ends)
    }

    fn least(&self) -> f32 {
        self.0[0].min
    }

    /// The one closest to `wanted`.
    fn near(&self, wanted: f32) -> f32 {
        let ends = self.0.iter().map(|e| wanted.clamp(e.min, e.max));
        let away = |d: f32| (d - wanted).abs();
        let nearer = |a, b| if away(b) < away(a) { b } else { a };
        ends.reduce(nearer).unwrap_or(0.0)
    }
}

/// Lines side by side, from left to right, with their numbers: what is one
/// line to the reader, but in pieces where there are gaps or symbols in it.
struct Row<'a>(Vec<(usize, &'a Line)>);

impl Row<'_> {
    fn rect(&self) -> Rect {
        let rects = self.0.iter().map(|(_, l)| l.rect);
        rects.fold(Rect::NOTHING, |a, r| a.union(r))
    }

    /// The size most of it is in.
    fn size(&self) -> f32 {
        let widest = self.0.iter().max_by_key(|(_, l)| l.glyphs.len());
        widest.map_or(0.0, |(_, l)| l.size)
    }

    /// The widest gap between two pieces of it.
    fn widest_gap(&self) -> f32 {
        let (mut right, mut gap) = (f32::MAX, 0.0_f32);
        for (_, l) in &self.0 {
            gap = gap.max(l.rect.left() - right);
            right = l
                .rect
                .right()
                .max(if right == f32::MAX { f32::MIN } else { right });
        }
        gap
    }

    /// Whether it is just a number, as that of the page is.
    fn is_number(&self) -> bool {
        let mut shown = self.0.iter().flat_map(|(_, l)| &l.glyphs);
        shown.all(|g| g.c.is_ascii_digit() || g.c.is_whitespace())
    }

    /// Whether it consists of words, not of symbols: a line of a paragraph,
    /// not an equation.
    fn is_wordy(&self) -> bool {
        let (mut words, mut shown) = (0, 0);
        for (_, l) in &self.0 {
            let (w, s) = count_words(l);
            words += w;
            shown += s;
        }
        2 * words > shown
    }
}

/// The page as seen from a place on it: the column the place is in and
/// what the lines in it are.
struct View<'a> {
    page: &'a Scene<'a>,
    /// The lines of the page, each as high as its letters.
    lines: &'a [Line],
    /// The edges of the column.
    left: f32,
    right: f32,
    /// The size most of the text is in.
    size: f32,
    /// Whether a line is one of the text of the column, not of an equation,
    /// a figure or a table in it.
    is_body: Vec<bool>,
    /// The numbers of equations with nothing beside them.
    alone: Vec<Rect>,
}

impl<'a> View<'a> {
    /// The page as seen from `x`; `at_start` if that is where the lines of
    /// the column begin.
    fn new(page: &'a Scene, lines: &'a [Line], x: Option<f32>, at_start: bool) -> View<'a> {
        let main = main_part(lines, page.size.y);
        let (mut left, mut right) = column(&main, x, at_start)
            .or_else(|| extent(&main))
            .or_else(|| extent_of_short(&main))
            .unwrap_or((0.0, page.size.x));
        // A page with next to no text, none of it where the place is. That
        // can be in a note, but the number of a slide is beyond the text.
        for lines in [main, lines.iter().collect()] {
            if x.is_some_and(|x| x < left - 45.0 || x > right) {
                let level = || lines.iter().filter(|l| l.is_level()).map(|l| l.rect);
                left = level().map(|r| r.left()).fold(left, f32::min);
                right = level().map(|r| r.right()).fold(right, f32::max);
            }
        }
        View::of_column(page, lines, left, right)
    }

    fn of_column(page: &'a Scene, lines: &'a [Line], left: f32, right: f32) -> View<'a> {
        let mut view = View {
            page,
            lines,
            left,
            right,
            size: text_size(&main_part(lines, page.size.y)),
            is_body: vec![false; lines.len()],
            alone: Vec::new(),
        };
        let rows = view.rows_below(f32::MIN);
        let single = rows.iter().filter(|row| row.0.len() == 1);
        let single = single.map(|row| row.0[0].1);
        view.alone = single
            .filter_map(|l| Some((l, view.number_in(l)?)))
            .filter(|(l, n)| n.width() > l.rect.width() - 1.0)
            .map(|(_, n)| n)
            .collect();
        let mut before: Option<Rect> = None;
        for row in &rows {
            if view.runs_on(row, before) {
                before = Some(row.rect());
                view.mark_body(row);
            }
        }
        // A line of symbols that the text goes on from.
        for pair in rows.windows(2).rev() {
            let (row, next) = (pair[0].rect(), pair[1].rect());
            let at_edge = (row.left() - left).abs() <= 3.0 && row.width() >= 0.6 * (right - left);
            if at_edge
                && view.is_body[pair[1].0[0].0]
                && next.top() - row.top() <= 1.5 * pair[0].size()
                && pair[0].widest_gap() < 1.5 * pair[0].size()
                && caption_kind(pair[0].0[0].1).is_none()
            {
                view.mark_body(&pair[0]);
            }
        }
        view
    }

    fn mark_body(&mut self, row: &Row) {
        for (i, _) in &row.0 {
            self.is_body[*i] = true;
        }
    }

    /// Whether a row is of an equation, whatever words are in it: there is
    /// more between it and its number than between its words, or the number
    /// is on a line of its own, where it did not fit.
    fn is_numbered(&self, row: &Row) -> bool {
        let (r, size) = (row.rect(), row.size());
        let at_right = |n: &Rect| n.center().x > (self.left + self.right) / 2.0;
        let mut alone = self.alone.iter();
        if alone.any(|n| {
            if at_right(n) {
                n.bottom() > r.bottom() && n.top() - r.bottom() < 0.6 * size
            } else {
                n.top() < r.top() && r.top() - n.bottom() < 0.6 * size
            }
        }) {
            return true;
        }
        let mut ends = [row.0.last(), row.0.first()].into_iter().flatten();
        let Some(n) = ends.find_map(|(_, l)| self.number_in(l)) else {
            return false;
        };
        let shown = row.0.iter().flat_map(|(_, l)| &l.glyphs);
        let shown = shown.filter(|g| !g.c.is_whitespace() && !n.contains(g.rect.center()));
        let shown: Vec<Rect> = shown.map(|g| g.rect).collect();
        // An item of a list can have its number at the left edge as well.
        let (gap, least) = match (shown.first(), shown.last()) {
            (_, Some(last)) if at_right(&n) => (n.left() - last.right(), 0.8 * size),
            (Some(first), _) => (first.left() - n.right(), 2.0 * size),
            _ => return false,
        };
        let mut gaps = shown.windows(2).map(|p| p[1].left() - p[0].right());
        gap > least && (shown.len() == 1 || gaps.any(|g| (0.15 * size..0.5 * gap).contains(&g)))
    }

    /// Whether a row is one of the text of the column; `before` is the last
    /// one above it that is.
    fn runs_on(&self, row: &Row, before: Option<Rect>) -> bool {
        let size = row.size();
        let fits = |l: &Line| l.is_level() && !l.mono && caption_kind(l).is_none();
        if !row.0.iter().all(|(_, l)| fits(l))
            || !(0.75 * self.size..=1.15 * self.size).contains(&size)
            || is_small_caption(row.0[0].1)
            || self.is_numbered(row)
        {
            return false;
        }
        let r = row.rect();
        let indent = r.left() - self.left;
        let width = self.right - self.left;
        // The gaps between words are wide where a long one did not fit.
        let is_full = indent.abs() <= 24.0 && r.right() >= self.right - 3.0;
        if row.widest_gap() > if is_full { 6.0 } else { 3.0 } * size {
            return false;
        }
        // The next line of the text before it, whatever is in it.
        let goes_on = before.is_some_and(|b| {
            let step = r.top() - b.top();
            // The first line of a paragraph can be set in.
            let back = b.left() - r.left();
            step <= 1.7 * size && (-3.0..=2.0 * size).contains(&back)
        });
        goes_on
            || row.is_wordy()
                && ((-3.0..=3.0).contains(&indent)
                    || (indent.abs() <= 24.0 && r.width() >= 0.4 * width)
                    || (indent.abs() <= 60.0 && r.right() >= self.right - 12.0))
    }

    /// The rows of the column below `y`, from the top down.
    fn rows_below(&self, y: f32) -> Vec<Row<'a>> {
        let mut lines: Vec<(usize, &Line)> =
            self.mine().filter(|(_, l)| l.rect.center().y > y).collect();
        lines.sort_by(|a, b| a.1.rect.top().total_cmp(&b.1.rect.top()));
        let mut rows: Vec<Row> = Vec::new();
        for l in lines {
            // Raised or lowered letters are lines of their own: a line may
            // belong to a row before the last one.
            let mut last = rows.iter_mut().rev().take(3);
            match last.find(|row| row.0.iter().any(|(_, o)| o.is_beside(l.1))) {
                Some(row) => row.0.push(l),
                None => rows.push(Row(vec![l])),
            }
        }
        for row in &mut rows {
            row.0
                .sort_by(|a, b| a.1.rect.left().total_cmp(&b.1.rect.left()));
        }
        rows
    }

    /// What is `found` with the text around it: to the edges of the column, and
    /// at least up to the top of the line above and the foot of the line below.
    /// It is in the middle of that, or a little beside it where a line would be
    /// cut in half otherwise.
    fn around(&self, found: &Found, is_float: bool) -> Rect {
        let r = found.whole;
        let rows = self.rows_below(f32::MIN);
        let rows = || rows.iter().map(Row::rect);
        // From where to where each row is, from `r` on.
        let above = rows().filter(|row| row.center().y < r.top());
        let above = above.map(|row| (r.top() - row.bottom(), r.top() - row.top()));
        let below = rows().filter(|row| row.center().y > r.bottom());
        let below = below.map(|row| (row.top() - r.bottom(), row.bottom() - r.bottom()));
        let above = Ends::new(above, r.top().max(0.0));
        let below = Ends::new(below, (self.page.size.y - r.bottom()).max(0.0));
        let least = above.least().max(below.least());
        // Up to a line more, if that has it closer to the middle.
        let further = (0..=(1.5 * self.size).min(30.0) as usize).map(|i| least + i as f32);
        let ends = further.map(|d| (above.near(d), below.near(d)));
        let off = |(a, b): (f32, f32)| (a - b).abs();
        let ends = ends.reduce(|best, e| if off(e) < off(best) - 1.0 { e } else { best });
        let (above, below) = ends.unwrap_or((above.least(), below.least()));
        let down = egui::Rangef::new(r.top() - above, r.bottom() + below);
        let mut column = egui::Rangef::new(self.left, self.right);
        // A place can be left of the text it is for, over that of the column
        // before it.
        let lefts = rows().map(|row| row.left()).filter(|l| *l >= self.left);
        let first = lefts.fold(r.left(), f32::min);
        if !is_float && (self.left..self.left + INDENT).contains(&first) {
            column.min = first;
        }
        // What is in the middle of the page is over all of its columns.
        if is_float
            && !column.contains(r.center().x)
            && let Some((left, right)) = extent(&main_part(self.lines, self.page.size.y))
        {
            column = egui::Rangef::new(column.min.min(left), column.max.max(right));
        }
        column = egui::Rangef::new(column.min.min(r.left()), column.max.max(r.right()));
        // On a page with a list, or with text beside a figure, the column can
        // be that: the lines above and below are shown from where they begin,
        // but for the head and the foot of the page.
        let shown = || {
            rows().filter(|row| {
                let y = row.center().y;
                let is_beside = (r.top()..=r.bottom()).contains(&y);
                let is_main = MAIN_PART.contains(&(y / self.page.size.y));
                let is_mine = (row.left() - self.left).abs() < INDENT;
                down.contains(y) && !is_beside && is_main && is_mine
            })
        };
        for row in shown() {
            column.min = column.min.min(row.left());
            if is_float || found.mark.is_none() {
                column.max = column.max.max(row.right());
            }
        }
        // The sign beside a source in a talk is not cut in half either.
        let sizes = 0.5 * self.size..2.0 * self.size;
        let near = column.min - 2.0 * self.size..column.min + 1.0;
        let signs = self.page.drawn.iter().filter(|d| {
            let is_small = sizes.contains(&d.width()) && sizes.contains(&d.height());
            !is_float && is_small && near.contains(&d.right()) && down.contains(d.center().y)
        });
        column.min = signs.map(|d| d.left()).fold(column.min, f32::min);
        let around = Rect::from_x_y_ranges(column, down);
        let aside = r.center().x - column.center();
        if !is_float || aside.abs() < 1.0 {
            return around;
        }
        let paper = Rect::from_min_size(Pos2::ZERO, self.page.size);
        let is_empty = |across: egui::Rangef| {
            let margin = Rect::from_x_y_ranges(across, down);
            let is_in = |o: &Rect| o.intersects(margin.shrink(1.0));
            let mut lines = self.lines.iter().map(|l| &l.rect);
            let mut drawn = self.page.drawn.iter().filter(|d| !d.contains_rect(r));
            paper.contains_rect(margin) && !lines.any(is_in) && !drawn.any(is_in)
        };
        // A little on one side: with some of the margin on that side, if it
        // is empty.
        let edge = if aside > 0.0 { column.max } else { column.min };
        let margin = egui::Rangef::new(edge, edge + 2.0 * aside).as_positive();
        if aside.abs() < 0.15 * column.span() && is_empty(margin) {
            return around.union(Rect::from_x_y_ranges(margin, down));
        }
        if aside.abs() < 10.0 {
            return around;
        }
        // Else without what is on the other side of it, as far as no line
        // above or below loses its beginning.
        let is_cut = |row: Rect| row.left() < r.left() && row.right() > r.left();
        let is_alone = !shown().any(is_cut);
        let left = if is_alone { r.left() } else { column.min };
        // Lines as short as those of a slide do not say where its text ends.
        let margin = egui::Rangef::new(column.max, self.page.size.x - left);
        if margin.min < margin.max && is_empty(margin) {
            column.max = margin.max;
        }
        let right = (2.0 * r.center().x - left).min(column.max);
        Rect::from_x_y_ranges(left..=right.max(r.right()), down)
    }

    /// Whether `r` is in the column: more in it than beside it.
    fn holds(&self, r: Rect) -> bool {
        let shared = r.right().min(self.right) - r.left().max(self.left);
        shared >= 0.5 * r.width().min(self.right - self.left) - 0.1
    }

    /// The lines in the column, with their numbers.
    fn mine(&self) -> impl Iterator<Item = (usize, &'a Line)> {
        let lines: &'a [Line] = self.lines;
        lines
            .iter()
            .enumerate()
            .filter(move |(_, l)| self.holds(l.rect))
    }

    /// The line a place means: a place is at the top of a line, or a little
    /// above it.
    fn line_at(&self, at: Pos2) -> Option<usize> {
        let beside = |l: &Line| (l.rect.left() - at.x).max(at.x - l.rect.right()).max(0.0);
        let rows = self.rows_below(at.y);
        let first = rows.first().filter(|r| r.rect().top() < at.y + REACH)?;
        let mut lines = first.0.iter();
        let mut best = lines.next()?;
        for l in lines {
            if beside(l.1) < beside(best.1) {
                best = l;
            }
        }
        Some(best.0)
    }

    /// The block of text line `i` is in, from that line on: a paragraph, a
    /// theorem, a footnote.
    fn block(&self, i: usize) -> Rect {
        let lines = &self.lines[i..];
        let mut r = lines[0].rect;
        // What is before it on the same line: the number of a heading, the
        // word "Figure".
        for l in self.lines[..i].iter().rev() {
            if !l.is_beside(&lines[0]) || l.ends_block {
                break;
            }
            r = r.union(l.rect);
        }
        for pair in lines.windows(2) {
            if pair[0].ends_block || !self.holds(pair[1].rect) || self.is_next(&lines[0], pair) {
                break;
            }
            r = r.union(pair[1].rect);
        }
        r
    }

    /// Whether something new begins with the second line of `pair`, after a
    /// note or an item of a list that begins with `first`: they can follow
    /// one another without a gap.
    fn is_next(&self, first: &Line, pair: &[Line]) -> bool {
        let (above, l) = (&pair[0], &pair[1]);
        let (Some((mark, text)), false) = (item_mark(first), l.is_beside(above)) else {
            return false;
        };
        let near = |a: f32, b: f32| (a - b).abs() < 1.5;
        let left = l.rect.left();
        // A line of the text can begin like a label: "al. (2015)".
        if item_mark(l).is_some_and(|(next, t)| {
            follows(&mark, &next) && (near(t, text) || near(left, first.rect.left()))
        }) {
            return true;
        }
        // Left of the text, where the line above had room for a word more.
        let word = l.glyphs.iter().take_while(|g| !g.c.is_whitespace());
        let word = word.fold(0.0, |w, g| w + g.rect.width());
        left < text - 1.5 && above.rect.right() + word + l.size < self.right
    }

    /// A theorem whose first paragraph is `block`: with the formulas and the
    /// lists in it, up to a gap after a full stop.
    fn statement(&self, i: usize, block: Rect) -> Found {
        let plain = Found {
            whole: block,
            mark: Some(block),
            is_picture: false,
            around: block,
        };
        let last = self
            .mine()
            .filter(|(_, l)| block.contains(l.rect.center()))
            .max_by(|a, b| {
                (a.1.rect.bottom(), a.1.rect.right())
                    .partial_cmp(&(b.1.rect.bottom(), b.1.rect.right()))
                    .unwrap()
            });
        let end = last.and_then(|(_, l)| {
            l.glyphs
                .iter()
                .rev()
                .map(|g| g.c)
                .find(|c| !c.is_whitespace())
        });
        if last.is_none()
            || end.is_none_or(|c| ".。!?".contains(c))
            || self.lines[i].size < 0.9 * self.size
        {
            return plain;
        }
        let mut whole = block;
        // Whether the last row ends a sentence of the text.
        let mut is_done = false;
        for row in self.rows_below(block.bottom()) {
            let r = row.rect();
            let shown = |l: &Line| l.glyphs.iter().map(|g| g.c).find(|c| c.is_alphanumeric());
            let begins = shown(row.0[0].1).is_some_and(|c| c.is_alphabetic() && !c.is_lowercase());
            if r.top() - whole.bottom() > DRAWN_GAP
                || is_done && begins && r.top() - whole.bottom() > 0.6 * self.size
                || r.bottom() > block.bottom() + AFTER_HEADING
                || row.size() > 1.15 * self.size
                || caption_kind(row.0[0].1).is_some()
            {
                break;
            }
            whole = whole.union(r);
            let mut last = row.0.iter().flat_map(|(_, l)| l.glyphs.iter().map(|g| g.c));
            let last = last.rfind(|c| !c.is_whitespace());
            is_done = row.is_wordy() && last.is_some_and(|c| ".。!?".contains(c));
        }
        Found { whole, ..plain }
    }

    /// Whether there is the top left corner of a picture at a place.
    fn picture_at(&self, at: Pos2) -> bool {
        let mut pictures = self.page.drawn.iter().filter(|r| r.height() > REACH);
        pictures.any(|r| {
            (r.top() - at.y).abs() < 0.5 * REACH && r.left() < self.right && r.right() > at.x
        })
    }

    /// The heading of a chapter, which begins far below its place: "Chapter 2"
    /// and the title, each in a size of its own.
    fn chapter(&self, at: Pos2) -> Option<Found> {
        let rows = self.rows_below(at.y);
        let large = rows
            .iter()
            .take_while(|r| r.size() > 1.15 * self.size)
            .count();
        let mark = rows[..large].iter().map(Row::rect).reduce(Rect::union)?;
        let below = rows[large..]
            .iter()
            .map(Row::rect)
            .filter(|r| r.bottom() < mark.bottom() + AFTER_HEADING);
        Some(Found {
            whole: below.fold(mark, Rect::union),
            mark: Some(mark),
            is_picture: false,
            around: mark,
        })
    }

    /// A heading, and the beginning of the text after it.
    fn heading(&self, i: usize) -> Option<Found> {
        let rows = self.rows_below(self.lines[i].rect.top());
        if rows.first()?.is_number() {
            return None;
        }
        // It goes on where it did not fit on one line. If many lines do, it
        // is the text after it that looks the same.
        let first = rows[0].rect();
        let mut mark = first;
        for (n, pair) in rows.windows(2).enumerate() {
            let (a, b) = (pair[0].rect(), pair[1].rect());
            let is_full = a.right() > self.right - 0.25 * (self.right - self.left);
            let same = (pair[1].size() - pair[0].size()).abs() < 0.5;
            if !is_full || !same || b.top() - a.top() > 1.7 * pair[0].size() {
                break;
            }
            mark = if n < 2 { mark.union(b) } else { first };
            if n >= 2 {
                break;
            }
        }
        let below = self
            .mine()
            .map(|(_, l)| l.rect)
            .filter(|r| r.top() > mark.center().y && r.bottom() < mark.bottom() + AFTER_HEADING);
        Some(Found {
            whole: below.fold(mark, |a, r| a.union(r)),
            mark: Some(mark),
            is_picture: false,
            around: mark,
        })
    }

    /// The number of an equation, at the edge of the column, that belongs
    /// to the place `at`: the first one below it, `above` if the place is
    /// known to be above the row. In an align it can be on the foot of the
    /// number of the row before.
    fn number_near(&self, at: Pos2, above: bool) -> Option<(usize, Rect)> {
        let end = |r: &Rect| if above { r.center().y } else { r.bottom() };
        self.numbers()
            .filter(|(_, r)| end(r) > at.y && r.top() < at.y + 2.0 * REACH)
            .min_by(|(_, a), (_, b)| a.top().total_cmp(&b.top()))
    }

    /// The page with the column up to the number of the equation at a place,
    /// if that is right of all text: where no line is full, on a slide.
    fn with_number_beyond(&self, at: Pos2, above: bool) -> Option<View<'a>> {
        if self.number_near(at, above).is_some() {
            return None;
        }
        let is_beyond = |l: &&Line| l.rect.left() > self.right - 1.0;
        if self.lines.iter().any(|l| is_beyond(&l) && l.is_prose()) {
            return None;
        }
        let near = |l: &&Line| l.rect.bottom() > at.y && l.rect.top() < at.y + 2.0 * REACH;
        let beyond = self.lines.iter().filter(is_beyond).filter(near);
        let right = beyond.map(|l| l.rect.right()).reduce(f32::max)?;
        let wide = View::of_column(self.page, self.lines, self.left, right);
        wide.number_near(at, above).is_some().then_some(wide)
    }

    /// The numbers of the equations in the column: the line each is in and
    /// its box.
    fn numbers(&self) -> impl Iterator<Item = (usize, Rect)> {
        self.mine()
            .filter(|&(i, _)| !self.is_body[i])
            .filter_map(|(i, l)| Some((i, self.number_in(l)?)))
    }

    /// The number a line ends with, or starts with, at the column's edge.
    fn number_in(&self, l: &Line) -> Option<Rect> {
        let shown: Vec<_> = l.glyphs.iter().filter(|g| !g.c.is_whitespace()).collect();
        let is_number = |s: &[&crate::text::Glyph]| {
            (3..=12).contains(&s.len())
                && matches!(s[0].c, '(' | '（' | '[')
                && matches!(s[s.len() - 1].c, ')' | '）' | ']')
                && s[1..s.len() - 1]
                    .iter()
                    .all(|g| g.c.is_ascii_alphanumeric() || ".-–−′'*:".contains(g.c))
                && s.iter().any(|g| g.c.is_ascii_digit() || g.c == '*')
        };
        let hull = |s: &[&crate::text::Glyph]| s.iter().fold(Rect::NOTHING, |r, g| r.union(g.rect));
        if l.rect.right() >= self.right - 12.0
            && let Some(open) = shown.iter().rposition(|g| matches!(g.c, '(' | '（' | '['))
            && is_number(&shown[open..])
            && (open == 0 || shown[open].rect.left() - shown[open - 1].rect.right() > 0.8 * l.size)
        {
            return Some(hull(&shown[open..]));
        }
        if l.rect.left() <= self.left + 12.0
            && let Some(close) = shown.iter().position(|g| matches!(g.c, ')' | '）' | ']'))
            && is_number(&shown[..=close])
            && shown
                .get(close + 1)
                .is_none_or(|g| g.rect.left() - shown[close].rect.right() > 0.8 * l.size)
        {
            return Some(hull(&shown[..=close]));
        }
        None
    }

    /// Whether a row is a few words that lead in to an equation, "Then we
    /// have": what is short and not centered is not of the equation.
    fn leads_in(&self, row: &Row) -> bool {
        let r = row.rect();
        (r.left() - self.left).abs() < 2.2 * self.size
            && row.is_wordy()
            && row.widest_gap() < 1.5 * row.size()
            && row.size() > 0.9 * self.size
            && !is_small_caption(row.0[0].1)
            && !self.is_numbered(row)
    }

    /// Whether a row is a few words or symbols of the text, "for n > 0.": at
    /// the edge of the column, where the equation next to it, which begins at
    /// `next`, is not.
    fn is_short_text(&self, row: &Row, next: Option<f32>) -> bool {
        self.start_of(row)
            .is_some_and(|x| (x - self.left).abs() < 3.0)
            && next.is_some_and(|x| x > self.left + 1.5 * self.size)
            && row.rect().width() < 0.5 * (self.right - self.left)
            && row.size() > 0.9 * self.size
            && !row.0.iter().any(|(_, l)| self.number_in(l).is_some())
    }

    /// Where a row begins, but for the number of an equation.
    fn start_of(&self, row: &Row) -> Option<f32> {
        let starts = row.0.iter().filter_map(|(_, l)| {
            let number = self.number_in(l).unwrap_or(Rect::NOTHING);
            let mut shown = l.glyphs.iter().filter(|g| !g.c.is_whitespace());
            shown.find(|g| !number.contains(g.rect.center()))
        });
        starts.map(|g| g.rect.left()).reduce(f32::min)
    }

    /// The equation at a place, with its number: of several with a number
    /// each, set as one block, that one.
    fn equation(&self, at: Pos2, above: bool) -> Option<Rect> {
        let number = self.number_near(at, above);
        let seed = match number {
            Some((_, r)) => r,
            None => {
                // What is at the place, or else the first thing below that
                // is not text, as the words that lead in to the equation.
                let rows = self.rows_below(at.y);
                let is_text = |r: &Row| self.is_body[r.0[0].0] || self.leads_in(r);
                let here = self.line_at(at).filter(|&i| !self.is_body[i]);
                let here = here.filter(|_| rows.first().is_some_and(|r| !is_text(r)));
                let below = rows.iter().find(|r| !is_text(r));
                let below = below.filter(|r| r.rect().top() < at.y + 2.0 * REACH);
                let i = here.or(below.map(|r| r.0[0].0))?;
                self.lines[i].rect
            }
        };
        // The text above and below ends it, and so does a gap.
        let middle = seed.center().y;
        let (mut top, mut bottom) = (f32::MIN, f32::MAX);
        let around = self.rows_below(f32::MIN);
        for (i, row) in around.iter().enumerate() {
            let y = row.rect().center().y;
            if row.rect().y_range().contains(middle) {
                continue;
            }
            // The next one towards the place, and not just a number.
            let next = if y < middle {
                around[i + 1..].iter().find_map(|r| self.start_of(r))
            } else {
                around[..i].iter().rev().find_map(|r| self.start_of(r))
            };
            let is_text = self.is_short_text(row, next);
            if y < middle && (is_text || self.leads_in(row)) {
                top = top.max(y);
            } else if y > middle && is_text {
                bottom = bottom.min(y);
            }
        }
        for (i, l) in self.mine() {
            // Not the sign of a sum, which can be of a larger font.
            let is_heading = l.size > 1.15 * self.size && count_words(l).0 > 0;
            if self.is_body[i] || is_heading || caption_kind(l).is_some() {
                let y = l.rect.center().y;
                if y < middle {
                    top = top.max(y);
                } else {
                    bottom = bottom.min(y);
                }
            }
        }
        let mut rows = rows(
            self.mine()
                .filter(|(_, l)| l.rect.center().y > top && l.rect.center().y < bottom)
                .map(|(i, l)| (l.rect, self.page.lines[i].rect)),
        );
        let here = rows
            .iter()
            .position(|(r, _)| r.y_range().contains(middle))
            .unwrap_or(0);
        // The rows of a diagram are further apart, with arrows between them.
        let first = rows.first().map_or(top, |r| r.0.top()) - 0.5 * ROW_GAP;
        let last = rows.last().map_or(bottom, |r| r.0.bottom()) + 0.5 * ROW_GAP;
        let drawn = self.page.drawn.iter();
        let drawn = drawn.filter(|d| self.holds(**d) && d.top() > first && d.bottom() < last);
        let near = |(a, _): &(Rect, Rect), (b, _): &(Rect, Rect)| {
            if b.top() - a.bottom() <= ROW_GAP {
                return true;
            }
            // From one shape to the next below it; not what frames both.
            let inside = drawn.clone().filter(|d| !d.contains_rect(a.union(*b)));
            let mut foot = a.bottom();
            loop {
                let next = inside.clone().filter(|d| d.top() <= foot + 0.5 * ROW_GAP);
                let next = next.map(|d| d.bottom()).fold(foot, f32::max);
                if next == foot {
                    break;
                }
                foot = next;
            }
            b.top() - foot <= 0.5 * ROW_GAP
        };
        let mut end = here + 1;
        while end < rows.len() && near(&rows[end - 1], &rows[end]) {
            end += 1;
        }
        let mut start = here;
        while start > 0 && near(&rows[start - 1], &rows[start]) {
            start -= 1;
        }
        rows.truncate(end);
        rows.drain(..start);
        // Rows without a number belong to the next one below: that is where
        // a long equation has it. The last ones belong to the last number.
        let numbers: Vec<f32> = {
            let mut ys: Vec<f32> = self.numbers().map(|(_, r)| r.center().y).collect();
            let (a, b) = (rows.first()?.0.top(), rows.last()?.0.bottom());
            ys.retain(|y| (a..=b).contains(y));
            ys.sort_by(f32::total_cmp);
            ys
        };
        if let Some(n) = numbers.iter().position(|y| (y - middle).abs() < 1.0) {
            let row_of = |y: f32| rows.iter().position(|(r, _)| r.y_range().contains(y));
            let mine = row_of(numbers[n]);
            let before = n.checked_sub(1).and_then(|p| row_of(numbers[p]));
            // But the limits below a sum or a maximum are of the row above
            // them: in a smaller size, below the middle of its sign. The
            // last ones are of the row below if they fit there as well.
            let lines_of = |i: usize| -> Vec<&Line> {
                let lines = self.mine().map(|(_, l)| l);
                lines
                    .filter(|l| rows[i].0.contains(l.rect.center()))
                    .collect()
            };
            let is_small = |i: usize| lines_of(i).iter().all(|l| l.size < 0.85 * self.size);
            let middles = |i: usize| -> Vec<f32> {
                let words = lines_of(i).into_iter().flat_map(words);
                words.map(|w| w.center().x).collect()
            };
            let fits = |i: usize, sum: usize| {
                let signs = middles(sum);
                let is_below = |x: &f32| signs.iter().any(|s| (x - s).abs() < 0.8);
                middles(i).iter().any(is_below)
            };
            // One that fits both is an upper limit, "n", if it is not "i = 1".
            let gap = |i: usize| rows[i + 1].0.top() - rows[i].0.bottom();
            let is_upper = |i: usize| {
                let mut shown = lines_of(i).into_iter().flat_map(|l| &l.glyphs);
                !shown.any(|g| "=∈≤<→".contains(g.c)) && gap(i) < gap(i - 1)
            };
            let foot = |row: usize| {
                let next = (row + 1..rows.len()).find(|&i| !is_small(i));
                let next = next.unwrap_or(rows.len());
                if next == row + 1 || !fits(row + 1, row) {
                    return row;
                }
                let is_of_next = next < rows.len() && fits(next - 1, next);
                if is_of_next && (next > row + 2 || is_upper(row + 1)) {
                    next - 2
                } else {
                    next - 1
                }
            };
            let (end, start) = (mine.map(foot), before.map(foot));
            let last = n + 1 == numbers.len();
            let mut hull = Rect::NOTHING;
            for (i, (_, r)) in rows.iter().enumerate() {
                let after_previous = start.is_none_or(|b| i > b);
                let up_to_mine = last || end.is_some_and(|m| i <= m);
                if after_previous && up_to_mine {
                    hull = hull.union(*r);
                }
            }
            // Several numbers in what could not be told apart as rows.
            if before.is_some() && before == mine || !hull.is_positive() {
                let half = |a: f32, b: f32| (a + b) / 2.0;
                let row = rows[mine?].1;
                let top = if n > 0 {
                    half(numbers[n - 1], numbers[n]).max(row.top())
                } else {
                    row.top()
                };
                let bottom = numbers
                    .get(n + 1)
                    .map_or(row.bottom(), |&y| half(numbers[n], y).min(row.bottom()));
                hull = Rect::from_x_y_ranges(row.x_range(), top..=bottom);
            }
            return Some(hull);
        }
        let hull = rows.iter().fold(Rect::NOTHING, |a, r| a.union(r.1));
        hull.is_positive().then_some(hull)
    }

    /// The entry of a list of references that begins at a place.
    fn entry(&self, at: Pos2) -> Option<Rect> {
        let rows = self.rows_below(at.y);
        let first = rows.first()?;
        let mut whole = first.rect();
        if whole.top() > at.y + REACH {
            return None;
        }
        let label = |row: &Row| starts_with_label(row.0[0].1);
        let left = whole.left();
        let labelled = label(first);
        // All but the first line of an entry are set in a little: some of
        // the entries after this one have more than one line.
        let hangs = rows.iter().skip(1).take(20).any(|r| {
            let indent = r.rect().left() - left;
            (3.0..45.0).contains(&indent) && !label(r)
        });
        // How far apart the lines are, which can be set wide.
        let steps = rows.windows(2).take(12);
        let steps = steps.map(|p| p[1].rect().top() - p[0].rect().top());
        let step = steps
            .filter(|s| *s > 0.5 * self.size)
            .fold(f32::MAX, f32::min);
        let most = |size: f32| (1.7 * size).max((1.25 * step).min(2.6 * size));
        for pair in rows.windows(2) {
            let (before, row) = (pair[0].rect(), pair[1].rect());
            // The next entry begins at the left edge, or with a label.
            let begins = if hangs {
                row.left() <= left + 3.0
            } else if labelled {
                label(&pair[1])
            } else {
                pair[0].0.iter().any(|(_, l)| l.ends_block)
            };
            if begins || row.top() - before.top() > most(pair[0].size()) {
                break;
            }
            whole = whole.union(row);
        }
        Some(whole)
    }

    /// The figure or the table at a place, with its caption; `number` is the
    /// one that the link says, if it does.
    fn float(&self, at: Pos2, kind: Kind, by_label: bool, number: Option<&str>) -> Option<Found> {
        let caption = self.caption_of(at, kind, by_label);
        // All captions in one figure can have the same place.
        let first = caption.as_ref().map(|(_, i)| &self.lines[*i]);
        if let Some(number) = number
            && first.and_then(number_of_caption).as_deref() != Some(number)
        {
            let own = first.and_then(caption_kind).unwrap_or(kind);
            let numbered = |kind| self.caption_numbered(at, kind, number);
            // A table can be next to a figure, in what LaTeX calls a figure.
            let beside = |i: &usize| {
                let (r, first) = (self.lines[*i].rect, first.map(|l| l.rect));
                first.is_some_and(|f| {
                    let is_apart = r.left() > f.right() || r.right() < f.left();
                    is_apart && (r.top() - f.top()).abs() < 10.0 * REACH
                })
            };
            let kinds = [Kind::Figure, Kind::Table].into_iter();
            let other = || kinds.filter_map(numbered).find(beside);
            if let Some(first) = numbered(own).or_else(|| numbered(kind)).or_else(other) {
                return self.float_with(first, at, kind);
            }
        }
        let (view, first) = caption?;
        view.as_ref().unwrap_or(self).float_with(first, at, kind)
    }

    /// The caption with a `number` below a place: its first line.
    fn caption_numbered(&self, at: Pos2, kind: Kind, number: &str) -> Option<usize> {
        let lines = self.lines.iter().enumerate();
        let of_kind = lines.filter(|(_, l)| caption_kind(l) == Some(kind));
        // Not a line of a paragraph that begins with "Fig. 5".
        let goes_on = |l: &Line| {
            self.lines.iter().any(|o| {
                let step = l.rect.top() - o.rect.top();
                let is_under = (l.rect.left() - o.rect.left()).abs() < 1.0;
                is_under && o.is_prose() && (0.5 * l.size..1.35 * l.size).contains(&step)
            })
        };
        of_kind
            .filter(|(_, l)| l.rect.bottom() > at.y - 4.0 && !goes_on(l))
            .filter(|(_, l)| number_of_caption(l).as_deref() == Some(number))
            .min_by(|(_, a), (_, b)| a.rect.top().total_cmp(&b.rect.top()))
            .map(|(i, _)| i)
    }

    /// The caption of the figure or the table at a place: its first line, and
    /// the page as seen from there if that is not this view.
    fn caption_of(
        &self,
        at: Pos2,
        kind: Kind,
        by_label: bool,
    ) -> Option<(Option<View<'a>>, usize)> {
        // The place is in the caption, behind its first word, or where all
        // of it begins.
        let here = self.caption_at(at, kind);
        // Or it is at the left edge of what the figure is in, beside the
        // caption, or on the line below it: beamer puts labels there.
        let above = self.caption_above(at);
        if let Some((_, first, away)) = &above
            && here.is_none()
            && caption_kind(&self.lines[*first]) == Some(kind)
            && (*away < 0.0 || by_label && *away < 1.1 * self.lines[*first].rect.height())
        {
            return above.map(|(view, first, _)| (Some(view), first));
        }
        if let Some(first) = here.or_else(|| self.caption_below(at, kind)) {
            let first = self.caption_over(at, first);
            let wide = self.middle_of(at, self.lines[first].rect);
            let wide = wide.map(|r| View::of_column(self.page, self.lines, at.x - 1.0, r));
            return Some((wide, first));
        }
        above.map(|(view, first, _)| (Some(view), first))
    }

    /// The figure or the table whose caption begins with line `first`.
    fn float_with(&self, first: usize, at: Pos2, kind: Kind) -> Option<Found> {
        let at_top = self.lines[first].rect.top() - at.y > 1.5 * REACH;
        // A caption over the edge of the column is that of a figure over the
        // whole width of the text.
        let line = self.lines[first].rect;
        let spans = line.left() < self.left - 6.0 || line.right() > self.right + 6.0;
        // It can also be a short one at the left.
        let beyond = self.pictures_beyond(first, kind);
        let wide;
        let mut view = self;
        if (spans || beyond.is_some())
            && let Some((l, r)) = extent(&main_part(self.lines, self.page.size.y))
        {
            let r = r.max(beyond.unwrap_or(r));
            wide = View::of_column(self.page, self.lines, l, r);
            view = &wide;
        }
        let (left, right) = view.bounds_of_caption(first);
        let narrow;
        if left > view.left || right < view.right {
            let mut n = View::of_column(view.page, view.lines, left, right);
            for (i, l) in view.lines.iter().enumerate() {
                // The text next to it, which goes on below or above it.
                let crosses = l.rect.left() < left - 1.0 || l.rect.right() > right + 1.0;
                n.is_body[i] |= view.is_body[i] && crosses;
            }
            narrow = n;
            view = &narrow;
        }
        let caption = view.caption(first);
        let of = |whole: Rect, is_picture: bool| Found {
            whole,
            mark: Some(caption),
            is_picture,
            around: caption,
        };
        if is_algorithm(&self.lines[first])
            && let Some(whole) = view.ruled_float(caption)
        {
            return Some(of(whole, false));
        }
        if let Some(picture) = view.picture_beside(at, caption) {
            return Some(of(picture.union(caption), true));
        }
        let top = if at_top { at.y - 10.0 } else { f32::MIN };
        let mut above = view.beside_caption(caption, true, top, kind);
        let mut below = view.beside_caption(caption, false, top, kind);
        // Between two captions: it belongs to the other one if that has
        // nothing on its other side.
        if let (Some(a), Some(b)) = (above, below) {
            let is_of_other = |hull: Rect, above: bool| {
                let other = view.caption_next_to(hull, above)?;
                let kind = caption_kind(&view.lines[other])?;
                let other = view.caption(other);
                let further = view.beside_caption(other, above, f32::MIN, kind);
                Some(further.is_none())
            };
            if is_of_other(b.1, false) == Some(true) {
                below = None;
            } else if is_of_other(a.1, true) == Some(true) {
                above = None;
            }
        }
        let side = match (above, below) {
            // It begins above its caption.
            (above, below) if at_top => above.or(below),
            // Of two, the nearer one; the usual one if there is not much
            // of a difference.
            (Some(a), Some(b)) => {
                let above = if kind == Kind::Figure {
                    a.0 <= b.0 + 3.0
                } else {
                    a.0 + 3.0 < b.0
                };
                Some(if above { a } else { b })
            }
            (one, None) | (None, one) => one,
        };
        Some(Found {
            whole: side.map_or(caption, |(_, r)| r.union(caption)),
            mark: Some(caption),
            is_picture: caption_kind(&self.lines[first]) == Some(Kind::Figure),
            around: caption,
        })
    }

    /// How far to the right the pictures over the caption that begins with
    /// line `first` go, if they go beyond the column, and there is neither
    /// text nor a caption next to them there.
    fn pictures_beyond(&self, first: usize, kind: Kind) -> Option<f32> {
        let caption = self.caption(first);
        let (_, own) = self.beside_caption(caption, true, f32::MIN, kind)?;
        let pictures = self.page.drawn.iter().filter(|r| {
            r.right() > self.right + 6.0
                // The column can be as wide as the caption, under a picture
                // that is a little wider.
                && !self.holds(**r)
                && r.height() > REACH
                && r.width() < 0.98 * self.page.size.x
                && r.top() < own.bottom()
                && r.bottom() > own.top()
        });
        let beyond = pictures.copied().reduce(Rect::union)?;
        let is_other = |l: &Line| {
            let (r, is_caption) = (l.rect, caption_kind(l).is_some());
            let is_text = l.is_prose() && l.size > 0.95 * self.size;
            let beside = r.right() > self.right + 6.0 && r.bottom() > own.top();
            // Their own caption can be above them as well.
            let above = r.left() > self.right && r.bottom() > beyond.top() - REACH;
            beside && is_text && r.top() < caption.bottom()
                || (beside || above) && is_caption && r.top() < caption.bottom() + REACH
        };
        (beyond.bottom() < caption.top() + 3.0 && !self.lines.iter().any(is_other))
            .then_some(beyond.right())
    }

    /// A float with a line above its caption and one below it, as algorithms
    /// have: down to the next such line.
    fn ruled_float(&self, caption: Rect) -> Option<Rect> {
        let rules = || {
            self.page
                .drawn
                .iter()
                .filter(|r| is_rule(r) && self.holds(**r))
        };
        let above = rules().find(|r| (-1.0..8.0).contains(&(caption.top() - r.bottom())))?;
        let same = |r: &&Rect| {
            (r.left() - above.left()).abs() < 4.0 && (r.right() - above.right()).abs() < 4.0
        };
        let below = rules()
            .filter(same)
            .find(|r| (-1.0..8.0).contains(&(r.top() - caption.bottom())))?;
        let foot = rules()
            .filter(same)
            .filter(|r| r.top() > below.bottom() + 5.0)
            .min_by(|a, b| a.top().total_cmp(&b.top()))?;
        Some(above.union(*foot).union(caption))
    }

    /// The picture that a caption is next to, not above or below: it begins
    /// where the place is, with nothing between that and the caption.
    fn picture_beside(&self, at: Pos2, caption: Rect) -> Option<Rect> {
        let over = |r: &Rect| r.left() < caption.right() - 3.0 && r.right() > caption.left() + 3.0;
        let texts = self
            .mine()
            .filter(|(i, _)| !self.is_body[*i])
            .map(|(_, l)| l.rect);
        let all: Vec<Rect> = self
            .page
            .drawn
            .iter()
            .copied()
            .filter(|r| self.holds(*r))
            .chain(texts)
            .filter(|r| r.top() > at.y - 6.0 && !caption.contains(r.center()))
            .collect();
        if all
            .iter()
            .any(|r| over(r) && r.bottom() < caption.top() + 3.0)
        {
            return None;
        }
        // What is as high as the caption, and all that is in one piece with it.
        let mut hull = all
            .iter()
            .filter(|r| !over(r) && r.height() > REACH && r.y_range().contains(caption.center().y))
            .copied()
            .reduce(Rect::union)?;
        loop {
            let near = hull.expand(0.5 * TEXT_GAP);
            let more = all
                .iter()
                .filter(|r| !over(r) && near.intersects(**r))
                .fold(hull, |a, r| a.union(*r));
            if more == hull {
                break;
            }
            hull = more;
        }
        (hull.top() < at.y + REACH).then_some(hull)
    }

    /// The first line of the caption that a place is in.
    fn caption_at(&self, at: Pos2, kind: Kind) -> Option<usize> {
        // Some places are at the foot of the line.
        let rows = self.rows_below(at.y - REACH);
        let mut near = rows
            .iter()
            .filter(|r| r.rect().bottom() > at.y - 3.0 && r.rect().top() < at.y + REACH);
        near.find_map(|row| {
            if at.x > row.rect().right() + 3.0 {
                return None;
            }
            let mut last = row.0.iter().rev();
            last.find(|(_, l)| caption_kind(l) == Some(kind) && l.rect.left() - 8.0 <= at.x)
                .map(|(i, _)| *i)
        })
    }

    /// The first line of the caption of the figure or table that begins at
    /// a place.
    fn caption_below(&self, at: Pos2, kind: Kind) -> Option<usize> {
        let in_reach = |l: &Line| {
            let r = l.rect;
            // In the column, or over the gap to the next one.
            let mine = self.holds(r) || (r.left() < self.right && r.right() > self.right);
            (mine || self.middle_of(at, r).is_some()) && r.top() > at.y - 4.0
        };
        let first = |wanted: &dyn Fn(Kind, Rect) -> bool| {
            let lines = self.lines.iter().enumerate().filter(|(_, l)| in_reach(l));
            lines
                .filter(|(_, l)| caption_kind(l).is_some_and(|k| wanted(k, l.rect)))
                .min_by(|(_, a), (_, b)| a.rect.top().total_cmp(&b.rect.top()))
                .map(|(i, _)| i)
        };
        // One that ends left of the place is in the column before it, if
        // there is another. An algorithm can be in what LaTeX calls a figure.
        first(&|k, r| k == kind && r.right() > at.x)
            .or_else(|| first(&|k, _| k == kind))
            .or_else(|| first(&|_, _| true))
    }

    /// The right edge of what a caption at `r` is in the middle of, if it is
    /// beyond the column, and that begins at a place: on a page without text
    /// the column is only as wide as a caption in it.
    fn middle_of(&self, at: Pos2, r: Rect) -> Option<f32> {
        let right = 2.0 * r.center().x - at.x + 1.0;
        (r.left() > self.right && right < self.page.size.x - 0.5 * at.x).then_some(right)
    }

    /// Of the captions side by side with that of line `first`, the one the
    /// place is over.
    fn caption_over(&self, at: Pos2, first: usize) -> usize {
        // Their first lines need not be at one height.
        let top = self.lines[first].rect;
        let kind = caption_kind(&self.lines[first]);
        let mut row: Vec<(usize, Rect)> = self
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| {
                caption_kind(l) == kind && (l.rect.top() - top.top()).abs() < 2.0 * REACH
            })
            .filter(|(_, l)| {
                self.holds(l.rect) || (l.rect.left() < self.right && l.rect.right() > self.right)
            })
            .filter(|(i, l)| {
                *i == first || l.rect.left() > top.right() || l.rect.right() < top.left()
            })
            .map(|(i, l)| (i, l.rect))
            .collect();
        row.sort_by(|a, b| b.1.left().total_cmp(&a.1.left()));
        // A caption is in the middle of what it is in, or fills it: from
        // the right one on, that says where each begins.
        let mut end = row
            .first()
            .map_or(self.right, |r| self.right.max(r.1.right()));
        for pair in row.windows(2) {
            let (r, before) = (pair[0].1, pair[1].1);
            let half = (before.right() + r.left()) / 2.0;
            let start = (2.0 * r.center().x - end).max(before.right()).min(half);
            if at.x >= start - 3.0 {
                return pair[0].0;
            }
            end = start.min(r.left());
        }
        row.last().map_or(first, |(i, _)| *i)
    }

    /// The caption that ends above a place at the left edge of what it is
    /// in: the page as seen from there, its first line, and how far above.
    fn caption_above(&self, at: Pos2) -> Option<(View<'a>, usize, f32)> {
        let lines = self.lines.iter().enumerate();
        let above = lines
            .filter(|(_, l)| l.is_level() && caption_kind(l).is_some() && l.rect.right() > at.x)
            .filter(|(_, l)| (0.0..3.0 * REACH).contains(&(at.y - l.rect.top())));
        let above = above.filter_map(|(i, l)| {
            // It is in the middle of that, if it does not begin at its edge.
            let right = if l.rect.left() > at.x + 3.0 {
                2.0 * l.rect.center().x - at.x + 1.0
            } else {
                self.page.size.x
            };
            // That of the next column would be beyond the page.
            if right > self.page.size.x {
                return None;
            }
            let view = View::of_column(self.page, self.lines, at.x - 1.0, right);
            let away = at.y - view.caption(i).bottom();
            Some((view, i, away))
        });
        above.filter(|(.., away)| *away < REACH).min_by(|a, b| {
            let left = |i: usize| self.lines[i].rect.left();
            left(a.1).total_cmp(&left(b.1))
        })
    }

    /// The edges of the column, or of the text that goes around the figure
    /// whose caption begins with line `i`: several lines on one side of it, up
    /// to the edge of the column, that do not end above the caption.
    fn within_text(&self, i: usize) -> (f32, f32) {
        let own = self.lines[i].rect;
        let near = |l: &Line| {
            let away = (l.rect.center().y - own.center().y).abs();
            l.is_prose() && caption_kind(l).is_none() && away < 4.0 * l.size
        };
        let near: Vec<Rect> = self
            .mine()
            .filter(|(_, l)| near(l))
            .map(|(_, l)| l.rect)
            .collect();
        let is_text = |lines: &[Rect], at_edge: &dyn Fn(&Rect) -> bool| {
            lines.iter().filter(|r| at_edge(r)).count() >= 3
                && lines.iter().any(|r| r.bottom() > own.center().y)
        };
        let (mut left, mut right) = (self.left, self.right);
        let mut before = near.clone();
        before.retain(|r| r.right() < own.left());
        if is_text(&before, &|r| r.left() < self.left + 3.0) {
            left = before.iter().map(|r| r.right() + 1.0).fold(left, f32::max);
        }
        let mut after = near;
        after.retain(|r| r.left() > own.right());
        if is_text(&after, &|r| r.right() > self.right - 3.0) {
            right = after.iter().map(|r| r.left() - 1.0).fold(right, f32::min);
        }
        (left, right)
    }

    /// From where to where the figure reaches whose caption begins with line
    /// `i`: there may be text beside it, or another figure.
    fn bounds_of_caption(&self, i: usize) -> (f32, f32) {
        let (mut left, mut right) = self.within_text(i);
        let rows = self.rows_below(self.lines[i].rect.top() - 1.0);
        let has = |r: &Row| r.0.iter().position(|(j, _)| *j == i);
        let Some(start) = rows.iter().position(|r| has(r).is_some()) else {
            return (left, right);
        };
        let row = &rows[start].0;
        let at = has(&rows[start]).unwrap_or(0);
        let all = self.rows_below(f32::MIN);
        if let Some((_, before)) = at.checked_sub(1).map(|j| row[j]) {
            left = if row[..at].iter().any(|(_, l)| caption_kind(l).is_some()) {
                (before.rect.right() + self.lines[i].rect.left()) / 2.0
            } else {
                before.rect.right() + 1.0
            };
            if !row[..at].iter().any(|(_, l)| caption_kind(l).is_some()) {
                // That line of the text next to it may be a short one.
                let own = self.lines[i].rect;
                for (_, l) in self.mine() {
                    if l.is_prose()
                        && l.rect.right() < own.left()
                        && (l.rect.center().y - own.center().y).abs() < 4.0 * l.size
                    {
                        left = left.max(l.rect.right() + 1.0);
                    }
                }
            }
        }
        for pair in row[at..].windows(2) {
            let (a, b) = (pair[0].1, pair[1].1);
            if caption_kind(b).is_some() {
                right = (a.rect.right() + b.rect.left()) / 2.0;
                break;
            }
            // The next rows have an edge there as well: not a gap between
            // two words, but the edge of a column.
            let edge = |r: &Row| {
                let mut lefts = r.0.iter().map(|(_, l)| l.rect.left());
                lefts.any(|x| (x - b.rect.left()).abs() < 1.5)
            };
            let near = all.iter().filter(|r| {
                let away = (r.rect().center().y - b.rect.center().y).abs();
                away < 2.7 * b.size && !r.0.iter().any(|(j, _)| *j == i) && edge(r)
            });
            if b.rect.left() - a.rect.right() > 0.8 * b.size && near.count() >= 2 {
                right = b.rect.left() - 1.0;
                break;
            }
        }
        // One of them may begin a little higher than the other, as with a line
        // more below pictures of the same height.
        let own = self.lines[i].rect;
        let end = |before: f32| {
            let ends = row[at..].iter().map(|(_, l)| l.rect.right());
            ends.filter(|&r| r <= before).fold(own.right(), f32::max)
        };
        for (_, l) in self.mine() {
            let away = (l.rect.center().y - own.center().y).abs();
            if away > 4.0 * l.size || caption_kind(l).is_none() {
                continue;
            }
            if l.rect.right() < own.left() {
                left = left.max((l.rect.right() + own.left()) / 2.0);
            } else if l.rect.left() > own.right() {
                let end = end(right.min(l.rect.left()));
                right = right.min((end + l.rect.left()) / 2.0);
            }
        }
        (left, right)
    }

    /// The caption directly above or below `r`: its first line.
    fn caption_next_to(&self, r: Rect, above: bool) -> Option<usize> {
        let rows = self.rows_below(f32::MIN);
        let starts = |row: &Row| {
            let first = row.0.iter().find(|(_, l)| caption_kind(l).is_some());
            first.map(|(i, _)| *i)
        };
        if above {
            let i = rows
                .iter()
                .rev()
                .filter(|row| row.rect().center().y < r.top());
            i.filter_map(starts)
                .next()
                .filter(|&i| r.top() - self.caption(i).bottom() < DRAWN_GAP)
        } else {
            let next = rows.iter().find(|row| row.rect().center().y > r.bottom())?;
            starts(next).filter(|_| next.rect().top() - r.bottom() < DRAWN_GAP)
        }
    }

    /// The box of the caption that begins with line `i`.
    fn caption(&self, i: usize) -> Rect {
        let first = &self.lines[i];
        let mut whole = first.rect;
        let rows = self.rows_below(first.rect.top());
        let start = rows.iter().position(|r| r.0.iter().any(|(j, _)| *j == i));
        let Some(start) = start else { return whole };
        let half = 0.5 * (self.right - self.left);
        for pair in rows[start..].windows(2) {
            let (a, b) = (pair[0].rect(), pair[1].rect());
            whole = whole.union(a);
            let size = pair[0].size();
            let step = b.top() - a.top();
            // A line goes on in the next one if it is full and that one is
            // no longer, or if both begin at the same edge, or that one below
            // the words after "Figure 1:"; the cells of a table have gaps
            // between them, and often a line above them.
            let is_full =
                a.width() >= half && b.right() <= a.right() + 3.0 && b.left() >= a.left() - 3.0;
            let same_edge = [Some(a.left()), start_of_words(first)]
                .into_iter()
                .flatten()
                .any(|x| (x - b.left()).abs() < 1.0)
                && step <= 1.35 * size
                && pair[1].is_wordy()
                && (pair[1].size() - size).abs() < 0.5;
            // Some have the number on a line of its own.
            let is_label = pair[0].0.iter().map(|(_, l)| l.glyphs.len()).sum::<usize>() <= 14
                && std::ptr::eq(&pair[0], &rows[start]);
            let is_split = self.page.drawn.iter().any(|d| {
                let y = d.center().y;
                is_rule(d) && a.center().y < y && y < b.center().y && self.holds(*d)
            });
            let goes_on = (0.5 * size..=1.65 * size).contains(&step)
                && (is_full || same_edge || is_label)
                && !is_split
                && pair[1].widest_gap() < 1.5 * size
                && !pair[1].is_number()
                && !pair[1].0.iter().any(|(_, l)| caption_kind(l).is_some());
            if !goes_on {
                break;
            }
            whole = whole.union(b);
        }
        whole
    }

    /// Whether a line at `r` is the head of the page or its foot: the first or
    /// the last one, near the edge or with the number of the page.
    fn is_head_or_foot(&self, r: Rect) -> bool {
        let y = r.center().y;
        let all = || self.lines.iter().filter(|l| l.is_level());
        let is_first = !all().any(|l| l.rect.bottom() < r.top());
        let is_last = !all().any(|l| l.rect.top() > r.bottom());
        let is_number = |l: &Line| {
            let mut shown = l.glyphs.iter().filter(|g| !g.c.is_whitespace());
            l.rect.y_range().contains(y) && shown.all(|g| g.c.is_ascii_digit())
        };
        let is_outside = !MAIN_PART.contains(&(y / self.page.size.y));
        (is_first || is_last) && (is_outside || all().any(is_number))
    }

    /// What is next to a caption, above or below it: how far from it that
    /// begins and its box, which does not go beyond `top`.
    fn beside_caption(
        &self,
        caption: Rect,
        above: bool,
        top: f32,
        kind: Kind,
    ) -> Option<(f32, Rect)> {
        // How far from the caption something begins and ends.
        let span = |r: &Rect| {
            if above {
                (caption.top() - r.bottom(), caption.top() - r.top())
            } else {
                (r.top() - caption.bottom(), r.bottom() - caption.bottom())
            }
        };
        struct Item {
            near: f32,
            far: f32,
            rect: Rect,
            drawn: bool,
            /// It belongs to something else.
            ends: bool,
            caption: bool,
        }
        let texts = self.mine().map(|(i, l)| {
            let (near, far) = span(&l.rect);
            let caption = caption_kind(l).is_some();
            let heading = l.size > 1.15 * self.size && l.rect.left() <= self.left + 3.0;
            Item {
                near,
                far,
                rect: l.rect,
                drawn: false,
                ends: self.is_body[i] || caption || heading,
                caption,
            }
        });
        let page = self.page.size;
        let drawn = self
            .page
            .drawn
            .iter()
            .filter(|r| self.holds(**r))
            // Not the background of the page.
            .filter(|r| r.height() < 0.85 * page.y || r.width() < 0.5 * page.x)
            // Nor the bars of the theme of a slide.
            .filter(|r| r.width() < 0.98 * page.x)
            .map(|r| {
                let (near, far) = span(r);
                Item {
                    near,
                    far,
                    rect: *r,
                    drawn: true,
                    // The line below the head of the page.
                    ends: is_rule(r) && r.top() < 0.1 * page.y && r.width() > 0.6 * page.x,
                    caption: false,
                }
            });
        let mut items: Vec<Item> = texts
            .chain(drawn)
            .filter(|i| i.near > -3.0 && i.far > 0.5 && i.rect.top() > top)
            .collect();
        items.sort_by(|a, b| a.near.total_cmp(&b.near));

        // Between the first and the last of the lines of a table, which are
        // equally long, everything belongs to it.
        let is_rule = |i: &&Item| i.drawn && is_rule(&i.rect);
        let mut ruled = 0.0;
        if let Some(first) = items.iter().find(is_rule).filter(|i| i.near < DRAWN_GAP) {
            for i in items.iter().take_while(|i| !i.caption) {
                let same = (i.rect.left() - first.rect.left()).abs() < 4.0
                    && (i.rect.right() - first.rect.right()).abs() < 4.0;
                if is_rule(&i) && same {
                    ruled = i.far;
                }
            }
        }

        let mut hull = Rect::NOTHING;
        let mut start = None;
        let mut reach: f32 = 0.0;
        let (mut left, mut right) = (f32::MIN, f32::MAX);
        for i in &items {
            let r = i.rect;
            if r.center().x < left || r.center().x > right {
                continue;
            }
            if i.far > reach && i.far > ruled {
                if i.ends {
                    // Text next to it, not above or below it.
                    let so_far = hull.union(caption);
                    if r.left() > so_far.right() - 3.0 {
                        right = r.left();
                        continue;
                    }
                    if r.right() < so_far.left() + 3.0 {
                        left = r.right();
                        continue;
                    }
                    break;
                }
                let is_picture = i.drawn && r.height() > 5.0;
                // Under the last line of a table there can be notes, but
                // a picture is another figure.
                if kind == Kind::Table && is_picture && ruled > 0.0 && i.near > ruled {
                    break;
                }
                let most = if is_picture && start.is_none() && r.height() > 40.0 {
                    1.6 * DRAWN_GAP
                } else if is_picture || start.is_none() {
                    DRAWN_GAP
                } else {
                    TEXT_GAP
                };
                if i.near - reach > most {
                    break;
                }
                // The head of the page, or what is at its foot.
                if !i.drawn && i.near - reach > 6.0 && self.is_head_or_foot(r) {
                    break;
                }
            }
            start = start.or(Some(i.near.max(0.0)));
            reach = reach.max(i.far);
            hull = hull.union(r);
        }
        // A single line of text is neither a figure nor a table: it is the
        // head of the page, or its number.
        (hull.height() > 1.5 * self.size).then_some((start?, hull))
    }
}

/// The left and right edge of the column of text around `x`, or that begins
/// at `x`: those that the most lines have in common.
fn column(lines: &[&Line], x: Option<f32>, at_start: bool) -> Option<(f32, f32)> {
    let x = x?;
    // A place can be a little to the left of the text it means, and in a
    // list left of the labels.
    let around = [8.0, 45.0].iter().find_map(|before| {
        let around: Vec<Rect> = lines
            .iter()
            .filter(|l| l.is_prose())
            .map(|l| l.rect)
            .filter(|r| {
                let end = if at_start {
                    r.left() + 8.0
                } else {
                    r.right() + 3.0
                };
                r.left() - before <= x && x <= end
            })
            .collect();
        (!around.is_empty()).then_some(around)
    })?;
    let same = |a: f32, b: f32| (a - b).abs() <= 3.0;
    let shared = |r: &Rect| {
        let mut n = 0;
        for o in &around {
            n += (same(o.left(), r.left()) && same(o.right(), r.right())) as usize;
        }
        n
    };
    // Of as many each, the full lines, not the last ones of paragraphs: the
    // first ones end there as well.
    let ends = |r: &Rect| around.iter().filter(|o| same(o.right(), r.right())).count();
    let best = around.iter().max_by_key(|r| (shared(r), ends(r)))?;
    // Not those of a list, nor of the text beside a figure, if there are lines
    // that go beyond them, and no other column is there.
    let others = |r: &Rect| {
        let there = |o: &Rect| o.left() > best.right() && o.right() < r.right() + 3.0;
        let others = lines.iter().filter(|l| there(&l.rect) && l.is_prose());
        others.count()
    };
    let beyond = |r: &&Rect| {
        r.width() > best.width() + 3.0
            && r.right() > best.right() - 3.0
            && (-3.0..INDENT).contains(&(best.left() - r.left()))
            && shared(r) > 2.max(2 * others(r))
    };
    let wider = around.iter().filter(beyond);
    let best = wider
        .max_by(|a, b| a.width().total_cmp(&b.width()))
        .unwrap_or(best);
    let (left, right) = if shared(best) > 2 {
        (best.left(), best.right())
    } else {
        // Lines that do not end at a common edge.
        (
            around.iter().map(|r| r.left()).fold(f32::MAX, f32::min),
            around.iter().map(|r| r.right()).fold(f32::MIN, f32::max),
        )
    };
    Some((if x < left - 8.0 { x } else { left }, right))
}

/// From where to where the text of a page reaches.
fn extent(lines: &[&Line]) -> Option<(f32, f32)> {
    let mut all = lines.iter().filter(|l| l.is_prose()).peekable();
    all.peek()?;
    Some(all.fold((f32::MAX, f32::MIN), |(l, r), line| {
        (l.min(line.rect.left()), r.max(line.rect.right()))
    }))
}

/// The same where there are no lines of a paragraph, as on a slide: from
/// where most lines begin.
fn extent_of_short(lines: &[&Line]) -> Option<(f32, f32)> {
    let level = || lines.iter().filter(|l| l.is_level()).map(|l| l.rect);
    let shared = |r: &Rect| {
        level()
            .filter(|o| (o.left() - r.left()).abs() < 1.0)
            .count()
    };
    let key = |r: &Rect| (shared(r), -r.left() as i32);
    let left = level().max_by_key(key)?.left();
    let right = level().map(|r| r.right()).fold(f32::MIN, f32::max);
    Some((left, right))
}

/// The lines of a page `height` high without what is at its head and at its
/// foot, which on a slide can be more than there is between them.
fn main_part(lines: &[Line], height: f32) -> Vec<&Line> {
    let main = |l: &&Line| MAIN_PART.contains(&(l.rect.center().y / height));
    let part: Vec<&Line> = lines.iter().filter(main).collect();
    if part.is_empty() {
        return lines.iter().collect();
    }
    if part.iter().any(|l| l.is_prose()) {
        return part;
    }
    // With small margins the last line of the text can be there.
    let size = text_size(&part);
    let is_text = |l: &&Line| l.is_prose() && (l.size - size).abs() < 0.5;
    lines.iter().filter(|l| main(l) || is_text(l)).collect()
}

/// The size most of the text is in.
fn text_size(lines: &[&Line]) -> f32 {
    let mut sizes: Vec<(f32, usize)> = lines.iter().map(|l| (l.size, l.glyphs.len())).collect();
    sizes.sort_by(|a, b| a.0.total_cmp(&b.0));
    let half = sizes.iter().map(|s| s.1).sum::<usize>() / 2;
    let mut seen = 0;
    for (size, n) in sizes {
        seen += n;
        if seen > half {
            return size;
        }
    }
    10.0
}

/// Lines that overlap in height joined into rows, from the top down: for
/// each line the box of its letters and that of all of it.
fn rows(lines: impl Iterator<Item = (Rect, Rect)>) -> Vec<(Rect, Rect)> {
    let mut lines: Vec<(Rect, Rect)> = lines.collect();
    lines.sort_by(|a, b| a.0.top().total_cmp(&b.0.top()));
    let mut rows: Vec<(Rect, Rect)> = Vec::new();
    for (r, full) in lines {
        match rows.last_mut() {
            Some((row, all)) if r.top() < row.bottom() - 1.0 => {
                *row = row.union(r);
                *all = all.union(full);
            }
            _ => rows.push((r, full)),
        }
    }
    rows
}

/// A line whose box is as high as most of its letters.
fn level_off(l: &Line) -> Line {
    let mut l = l.clone();
    if l.is_level() {
        let letters = || l.glyphs.iter().filter(|g| !g.c.is_whitespace());
        let middle = |mut ys: Vec<f32>| {
            ys.sort_by(f32::total_cmp);
            ys.get(ys.len() / 2).copied()
        };
        let top = middle(letters().map(|g| g.rect.top()).collect());
        let bottom = middle(letters().map(|g| g.rect.bottom()).collect());
        if let (Some(top), Some(bottom)) = (top, bottom)
            && top < bottom
        {
            l.rect.min.y = top;
            l.rect.max.y = bottom;
        }
    }
    l
}

/// How many of the characters of a line are in words, not in symbols, and
/// how many there are.
fn count_words(l: &Line) -> (usize, usize) {
    let (mut shown, mut in_words, mut run) = (0, 0, 0);
    let is_letter = |c: char| c.is_alphabetic() && !('\u{1D400}'..='\u{1D7FF}').contains(&c);
    for c in l.glyphs.iter().map(|g| g.c).chain([' ']) {
        if is_cjk(c) {
            shown += 1;
            in_words += 1;
        } else if is_letter(c) {
            shown += 1;
            run += 1;
            continue;
        } else if !c.is_whitespace() {
            shown += 1;
        }
        if run >= 3 {
            in_words += run;
        }
        run = 0;
    }
    (in_words, shown)
}

/// The boxes of the words of a line, and of the symbols in it: of what has
/// no gap in it and is in one size. And of two words with a small gap that
/// are one sign, "arg max".
fn words(l: &Line) -> Vec<Rect> {
    let mut words: Vec<(Rect, usize)> = Vec::new();
    let mut last: Option<Rect> = None;
    for g in &l.glyphs {
        let shown = (!g.c.is_whitespace()).then_some(g.rect);
        let letter = g.c.is_ascii_lowercase() as usize;
        match (shown, last, words.last_mut()) {
            (Some(r), Some(o), Some((word, letters)))
                if r.left() - o.right() < 0.1 * l.size
                    && (r.top() - o.top()).abs() < 0.2 * l.size =>
            {
                *word = word.union(r);
                *letters += letter;
            }
            (Some(r), ..) => words.push((r, letter)),
            _ => {}
        }
        last = shown;
    }
    let is_name = |(_, letters): &(Rect, usize)| *letters == 3;
    let signs = words.windows(2).filter(|w| w.iter().all(is_name));
    let signs = signs.filter(|w| w[1].0.left() - w[0].0.right() < 0.3 * l.size);
    let signs: Vec<Rect> = signs.map(|w| w[0].0.union(w[1].0)).collect();
    words
        .into_iter()
        .map(|(word, _)| word)
        .chain(signs)
        .collect()
}

/// The label of an item that a line begins with, `2.` or `(ii)`, and where
/// the text after it does. That of a bullet and of a note, which has a
/// raised number, is empty. None if the line begins with none of them.
fn item_mark(l: &Line) -> Option<(String, f32)> {
    let mut shown = l.glyphs.iter().filter(|g| !g.c.is_whitespace());
    let mark = shown.next()?;
    // Not the initial of a name.
    let is_initial = mark.c.is_uppercase() && shown.clone().next().is_some_and(|g| g.c == '.');
    if let Some(i) = after_label(&l.glyphs).filter(|_| !is_initial) {
        let label = l.glyphs[..i].iter().map(|g| g.c);
        // All of `2.1.`, not just the first number.
        let more = l.glyphs[i..].iter().map(|g| g.c);
        let more = more.take_while(|&c| c.is_ascii_digit() || ".)]".contains(c));
        let is_apart = l.glyphs[i - 1].c.is_whitespace();
        let label: String = label
            .chain(more.filter(|_| !is_apart))
            .filter(|c| !c.is_whitespace())
            .collect();
        let has_number = label.contains(|c: char| c.is_alphanumeric());
        let label = if has_number { label } else { String::new() };
        return Some((label, l.glyphs[i].rect.left()));
    }
    let is_mark = |c: char| c.is_ascii_digit() || "∗*†‡§¶‖".contains(c);
    let text = shown.find(|g| !is_mark(g.c))?;
    let is_raised = mark.rect.bottom() < text.rect.bottom() - 0.1 * l.size;
    (is_mark(mark.c) && is_raised).then(|| (String::new(), text.rect.left()))
}

/// Whether the label `next` is that of the item after the one with `label`:
/// `2.2.` after `2.1.`, `(iii)` after `(ii)`.
fn follows(label: &str, next: &str) -> bool {
    // What is before the last number in it, that number, and what closes it.
    fn parts(s: &str) -> (&str, &str, &str) {
        let end = s.trim_end_matches(|c: char| !c.is_alphanumeric()).len();
        let in_digits = s[..end].ends_with(|c: char| c.is_ascii_digit());
        let same = |c: char| c.is_alphanumeric() && c.is_ascii_digit() == in_digits;
        let start = s[..end].trim_end_matches(same).len();
        (&s[..start], &s[start..end], &s[end..])
    }
    let ((a, m, x), (b, n, y)) = (parts(label), parts(next));
    let number = |s: &str| s.parse::<u32>().ok();
    let letter = |s: &str| {
        let mut chars = s.chars();
        let first = chars.next()? as u32;
        chars.next().is_none().then_some(first)
    };
    let one_more = |m: Option<u32>, n: Option<u32>| m.is_some_and(|m| n == Some(m.wrapping_add(1)));
    // One of several letters: "iii", "十一".
    let is_written = |s: &str| s.chars().all(|c| "ivxlcIVXLC".contains(c) || is_cjk(c));
    (a, x) == (b, y)
        && (m.is_empty() && n.is_empty()
            || one_more(number(m), number(n))
            || one_more(letter(m), letter(n))
            || m != n && is_written(m) && is_written(n))
}

/// Whether a line starts with the label of an entry: `[12]`, `[Knu84]`.
fn starts_with_label(l: &Line) -> bool {
    let mut shown = l.glyphs.iter().map(|g| g.c).filter(|c| !c.is_whitespace());
    matches!(shown.next(), Some('[' | '［' | '【'))
        && shown.take(16).any(|c| matches!(c, ']' | '］' | '】'))
}

/// Whether a place is called after a theorem or the like, not after a note
/// or an item of a list.
fn is_statement(name: &str) -> bool {
    const OTHERS: [&str; 7] = [
        "hfootnote",
        "mpfootnote",
        "item",
        "enumi",
        "lstnumber",
        "algocf",
        "line",
    ];
    let word = name.split('.').next().unwrap_or("").to_lowercase();
    name.contains('.') && !word.starts_with("footnote") && !OTHERS.contains(&word.as_str())
}

/// Whether a caption is that of an algorithm.
fn is_algorithm(l: &Line) -> bool {
    let words: String = l.glyphs.iter().map(|g| g.c).take(12).collect();
    let words = words.trim_start().to_lowercase();
    words.starts_with("algorithm") || words.starts_with("算法")
}

/// Whether something drawn is a line across, as tables have.
fn is_rule(r: &Rect) -> bool {
    r.height() < 3.0 && r.width() > 40.0
}

/// Whether a line begins like the caption of a part of a figure, `(a)`.
fn is_small_caption(l: &Line) -> bool {
    let mut shown = l.glyphs.iter().map(|g| g.c).filter(|c| !c.is_whitespace());
    shown.next() == Some('(')
        && shown.next().is_some_and(|c| c.is_ascii_lowercase())
        && shown.next() == Some(')')
}

/// The number in the words of a link or at the beginning of a caption: "4.2"
/// in "Figure 4.2b", as the letter says which part of the figure is meant.
fn number_in(words: &str) -> Option<String> {
    let mut parts = words.split(|c: char| !(c.is_ascii_alphanumeric() || ".-".contains(c)));
    let first = parts.find(|w| w.contains(|c: char| c.is_ascii_digit()))?;
    // Without what can be before it, as in "Fig.4": letters, but for those of
    // an appendix.
    let number = first.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let number = if first.len() - number.len() > 2 {
        number
    } else {
        first
    };
    let is_end = |c: char| !c.is_ascii_digit();
    Some(
        number
            .trim_start_matches(['.', '-'])
            .trim_end_matches(is_end)
            .to_owned(),
    )
}

fn number_of_caption(l: &Line) -> Option<String> {
    number_in(&l.glyphs.iter().map(|g| g.c).take(40).collect::<String>())
}

/// Where the words of a caption begin, after its number.
fn start_of_words(l: &Line) -> Option<f32> {
    let mut glyphs = l.glyphs.iter();
    glyphs.find(|g| g.c.is_ascii_digit())?;
    glyphs.find(|g| g.c.is_whitespace())?;
    let first = glyphs.find(|g| !g.c.is_whitespace())?;
    Some(first.rect.left())
}

/// What a line is the caption of, if it begins like one: with "Figure 2"
/// or "表 1".
fn caption_kind(l: &Line) -> Option<Kind> {
    const FIGURE: &[&str] = &[
        "figure",
        "fig",
        "图",
        "圖",
        "図",
        "abbildung",
        "abb",
        "figura",
        "рис",
        "рисунок",
        "scheme",
        "extended data fig",
        "supplementary figure",
    ];
    const TABLE: &[&str] = &[
        "table",
        "tab",
        "表",
        "tabelle",
        "tabla",
        "tableau",
        "tabela",
        "таблица",
        "algorithm",
        "listing",
        "算法",
        "代码",
        "supplementary table",
    ];
    let shown = l.glyphs.iter().map(|g| g.c).take(40).collect::<String>();
    let shown = shown.trim_start();
    let start = shown.to_lowercase();
    let starts = |words: &[&str]| {
        words.iter().any(|w| {
            let Some(rest) = start.strip_prefix(w) else {
                return false;
            };
            // The number comes next, with letters in front in an appendix.
            let rest = rest.trim_start_matches(['.', ' ', '\u{a0}']);
            // TABLE IV: only with capitals is it a number for certain.
            let roman = |c: char| "IVXL".contains(c);
            let last = shown.split([' ', '\u{a0}']).nth(1).unwrap_or_default();
            let last = last.trim_end_matches(['.', ':']);
            if start.len() == shown.len() && !last.is_empty() && last.chars().all(roman) {
                return true;
            }
            let number = rest.trim_start_matches(|c: char| c.is_ascii_alphabetic());
            rest.len() - number.len() <= 2
                && number
                    .trim_start_matches(['.', '-'])
                    .starts_with(|c: char| c.is_ascii_digit())
        })
    };
    if starts(FIGURE) {
        Some(Kind::Figure)
    } else if starts(TABLE) {
        Some(Kind::Table)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Glyph;

    /// What a link without words refers to.
    fn find(page: &Scene, x: Option<f32>, y: Option<f32>, name: &str) -> Option<Found> {
        super::find(page, x, y, name, "")
    }

    /// A line of text at `x`, `y`, set in 10 points.
    fn line(text: &str, x: f32, y: f32) -> Line {
        let place = |i: usize| x + 5.0 * i as f32;
        let glyphs = text.chars().enumerate().map(|(i, c)| Glyph {
            c,
            rect: Rect::from_min_max(pos2(place(i), y), pos2(place(i + 1), y + 10.0)),
        });
        let end = place(text.chars().count());
        Line {
            rect: Rect::from_min_max(pos2(x, y), pos2(end, y + 10.0)),
            glyphs: glyphs.collect(),
            size: 10.0,
            dir: egui::vec2(1.0, 0.0),
            mono: false,
            cjk: false,
            ends_block: true,
        }
    }

    const WORDS: &str = "The quick brown fox jumps over the lazy dog as the page is drawn";

    /// Text down to `y`, one line below the other.
    fn text(from: f32, to: f32) -> Vec<Line> {
        let rows = ((to - from) / 12.0) as usize;
        let mut lines: Vec<Line> = (0..rows)
            .map(|i| line(WORDS, 100.0, from + 12.0 * i as f32))
            .collect();
        for l in &mut lines[..rows - 1] {
            l.ends_block = false;
        }
        lines
    }

    fn found(lines: &[Line], drawn: &[Rect], at: (f32, f32), name: &str) -> Option<Found> {
        let size = egui::vec2(600.0, 800.0);
        let scene = Scene { size, lines, drawn };
        find(&scene, Some(at.0), Some(at.1), name)
    }

    #[test]
    fn names_say_what_is_there() {
        for (name, kind) in [
            ("equation.2.1", Kind::Equation),
            ("AMS.4", Kind::Equation),
            ("figure.caption.3", Kind::Figure),
            ("Fig3", Kind::Figure),
            ("subfigure.1.2", Kind::Figure),
            ("table.1", Kind::Table),
            ("algorithm.1", Kind::Table),
            ("cite.knuth", Kind::Entry),
            ("cite.0@knuth", Kind::Entry),
            ("subsection.1.1", Kind::Heading),
            ("appendix.A", Kind::Heading),
            ("page.7", Kind::Page),
            ("Navigation7", Kind::Page),
            ("theorem.1", Kind::Other),
            ("", Kind::Other),
        ] {
            assert_eq!(kind_of(name), kind, "{name}");
        }
    }

    /// The page of an article in two columns, 612 by 792, with `floats` over
    /// its text.
    fn two_columns(floats: Vec<Line>, from: f32) -> Vec<Line> {
        let mut lines = floats;
        for x in [72.0, 312.0] {
            let row = |i: usize| line(&WORDS[..45], x, from + 12.0 * i as f32);
            lines.extend((0..20).map(row));
        }
        lines
    }

    /// The caption beside a place can be that of the other column.
    #[test]
    fn captions_of_two_columns() {
        let floats = vec![
            line("Table 1: One.", 152.0, 107.0),
            line("a b c d", 170.0, 125.0),
            line("e f g h", 170.0, 137.0),
            line("Table 2: Two, with more words than there", 325.0, 95.0),
            line("is room for on a line", 370.0, 107.0),
            line("a b c d", 410.0, 125.0),
            line("e f g h", 410.0, 137.0),
        ];
        let own = [floats[0].rect, floats[3].rect.union(floats[4].rect)];
        let lines = two_columns(floats, 170.0);
        let size = egui::vec2(612.0, 792.0);
        let page = Scene {
            size,
            lines: &lines,
            drawn: &[],
        };
        for (at, name, own) in [
            ((72.0, 100.0), "table.caption.1", own[0]),
            ((312.0, 88.0), "table.caption.2", own[1]),
            // The names that publishers give.
            ((72.0, 100.0), "Tab1", own[0]),
            ((312.0, 88.0), "Tab2", own[1]),
        ] {
            let f = find(&page, Some(at.0), Some(at.1), name).expect(name);
            assert_eq!(f.mark, Some(own), "{name}");
        }
        // Nor is the text beside it a table.
        let f = find(&page, Some(72.0), Some(100.0), "Par3").expect("found");
        assert_ne!(f.mark, Some(own[1]));
    }

    /// Without text the columns are not to be seen: a figure is under the
    /// place that is at its left edge, over one column or both.
    #[test]
    fn pages_of_figures() {
        let lines = [
            line("Figure 1: One.", 271.0, 200.0),
            line(&WORDS[..60], 118.0, 250.0),
            line("Figure 2: Two, and some words.", 111.0, 440.0),
            line("Figure 3: Three, and some words", 349.0, 490.0),
        ];
        let picture =
            |x: f32, high: f32| Rect::from_min_size(pos2(x, 390.0), egui::vec2(150.0, high));
        let drawn = [
            Rect::from_min_max(pos2(170.0, 100.0), pos2(440.0, 190.0)),
            picture(111.0, 40.0),
            picture(351.0, 90.0),
        ];
        let size = egui::vec2(612.0, 792.0);
        let page = Scene {
            size,
            lines: &lines,
            drawn: &drawn,
        };
        for (i, at) in [(0, (72.0, 95.0)), (3, (312.0, 385.0))] {
            let f = find(&page, Some(at.0), Some(at.1), "figure.caption.1").expect("found");
            assert_eq!(f.mark, Some(lines[i].rect), "{f:?}");
        }
    }

    #[test]
    fn places_that_say_nothing() {
        let lines = text(100.0, 300.0);
        assert_eq!(found(&lines, &[], (100.0, 100.0), "page.3"), None);
        let size = egui::vec2(600.0, 800.0);
        let scene = Scene {
            size,
            lines: &lines,
            drawn: &[],
        };
        assert_eq!(find(&scene, None, Some(100.0), ""), None);
        assert_eq!(find(&scene, Some(100.0), None, "equation.1"), None);
        // An empty page, and a place far below all there is.
        assert_eq!(found(&[], &[], (100.0, 100.0), "figure.1"), None);
        assert_eq!(found(&lines, &[], (100.0, 700.0), "cite.a"), None);
    }

    /// What is there may not be what the name says.
    #[test]
    fn what_is_not_found_is_not_marked() {
        let lines = text(100.0, 300.0);
        let f = found(&lines, &[], (100.0, 158.0), "figure.1").expect("the text there");
        assert_eq!(f.mark, None);
        assert!(f.whole.top() >= 158.0 - 12.0, "{f:?}");
    }

    /// Without a name, what is at the place says what it is.
    #[test]
    fn a_figure_without_a_name() {
        let mut lines = text(100.0, 200.0);
        lines.push(line("Figure 2: What the caption says", 180.0, 330.0));
        lines.extend(text(360.0, 500.0));
        let picture = Rect::from_min_max(pos2(150.0, 210.0), pos2(400.0, 320.0));
        for at in [(180.0, 328.0), (150.0, 210.0)] {
            let f = found(&lines, &[picture], at, "").expect("found");
            assert!(f.is_picture);
            assert_eq!(
                f.mark,
                Some(Rect::from_min_max(pos2(180.0, 330.0), pos2(335.0, 340.0),))
            );
            assert!(f.whole.contains_rect(picture), "{at:?}: {f:?}");
            assert!(f.whole.top() >= 200.0 && f.whole.bottom() <= 350.0, "{f:?}");
            // Between the lines next to it, as wide as the text. A card shows
            // two points more.
            assert!(f.around.width() >= 320.0, "{f:?}");
            let shown = f.around.expand(2.0);
            assert!(shown.top() < 200.0 && shown.bottom() >= 370.0, "{f:?}");
        }
    }

    /// The text that goes around a figure is not of it, nor is it shown when
    /// the pointer is over a link to the figure.
    #[test]
    fn a_figure_in_the_text() {
        // As wide as the figure and its caption leave room for. No line of it
        // is as high as one of the caption.
        let (narrow, half) = (&WORDS[..32], 160.0);
        let right = line(WORDS, 100.0, 0.0).rect.right();
        for on_the_right in [true, false] {
            let (x, beside) = if on_the_right {
                (right - half + 15.0, 100.0)
            } else {
                (100.0, right - half)
            };
            let mut lines = text(100.0, 196.0);
            lines.extend((0..11).map(|i| line(narrow, beside, 198.0 + 12.0 * i as f32)));
            lines.push(line("Figure 1: A wrapped one", x + 5.0, 300.0));
            lines.push(line("with two lines.", x + 5.0, 312.0));
            lines.extend(text(340.0, 480.0));
            let picture = Rect::from_min_max(pos2(x, 206.0), pos2(x + 130.0, 290.0));
            let f = found(&lines, &[picture], (x, 206.0), "figure.caption.1").expect("found");
            let mark = f.mark.expect("marked");
            assert_eq!(mark.y_range(), egui::Rangef::new(300.0, 322.0), "{f:?}");
            let own = picture.union(mark);
            assert!(own.expand(4.0).contains_rect(f.whole), "{f:?}");
            assert!((f.around.center().x - own.center().x).abs() < 4.0, "{f:?}");
        }
    }

    /// What a link refers to is in the middle of what is shown, with as much
    /// text above it as below.
    #[test]
    fn it_is_in_the_middle() {
        let mut lines = text(100.0, 220.0);
        let equation = [line("a = b + c", 240.0, 237.0), line("(1)", 440.0, 237.0)];
        lines.extend(equation);
        lines.extend(text(254.0, 400.0));
        let edges: Vec<f32> = lines
            .iter()
            .flat_map(|l| [l.rect.top() + 0.1, l.rect.bottom() - 0.1])
            .collect();
        let f = found(&lines, &[], (130.0, 230.0), "equation.1").expect("found");
        let off = |f: &Found| f.around.center() - f.whole.center();
        assert!(off(&f).y.abs() <= 2.0, "{f:?}");
        // Not less than the next line on both sides, and no line in half.
        assert!(f.around.top() < 210.0 && f.around.bottom() > 263.0, "{f:?}");
        for y in [f.around.top() - 2.0, f.around.bottom() + 2.0] {
            let rows = edges.chunks(2);
            assert!(
                !rows.into_iter().any(|r| (r[0]..r[1]).contains(&y)),
                "{f:?}"
            );
        }

        // At the foot of the text, with as much of the margin.
        let mut lines = text(100.0, 700.0);
        lines.push(line("1 A note at the foot of the page.", 100.0, 718.0));
        let f = found(&lines, &[], (100.0, 717.0), "Hfootnote.1").expect("found");
        assert!(off(&f).y.abs() <= 2.0, "{f:?}");
        assert!(f.around.top() < 690.0 && f.around.bottom() > 740.0, "{f:?}");

        // One of two pictures side by side: without the other, as far as the
        // lines above and below are there from their beginning.
        let mut lines = text(100.0, 200.0);
        let right = lines[0].rect.right();
        let boxes = [(100.0, 250.0), (right - 150.0, right)];
        let boxes = boxes.map(|(l, r)| Rect::from_x_y_ranges(l..=r, 210.0..=320.0));
        lines.push(line("Figure 1: Left", 140.0, 330.0));
        lines.push(line("Figure 2: Right", right - 110.0, 330.0));
        lines.extend(text(360.0, 500.0));
        for own in boxes {
            let at = (own.left(), 210.0);
            let f = found(&lines, &boxes, at, "figure.caption.1").expect("found");
            assert!(off(&f).y.abs() <= 2.0, "{f:?}");
            assert!(f.around.contains_rect(own), "{f:?}");
            assert_eq!(f.around.left(), 100.0, "{f:?}");
            if own == boxes[0] {
                assert!(off(&f).x.abs() <= 2.0, "{f:?}");
                assert!(!f.around.intersects(boxes[1]), "{f:?}");
            } else {
                assert!(f.around.right() >= right, "{f:?}");
            }
        }
        // One a little on one side, with all of the text next to it.
        let mut lines = text(100.0, 200.0);
        lines.push(line("Figure 1: One", 190.0, 330.0));
        lines.extend(text(360.0, 500.0));
        let picture = Rect::from_x_y_ranges(130.0..=(right - 70.0), 210.0..=320.0);
        let f = found(&lines, &[picture], (130.0, 210.0), "figure.caption.1").expect("found");
        assert!(off(&f).length() <= 2.0, "{f:?}");
        assert!(
            f.around.left() <= 100.0 && f.around.right() >= right,
            "{f:?}"
        );
    }

    /// The same in another size.
    fn sized(text: &str, x: f32, y: f32, size: f32) -> Line {
        let mut l = line(text, 0.0, 0.0);
        let scale = |r: Rect| (r * (size / 10.0)).translate(egui::vec2(x, y));
        for g in &mut l.glyphs {
            g.rect = scale(g.rect);
        }
        l.rect = scale(l.rect);
        l.size = size;
        l
    }

    fn mark(lines: &[Line], drawn: &[Rect], at: (f32, f32), name: &str) -> Rect {
        let f = found(lines, drawn, at, name).expect(name);
        f.mark.expect(name)
    }

    /// Text at the top and at the foot of the page, and `rows` between them.
    fn between(rows: Vec<Line>) -> Vec<Line> {
        let mut lines = text(100.0, 200.0);
        lines.extend(rows);
        lines.extend(text(400.0, 500.0));
        lines
    }

    /// The limits of a sum are of its row, whatever font its sign is in.
    #[test]
    fn limits_belong_to_their_sum() {
        for sign in [10.0, 14.3] {
            let row = |y: f32, number: &str| {
                vec![
                    sized("n", 318.0, y - 11.0, 7.0),
                    line("S =", 295.0, y),
                    sized("∑", 319.75 - 0.25 * sign, y, sign),
                    line("x", 330.0, y),
                    line(number, 405.0, y),
                    sized("i=1", 314.5, y + 15.0, 7.0),
                ]
            };
            let lines = between([row(230.0, "(1)"), row(267.0, "(2)")].concat());
            let first = mark(&lines, &[], (405.0, 215.0), "equation.0.1");
            assert_eq!(first.y_range(), egui::Rangef::new(219.0, 252.0), "{sign}");
            let second = mark(&lines, &[], (405.0, 255.0), "equation.0.2");
            assert_eq!(second.y_range(), egui::Rangef::new(256.0, 289.0), "{sign}");
        }
    }

    /// An equation is not text because of the words in it.
    #[test]
    fn equations_of_words() {
        let words = "output = activation of the weight times input";
        let lines = between(vec![
            line(words, 120.0, 230.0),
            line("(1)", 405.0, 230.0),
            line(words, 120.0, 270.0),
            line("(2)", 405.0, 283.0),
        ]);
        let first = mark(&lines, &[], (120.0, 225.0), "equation.0.1");
        assert_eq!(
            first,
            Rect::from_min_max(pos2(120.0, 230.0), pos2(420.0, 240.0))
        );
        let second = mark(&lines, &[], (120.0, 265.0), "equation.0.2");
        assert_eq!(
            second,
            Rect::from_min_max(pos2(120.0, 270.0), pos2(420.0, 293.0))
        );
        // Nor is text an equation because it ends with a number, however
        // wide the gaps in it are.
        let mut text = text(100.0, 200.0);
        let end = text.len();
        text.push(line("As it is said above in equation (1)", 100.0, 196.0));
        let mut wider = 0.0;
        for g in &mut text[end].glyphs {
            g.rect = g.rect.translate(egui::vec2(wider, 0.0));
            wider += if g.c == ' ' { 20.0 } else { 0.0 };
        }
        text[end].rect.max.x += wider;
        let size = egui::vec2(600.0, 800.0);
        let page = Scene {
            size,
            lines: &text,
            drawn: &[],
        };
        assert!(View::of_column(&page, &text, 100.0, 420.0).is_body[end]);
    }

    /// Notes and the items of a list can follow one another without a gap.
    #[test]
    fn one_note_and_one_item() {
        let note = |number: &str, y: f32| {
            let mut l = line(&format!("{number}A note here."), 110.0, y);
            l.glyphs[0].rect.max.y -= 3.0;
            l
        };
        let rows = vec![
            note("1", 230.0),
            note("2", 242.0),
            line("1. One item.", 115.0, 300.0),
            line(
                "2. Another one that goes on, with (2) of them, to the end",
                115.0,
                312.0,
            ),
            line("of the next line.", 130.0, 324.0),
            line(WORDS, 100.0, 336.0),
        ];
        let mut lines = between(rows);
        let start = text(100.0, 200.0).len();
        for i in [0, 2, 3, 4] {
            lines[start + i].ends_block = false;
        }
        for (at, name, from, to) in [
            ((110.0, 228.0), "Hfootnote.1", 230.0, 240.0),
            ((110.0, 241.0), "Hfootnote.2", 242.0, 252.0),
            ((115.0, 298.0), "Item.1", 300.0, 310.0),
            ((115.0, 311.0), "Item.2", 312.0, 334.0),
        ] {
            let r = mark(&lines, &[], at, name);
            assert_eq!(r.y_range(), egui::Rangef::new(from, to), "{name}");
        }
    }

    /// A slide: the place of a label is where it is, for a caption just
    /// below it, and there is something in small letters at the foot.
    #[test]
    fn labels_on_a_slide() {
        let size = egui::vec2(363.0, 272.0);
        let find = |lines: &[Line], drawn: &[Rect], x: f32, y: f32, name: &str| {
            let scene = Scene { size, lines, drawn };
            find(&scene, Some(x), Some(y), name).and_then(|f| f.mark)
        };
        let picture = Rect::from_min_max(pos2(210.0, 80.0), pos2(320.0, 170.0));
        let lines = [
            line("Table 1: One", 60.0, 100.0),
            line("Aa Bb", 75.0, 120.0),
            line("Cc Dd", 75.0, 132.0),
            line("Figure 1: Two", 230.0, 180.0),
        ];
        let table = find(&lines, &[picture], 20.0, 119.0, "tab%3Aa");
        assert_eq!(table, Some(lines[0].rect));
        let figure = find(&lines, &[picture], 190.0, 199.0, "fig%3Aa");
        assert_eq!(figure, Some(lines[3].rect));
        let foot = "The author and the title of the talk";
        let lines = [
            line("a = b", 160.0, 100.0),
            line("(1)", 320.0, 100.0),
            line("c = d", 160.0, 140.0),
            line("(2)", 320.0, 140.0),
            sized(foot, 10.0, 262.0, 6.0),
            sized("3 / 9", 345.0, 262.0, 6.0),
        ];
        for (y, name) in [(108.0, "eq%3Aa"), (148.0, "eq%3Ab")] {
            let top = y - 8.0;
            let all = Rect::from_min_max(pos2(160.0, top), pos2(335.0, top + 10.0));
            assert_eq!(find(&lines, &[], 185.0, y, name), Some(all));
        }
    }

    /// A figure over both columns whose caption is a short one at the left.
    #[test]
    fn pictures_side_by_side_over_both_columns() {
        let mut lines = vec![line("Figure 1: Results", 100.0, 200.0)];
        lines.extend(text(230.0, 700.0));
        for mut l in text(230.0, 700.0) {
            l.rect = l.rect.translate(egui::vec2(340.0, 0.0));
            for g in &mut l.glyphs {
                g.rect = g.rect.translate(egui::vec2(340.0, 0.0));
            }
            lines.push(l);
        }
        let picture = |x: f32| Rect::from_min_size(pos2(x, 90.0), egui::vec2(200.0, 100.0));
        let drawn = [picture(150.0), picture(500.0)];
        let whole = |lines: &[Line]| {
            let size = egui::vec2(860.0, 800.0);
            let scene = Scene {
                size,
                lines,
                drawn: &drawn,
            };
            find(&scene, Some(100.0), Some(85.0), "figure.caption.1").map(|f| f.whole)
        };
        let all = Rect::from_min_max(pos2(100.0, 90.0), pos2(700.0, 210.0));
        assert_eq!(whole(&lines), Some(all));
        // Not that of the other column.
        lines.push(line("Figure 2: Others", 440.0, 203.0));
        assert_eq!(whole(&lines).map(|r| r.right()), Some(350.0));
    }

    /// The rows of a diagram are held together by its arrows.
    #[test]
    fn a_numbered_diagram() {
        let mut rows = vec![line("(1)", 405.0, 270.0)];
        for y in [230.0, 270.0, 310.0] {
            rows.extend([line("A", 230.0, y), line("B", 270.0, y)]);
        }
        let lines = between(rows);
        let arrow = |y: f32| Rect::from_min_max(pos2(231.0, y), pos2(234.0, y + 25.0));
        let r = mark(
            &lines,
            &[arrow(242.0), arrow(282.0)],
            (230.0, 265.0),
            "equation.0.1",
        );
        assert_eq!(
            r,
            Rect::from_min_max(pos2(230.0, 230.0), pos2(420.0, 320.0))
        );
        // But not by a frame.
        let frame = Rect::from_min_max(pos2(95.0, 225.0), pos2(425.0, 325.0));
        let r = mark(&lines, &[frame], (230.0, 265.0), "equation.0.1");
        assert_eq!(r.y_range(), egui::Rangef::new(270.0, 280.0));
    }

    /// The lines of an item can begin like a label, and those of a theorem
    /// where its head does.
    #[test]
    fn lines_that_begin_like_a_label() {
        let full = |text: &str| format!("{text} {}", &WORDS[text.chars().count() + 1..]);
        let rows = |first: &str, next: &str| {
            let mut rows = vec![
                line(&full(first), 100.0, 230.0),
                line(&full("al. (2015) before others"), 100.0, 242.0),
                line(&full("2017) of it. And that"), 100.0, 254.0),
                line("so. We do it.", 100.0, 266.0),
                line(next, 100.0, 278.0),
            ];
            for l in &mut rows {
                l.ends_block = false;
            }
            between(rows)
        };
        for (first, next) in [
            ("1. The one who was", "2. The next."),
            ("(ii) The one who was", "(iii) The next."),
            ("2.9. The one who was", "2.10. The next."),
            ("Fact 1. The one who was", "Fact 2. The next."),
            ("1.1 Fact. The one who was", "1.2 Fact. The next."),
        ] {
            let r = mark(&rows(first, next), &[], (100.0, 228.0), "Item.1");
            assert_eq!(r.y_range(), egui::Rangef::new(230.0, 276.0), "{first}");
        }
        let label = |l: &str| {
            item_mark(&line(&format!("{l} The text"), 0.0, 0.0))
                .expect(l)
                .0
        };
        for (one, next) in [("a)", "b)"), ("•", "•"), ("(iv)", "(v)"), ("一、", "二、")] {
            assert!(follows(&label(one), &label(next)), "{next}");
        }
    }

    /// Few words after an equation are text, whatever they are, and so are
    /// those before it.
    #[test]
    fn short_text_beside_an_equation() {
        let lines = between(vec![
            line("If n > 0,", 100.0, 214.0),
            line("a = b + c", 230.0, 230.0),
            line("(1)", 405.0, 230.0),
            line("as n → ∞.", 100.0, 246.0),
        ]);
        let r = mark(&lines, &[], (230.0, 225.0), "equation.0.1");
        assert_eq!(
            r,
            Rect::from_min_max(pos2(230.0, 230.0), pos2(420.0, 240.0))
        );
    }

    /// The limit is under both words of "arg max", and one between two rows
    /// can be that over the sum in the second.
    #[test]
    fn limits_of_the_row_above_and_below() {
        let mut max = line("y = arg max f", 250.0, 230.0);
        // The gap in it is a small one.
        for g in &mut max.glyphs[8..] {
            g.rect = g.rect.translate(egui::vec2(-3.0, 0.0));
        }
        let lines = between(vec![
            max,
            line("(1)", 405.0, 230.0),
            sized("x∈X", 280.75, 242.0, 7.0),
            line("z = x", 250.0, 256.0),
            line("(2)", 405.0, 256.0),
        ]);
        let first = mark(&lines, &[], (250.0, 225.0), "equation.0.1");
        assert_eq!(first.y_range(), egui::Rangef::new(230.0, 249.0));
        let second = mark(&lines, &[], (250.0, 250.0), "equation.0.2");
        assert_eq!(second.y_range(), egui::Rangef::new(256.0, 266.0));
        let rows = |limit: &str, y: f32| {
            between(vec![
                line("x = max y", 250.0, 230.0),
                line("(1)", 405.0, 230.0),
                sized(limit, 277.5 - 1.75 * limit.chars().count() as f32, y, 7.0),
                line("z =", 250.0, 256.0),
                sized("∑", 274.0, 256.0, 14.0),
                line("(2)", 405.0, 256.0),
            ])
        };
        for (lines, end) in [(rows("n", 247.0), 240.0), (rows("i=1", 246.0), 253.0)] {
            let r = mark(&lines, &[], (250.0, 225.0), "equation.0.1");
            assert_eq!(r.bottom(), end);
        }
    }

    /// The number of a slide is right of those of the equations on it.
    #[test]
    fn a_slide_with_a_number() {
        let lines = [
            line("a + b = c", 152.0, 80.0),
            line("(1)", 320.0, 80.0),
            sized("n", 183.0, 108.0, 8.0),
            line("x =", 157.0, 119.0),
            sized("∑", 177.0, 116.0, 14.0),
            line("i", 195.0, 119.0),
            line("(2)", 320.0, 119.0),
            sized("i=1", 178.0, 135.0, 8.0),
            line("z = 2", 157.0, 171.0),
            line("(3)", 320.0, 171.0),
            line("where it is so.", 28.0, 195.0),
            sized("8 / 12", 342.0, 264.0, 6.0),
        ];
        let size = egui::vec2(363.0, 272.0);
        let page = Scene {
            size,
            lines: &lines,
            drawn: &[],
        };
        for (at, name, own) in [
            ((152.0, 88.0), "eq%3Aa", 0..2),
            ((198.0, 127.0), "eq%3Ab", 2..8),
            ((183.0, 178.0), "eq%3Ac", 8..10),
        ] {
            let f = find(&page, Some(at.0), Some(at.1), name).expect(name);
            let own = lines[own].iter().map(|l| l.rect).reduce(Rect::union);
            assert_eq!(f.mark, own, "{name}");
        }
    }

    /// Where the margins are small, text can be close to the edge of a page.
    #[test]
    fn a_short_page_with_small_margins() {
        let lines = [
            line(WORDS, 40.0, 40.0),
            line("a = b", 180.0, 60.0),
            line("(1)", 345.0, 60.0),
        ];
        let r = mark(&lines, &[], (180.0, 55.0), "equation.0.1");
        assert_eq!(r, Rect::from_min_max(pos2(180.0, 60.0), pos2(360.0, 70.0)));
        // A note is there as well.
        let note = sized("A note on it.", 40.0, 755.0, 8.0);
        let lines = [line("a = b", 180.0, 60.0), line("(1)", 345.0, 60.0), note];
        let r = mark(&lines, &[], (40.0, 752.0), "Hfootnote.1");
        assert_eq!(r, lines[2].rect);
    }

    /// A picture that is wider than its caption, and one beside it that has
    /// a caption of its own, are not parts of a figure over both columns.
    #[test]
    fn a_picture_wider_than_its_caption() {
        let find = |lines: &[Line], drawn: &[Rect], at: (f32, f32)| {
            let size = egui::vec2(612.0, 792.0);
            let page = Scene { size, lines, drawn };
            let f = find(&page, Some(at.0), Some(at.1), "figure.caption.2").expect("found");
            (f.mark, f.whole)
        };
        let picture = Rect::from_min_max(pos2(71.0, 206.0), pos2(284.0, 319.0));
        let caption = [
            line(&format!("Figure 2: {}", &WORDS[..25]), 90.0, 333.0),
            line(&WORDS[..35], 90.0, 344.0),
            line("the end.", 157.0, 355.0),
        ];
        let mark = caption
            .iter()
            .map(|l| l.rect)
            .fold(caption[0].rect, Rect::union);
        let wide = line(&format!("Figure 1: {}", &WORDS[..46]), 166.0, 181.0);
        let lines = [vec![wide], caption.to_vec()].concat();
        let found = find(&lines, &[picture], (54.0, 200.0));
        assert_eq!(found, (Some(mark), picture.union(mark)));
        // The one beside it has its caption above it.
        let mut lines = two_columns(caption.to_vec(), 380.0);
        lines.push(line("Figure 3: Another", 390.0, 190.0));
        let beside = picture.translate(egui::vec2(249.0, 0.0));
        let found = find(&lines, &[picture, beside], (72.0, 200.0));
        assert_eq!(found, (Some(mark), picture.union(mark)));
    }

    #[test]
    fn numbers_in_words() {
        for (words, number) in [
            ("4", Some("4")),
            ("Figure 4.2b", Some("4.2")),
            ("Fig.\u{a0}4(a)", Some("4")),
            ("Fig.4", Some("4")),
            ("图4-2", Some("4-2")),
            ("Figure 4: The 2 of them", Some("4")),
            ("Table A.1.", Some("A.1")),
            ("S3", Some("S3")),
            ("there", None),
            ("", None),
        ] {
            assert_eq!(number_in(words).as_deref(), number, "{words}");
        }
    }

    /// All captions in one figure have the same place: the link says which
    /// one of them it is.
    #[test]
    fn the_number_a_link_says() {
        let left = Rect::from_min_max(pos2(110.0, 210.0), pos2(240.0, 320.0));
        let right = left.translate(egui::vec2(170.0, 0.0));
        let one = line("Figure 1: One", 140.0, 330.0);
        let place = |lines: &[Line], drawn: &[Rect], text: &str| {
            let size = egui::vec2(600.0, 800.0);
            let scene = Scene { size, lines, drawn };
            let f = super::find(&scene, Some(100.0), Some(205.0), "figure.caption.1", text);
            let f = f.expect("found");
            assert!(f.around.contains_rect(f.whole), "{f:?}");
            (f.mark.expect("marked"), f.whole)
        };
        let two = line("Figure 2: Two", 310.0, 330.0);
        let lines = between(vec![one.clone(), two.clone()]);
        let drawn = [left, right];
        for (text, caption, picture) in [
            ("1", &one, left),
            ("Figure 2", &two, right),
            ("2a", &two, right),
            // It can be that of something else, or none.
            ("3", &one, left),
            ("there", &one, left),
        ] {
            let own = (caption.rect, picture.union(caption.rect));
            assert_eq!(place(&lines, &drawn, text), own, "{text}");
        }
        // One below the other.
        let below = line("Figure 2: Two", 140.0, 385.0);
        let drawn = [left, Rect::from_x_y_ranges(110.0..=240.0, 345.0..=378.0)];
        let mut lines = text(100.0, 200.0);
        lines.extend([one.clone(), below.clone()]);
        lines.extend(text(410.0, 500.0));
        assert_eq!(place(&lines, &drawn, "2").0, below.rect);
        // A table next to the picture, with its caption at the top.
        let mut rows = vec![one.clone(), line("Table 1: Some numbers", 290.0, 210.0)];
        rows.extend((0..3).map(|i| line("a b c d", 325.0, 230.0 + 12.0 * i as f32)));
        rows[0] = line("Figure 3: One", 140.0, 330.0);
        let lines = between(rows.clone());
        assert_eq!(place(&lines, &[left], "3").0, rows[0].rect);
        assert_eq!(place(&lines, &[left], "1").0, rows[1].rect);
        // The text says the same number, far from there, also where a line
        // of it begins.
        let mut lines = between(vec![one.clone(), two]);
        lines.push(line("Figure 3 shows them all", 100.0, 496.0));
        lines.push(line("Table 3 shows the same, but for the", 100.0, 520.0));
        assert_eq!(place(&lines, &[left, right], "3").0, one.rect);
    }

    /// A figure in the middle of the page is shown with the lines above and
    /// below it, from where they begin, whatever else is on the page.
    #[test]
    fn what_most_lines_of_a_page_are() {
        let item = |i: usize| line(&WORDS[..58], 130.0, 100.0 + 12.0 * i as f32);
        // The text beside a figure.
        let beside = |i: usize| line(&WORDS[..38], 100.0, 100.0 + 12.0 * i as f32);
        let kinds: [&dyn Fn(usize) -> Line; 2] = [&item, &beside];
        for (i, kind) in kinds.into_iter().enumerate() {
            let mut lines: Vec<Line> = (0..16).map(kind).collect();
            lines.push(line(WORDS, 100.0, 300.0));
            lines.push(line(&WORDS[..30], 100.0, 312.0));
            lines.push(line("Figure 1: One", 227.5, 430.0));
            lines.push(line(&WORDS[..61], 115.0, 455.0));
            lines.push(line(WORDS, 100.0, 467.0));
            let picture = Rect::from_min_max(pos2(200.0, 330.0), pos2(320.0, 420.0));
            let f = found(&lines, &[picture], (200.0, 330.0), "figure.caption.1").expect("found");
            assert_eq!(f.around.x_range(), egui::Rangef::new(100.0, 420.0), "{i}");
            // With three lines as wide as the text, that is the column: the
            // line below an equation is not of it, and its number is.
            let rows = [
                line(&WORDS[..61], 115.0, 455.0),
                line(WORDS, 100.0, 467.0),
                line("the end of it.", 100.0, 479.0),
                line("a = b", 247.0, 500.0),
                line("(1)", 405.0, 500.0),
                line("where a is that of it.", 100.0, 518.0),
                line(WORDS, 100.0, 540.0),
            ];
            let equation = rows[3].rect.union(rows[4].rect);
            let mut lines: Vec<Line> = (0..16).map(kind).collect();
            lines.extend(rows);
            lines.push(line(WORDS, 100.0, 552.0));
            if i == 1 {
                lines.push(line("Figure 1: With a caption", 299.0, 200.0));
            }
            assert_eq!(
                mark(&lines, &[], (247.0, 492.0), "equation.1"),
                equation,
                "{i}"
            );
        }
        // A paragraph and an equation: its first line is set in.
        let lines = [
            line(&WORDS[..61], 115.0, 100.0),
            line("the end of it:", 100.0, 112.0),
            line("a = b", 247.0, 135.0),
            line("(1)", 405.0, 135.0),
        ];
        let f = found(&lines, &[], (100.0, 127.0), "equation.1").expect("found");
        assert_eq!(f.around.x_range(), egui::Rangef::new(100.0, 420.0));
    }

    /// The text beside a figure is another column if there is much of it.
    #[test]
    fn a_wide_caption_over_two_columns() {
        let mut lines: Vec<Line> = (0..4)
            .map(|i| {
                line(
                    &[WORDS, &WORDS[..29]].concat(),
                    72.0,
                    100.0 + 12.0 * i as f32,
                )
            })
            .collect();
        lines = two_columns(lines, 170.0);
        lines.extend([line("a = b", 170.0, 420.0), line("(1)", 282.0, 420.0)]);
        lines.push(line(&WORDS[..45], 312.0, 420.0));
        let own = Rect::from_min_max(pos2(170.0, 420.0), pos2(297.0, 430.0));
        assert_eq!(mark(&lines, &[], (72.0, 412.0), "equation.1"), own);
    }

    /// A figure narrower than the page, over both of its columns.
    #[test]
    fn a_figure_in_the_middle_of_two_columns() {
        let caption = line("Figure 1: Over both of them", 237.0, 140.0);
        let lines = two_columns(vec![caption], 170.0);
        let picture = Rect::from_min_max(pos2(200.0, 60.0), pos2(409.0, 130.0));
        let size = egui::vec2(612.0, 792.0);
        let page = Scene {
            size,
            lines: &lines,
            drawn: &[picture],
        };
        let f = find(&page, Some(72.0), Some(55.0), "figure.caption.1").expect("found");
        assert_eq!(f.around.x_range(), egui::Rangef::new(72.0, 537.0), "{f:?}");
    }

    /// The lines of a slide are short: a figure in the middle of it is not
    /// on one side.
    #[test]
    fn a_figure_on_a_slide() {
        let lines = [
            line("Some words about it.", 28.0, 60.0),
            line("Figure 1: One", 149.0, 180.0),
        ];
        let picture = Rect::from_min_max(pos2(112.0, 85.0), pos2(251.0, 172.0));
        let size = egui::vec2(363.0, 273.0);
        let page = Scene {
            size,
            lines: &lines,
            drawn: &[picture],
        };
        let f = find(&page, Some(112.0), Some(85.0), "figure.1").expect("found");
        assert_eq!(f.around.left(), 28.0, "{f:?}");
        assert!((f.around.center().x - f.whole.center().x).abs() < 1.0);
    }

    /// Nothing of the column before it is shown with a source, but the sign
    /// that it has in a talk.
    #[test]
    fn what_is_left_of_a_source() {
        let source = |i: usize| line(&WORDS[..45], 332.0, 100.0 + 12.0 * i as f32);
        let mut lines: Vec<Line> = (0..9).map(source).collect();
        for l in lines.iter_mut().skip(2).step_by(3) {
            l.ends_block = true;
        }
        let f = found(&lines, &[], (312.0, 133.0), "cite.a").expect("found");
        assert_eq!(f.around.left(), 332.0, "{f:?}");
        let sign = Rect::from_min_size(pos2(315.0, 137.0), egui::vec2(10.0, 11.0));
        let f = found(&lines, &[sign], (332.0, 133.0), "cite.a").expect("found");
        assert_eq!(f.around.left(), 315.0, "{f:?}");
    }

    /// Where two rows touch, or nearly do, neither is cut.
    #[test]
    fn rows_that_touch() {
        for gap in [0.0, 1.0, 2.0, 5.0] {
            let rows = [(6.0, 16.0), (16.0 + gap, 26.0 + gap)];
            let ends = Ends::new(rows.into_iter(), 100.0);
            // Two points more are shown.
            let foot = ends.least() + 2.0;
            assert!(
                (16.0..=16.0 + gap.max(2.0)).contains(&foot),
                "{gap}: {foot}"
            );
        }
    }

    /// Of captions side by side that end at one height, the first line of one
    /// is beside the second one of another.
    #[test]
    fn captions_that_end_at_one_height() {
        let rows = vec![
            line("Figure 1: One.", 130.0, 342.0),
            line("Figure 2: With more", 290.0, 330.0),
            line("than one line.", 290.0, 342.0),
        ];
        let own = [rows[0].rect, rows[1].rect.union(rows[2].rect)];
        let lines = between(rows);
        let left = Rect::from_min_max(pos2(100.0, 230.0), pos2(230.0, 334.0));
        let right = Rect::from_min_max(pos2(275.0, 220.0), pos2(405.0, 322.0));
        for (at, own) in [((165.0, 338.0), own[0]), ((340.0, 326.0), own[1])] {
            assert_eq!(mark(&lines, &[left, right], at, "figure.1"), own);
        }
    }

    /// The lines of a caption can begin below its words, in a figure that is
    /// narrower than half of the text.
    #[test]
    fn a_hanging_caption() {
        let rows = vec![
            line("Figure 1: You see very", 100.0, 330.0),
            line("much of it there", 150.0, 342.0),
            line("again.", 150.0, 354.0),
        ];
        let own = rows[0].rect.union(rows[1].rect).union(rows[2].rect);
        let picture = Rect::from_min_max(pos2(100.0, 220.0), pos2(230.0, 320.0));
        let lines = between(rows);
        assert_eq!(mark(&lines, &[picture], (100.0, 216.0), "figure.1"), own);
    }

    /// Chinese is set with more space between the lines.
    #[test]
    fn a_caption_with_wide_line_spacing() {
        let rows = vec![
            line(&format!("Figure 1: {}", &WORDS[..54]), 100.0, 330.0),
            line("the end of it.", 100.0, 346.2),
        ];
        let own = rows[0].rect.union(rows[1].rect);
        let picture = Rect::from_min_max(pos2(200.0, 220.0), pos2(320.0, 320.0));
        let lines = between(rows);
        assert_eq!(mark(&lines, &[picture], (260.0, 326.0), "figure.1"), own);
    }
}
