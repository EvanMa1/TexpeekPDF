//! The text and the links of a page, and what is selected of the text.
//!
//! Kept free of PDF and widget types, so that it can be tested directly.
//! All positions are in points from the top left corner of the page as it
//! is shown.

use std::collections::HashMap;
use std::sync::Arc;

use egui::{Pos2, Rect, Vec2};
use unicode_normalization::char::decompose_compatible;

use crate::outline::Target;

/// One character and the box it is drawn in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glyph {
    pub c: char,
    pub rect: Rect,
}

/// A line of text, as it is read.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub rect: Rect,
    pub glyphs: Vec<Glyph>,
    /// The size of the font most of it is in.
    pub size: f32,
    /// The direction it runs in, as a unit vector (see [`direction`]).
    pub dir: Vec2,
    /// Whether it is set in a typewriter font, as code is.
    pub mono: bool,
    /// Whether the paragraph it is in is Chinese or Japanese, which is
    /// written without spaces.
    pub cjk: bool,
    /// Whether the block of text it is in (a paragraph, a heading, a cell)
    /// ends with it.
    pub ends_block: bool,
}

/// Where a link leads.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkTo {
    /// A place in the document.
    Place(Target),
    /// A web page or another address outside the document.
    Uri(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub rect: Rect,
    pub to: LinkTo,
    /// The name of the place in the document, if it has one: LaTeX says
    /// what is there with it, as in `equation.2.1`.
    pub name: String,
}

/// The text of a page, in reading order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageContent {
    pub lines: Vec<Line>,
}

/// A place in the text of a page: before glyph `glyph` of line `line`, or
/// after the line's last glyph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Cursor {
    pub line: usize,
    pub glyph: usize,
}

impl Line {
    pub fn is_level(&self) -> bool {
        self.dir.x > 0.98
    }

    /// How high the letters are.
    fn thickness(&self) -> f32 {
        if self.is_level() {
            return self.rect.height();
        }
        self.glyphs
            .iter()
            .map(|g| g.rect.width().max(g.rect.height()))
            .fold(0.0, f32::max)
    }

    fn has_size_of(&self, other: &Line) -> bool {
        (self.size - other.size).abs() <= 0.05 * self.size
    }

    /// Whether the two are parts of one row, side by side.
    pub fn is_beside(&self, other: &Line) -> bool {
        let (a, b) = (self.rect.y_range(), other.rect.y_range());
        let shared = a.max.min(b.max) - a.min.max(b.min);
        self.is_level() && other.is_level() && shared > 0.5 * a.span().min(b.span())
    }

    /// Whether it is the kind of line a paragraph consists of: level, some
    /// words long, and without the leader or the wide gap that an entry of
    /// a table of contents has before the page number.
    pub fn is_prose(&self) -> bool {
        let shown = || self.glyphs.iter().filter(|g| !g.c.is_whitespace());
        let mut pairs = shown().zip(shown().skip(1));
        let gap = pairs.any(|(a, b)| b.rect.min.x - a.rect.max.x > 3.0 * self.size);
        self.is_level() && self.rect.width() > 10.0 * self.size && !gap && !self.has_leader()
    }

    /// Whether there is a row of dots in it.
    fn has_leader(&self) -> bool {
        let mut dots = 0;
        let mut shown = self.glyphs.iter().filter(|g| !g.c.is_whitespace());
        shown.any(|g| {
            dots = if g.c == '.' { dots + 1 } else { 0 };
            dots > 4
        })
    }

    /// The box to mark for `glyphs` of this line.
    fn band(&self, glyphs: &[Glyph]) -> Rect {
        let mut r = glyphs.iter().fold(Rect::NOTHING, |r, g| r.union(g.rect));
        // On a level line, as high as the line: an even band, whatever the
        // letters are.
        if self.is_level() {
            r.min.y = self.rect.min.y;
            r.max.y = self.rect.max.y;
        }
        r
    }

    /// The glyph a point is before, going along the line.
    fn glyph_at(&self, p: Pos2) -> usize {
        let dir = self.dir;
        let along = |q: Pos2| q.to_vec2().dot(dir);
        let at = along(p);
        self.glyphs
            .iter()
            .position(|g| along(g.rect.center()) > at)
            .unwrap_or(self.glyphs.len())
    }
}

/// The direction the line of `glyphs` runs in, as a unit vector: along x
/// for ordinary text, another way for turned text. `ahead` is the way its
/// letters stand, along their base line: the middles of a few letters do
/// not tell, as those of "x²". Only text written down the page, as Chinese
/// can be, runs across its letters.
pub fn direction(ahead: Vec2, glyphs: &[Glyph], size: f32) -> Vec2 {
    let ahead = if ahead.length() > 1e-3 {
        ahead.normalized()
    } else {
        Vec2::X
    };
    let (Some(first), Some(last)) = (glyphs.first(), glyphs.last()) else {
        return ahead;
    };
    let way = last.rect.center() - first.rect.center();
    if way.length() > 1.5 * size && way.normalized().dot(ahead) < 0.7 {
        way.normalized()
    } else {
        ahead
    }
}

/// The first glyph of a line's text after the label it starts with, a
/// bullet or a number as list items have them: None if it has no label.
pub fn after_label(glyphs: &[Glyph]) -> Option<usize> {
    let mut glyphs = glyphs
        .iter()
        .enumerate()
        .filter(|(_, g)| !g.c.is_whitespace());
    let (_, first) = glyphs.next()?;
    if !is_bullet(first.c) {
        let counts = |c: char| c.is_ascii_alphanumeric() || "一二三四五六七八九十".contains(c);
        if !is_opening(first.c) && !counts(first.c) {
            return None;
        }
        // At most five letters or digits, then what closes the label.
        let (_, closed) = glyphs.by_ref().take(5).find(|(_, g)| !counts(g.c))?;
        if !is_closing(closed.c) {
            return None;
        }
    }
    glyphs.next().map(|(i, _)| i)
}

fn is_bullet(c: char) -> bool {
    is_item_mark(c)
        || matches!(
            c,
            '·' | '∙' | '⋄' | '✓' | '–' | '∗' | '*' | '①'..='⓿'
            // Symbol fonts whose characters have no meaning of their own.
            | '\u{E000}'..='\u{F8FF}'
        )
}

/// A bullet that means nothing else, wherever it is.
fn is_item_mark(c: char) -> bool {
    matches!(
        c,
        '•' | '‣'
            | '◦'
            | '▪'
            | '▫'
            | '■'
            | '□'
            | '●'
            | '○'
            | '◆'
            | '◇'
            | '▶'
            | '▷'
            | '►'
            | '▸'
            | '▹'
            | '➢'
            | '➤'
    )
}

fn is_opening(c: char) -> bool {
    matches!(c, '(' | '[' | '（' | '［' | '【')
}

fn is_closing(c: char) -> bool {
    matches!(c, '.' | ')' | ']' | '、' | '．' | '）' | '］' | '】')
}

/// Removes the spaces MuPDF put into the gaps of a line, their places in
/// `gaps`, where the typesetter only set Chinese or Japanese characters
/// off from what is next to them. There was no space in the text, or one
/// that means nothing.
pub fn drop_false_spaces(glyphs: &mut Vec<Glyph>, gaps: &[usize], size: f32) {
    // The one between the label of a list item and its text is no such.
    let text = after_label(glyphs).unwrap_or(1);
    for &i in gaps.iter().rev() {
        if i < text || i + 1 >= glyphs.len() {
            continue;
        }
        let (a, b) = (glyphs[i - 1], glyphs[i + 1]);
        let narrow = b.rect.min.x - a.rect.max.x <= 0.6 * size;
        let beside = |c: char| is_cjk(c) || c.is_alphanumeric() || c.is_ascii_punctuation();
        // After a mark of a Latin sentence there is a space.
        let mark = matches!(a.c, '.' | ',' | ';' | ':' | '!' | '?');
        if narrow && !mark && (is_cjk(a.c) || is_cjk(b.c)) && beside(a.c) && beside(b.c) {
            glyphs.remove(i);
        }
    }
}

/// Makes paragraphs of the lines of a page `width` points wide, as they
/// come from MuPDF: joins the blocks that are one, and removes the spaces
/// that are none (see [`drop_false_spaces`]). `gaps` has the places of the
/// spaces MuPDF put into the gaps of each line.
pub fn set_paragraphs(lines: &mut [Line], gaps: &[Vec<usize>], width: f32) {
    join_blocks(lines, width);
    let mut gaps = gaps.iter();
    for paragraph in lines.split_inclusive_mut(|l| l.ends_block) {
        let cjk = is_mostly_cjk(paragraph);
        for (line, gaps) in paragraph.iter_mut().zip(gaps.by_ref()) {
            line.cjk = cjk;
            // In an English sentence, a name in Chinese has spaces around
            // it as any other.
            if cjk {
                drop_false_spaces(&mut line.glyphs, gaps, line.size);
            }
        }
    }
}

/// Whether a paragraph is Chinese or Japanese, maybe with some words in
/// Latin letters: a word counts as much as two characters.
fn is_mostly_cjk(paragraph: &[Line]) -> bool {
    let (mut characters, mut words) = (0, 0);
    for line in paragraph {
        let mut in_word = false;
        for g in &line.glyphs {
            let cjk = is_cjk(g.c);
            characters += usize::from(cjk);
            let letter = !cjk && g.c.is_alphabetic();
            words += usize::from(letter && !in_word);
            in_word = letter;
        }
    }
    characters > 0 && characters >= 2 * words
}

/// Joins the blocks that are one paragraph. MuPDF ends a block where lines
/// are further apart than single spacing: Chinese text, as LaTeX's ctex
/// classes set it, and anything with double spacing comes as a block per
/// line. Lines closer to each other come as one block, also items of a list
/// and lines of code: those are set apart.
fn join_blocks(lines: &mut [Line], width: f32) {
    let edges = Edges::of(lines, width);
    // The first line of the paragraph line `i` is in.
    let mut first = 0;
    for i in 0..lines.len().saturating_sub(1) {
        let ends = if lines[i].ends_block {
            !(goes_on(lines, first, i)
                && edges
                    .right(lines, i)
                    .is_some_and(|edge| is_full(&lines[i], &lines[i + 1], edge)))
        } else {
            is_line_of_its_own(lines, i)
        };
        lines[i].ends_block = ends;
        if ends {
            first = i + 1;
        }
    }
}

/// Whether line `i` ends where the next one of its block starts: before an
/// item of a list, as on slides, and between lines of code, which can have
/// a number each.
fn is_line_of_its_own(lines: &[Line], i: usize) -> bool {
    let (a, b) = (&lines[i], &lines[i + 1]);
    if a.is_beside(b) {
        return false;
    }
    let item = b.glyphs.first().is_some_and(|g| is_item_mark(g.c));
    let numbered = i > 0 && !lines[i - 1].ends_block && lines[i - 1].is_beside(a);
    item || (a.mono && (b.mono || numbered))
}

/// Whether the paragraph of lines `first` to `i` can go on with the line
/// after `i`, to go by where that one is and what it starts with.
fn goes_on(lines: &[Line], first: usize, i: usize) -> bool {
    let (a, b) = (&lines[i], &lines[i + 1]);
    let em = a.size;
    if em <= 0.0 || !a.has_size_of(b) || !a.is_prose() || !b.is_level() {
        return false;
    }
    // Each line of code is one of its own. A caption does not go on with
    // the first row of the table below it.
    let cell = |c: &Line| b.is_beside(c) && c.rect.min.x - b.rect.max.x > 0.75 * em;
    if a.mono || b.mono || lines.get(i + 2).is_some_and(cell) {
        return false;
    }
    // Next below it, as far as the lines before are from each other.
    let down = |a: &Line, b: &Line| b.rect.max.y - a.rect.max.y;
    let gap = down(a, b);
    if !(0.8 * em..=2.4 * em).contains(&gap)
        || (i > first && (gap - down(&lines[i - 1], a)).abs() > 0.3 * em)
    {
        return false;
    }
    // It starts at the left edge of the paragraph: that of the last line,
    // if there are several. Only the first line may be set in, or have
    // the label of a list item before the edge.
    let left = b.rect.min.x;
    let at = |x: f32| (left - x).abs() <= 0.6 * em;
    let label = |l: &Line| after_label(&l.glyphs).map(|i| l.glyphs[i].rect.min.x);
    let text = label(&lines[first]);
    let set_in = a.rect.min.x - left;
    let aligned = at(a.rect.min.x)
        || (i == first && (text.is_some_and(at) || (0.0..=4.0 * em).contains(&set_in)));
    // Not the next item of the list, with a label of its own, which can
    // be a mere number.
    let item = text.is_some_and(|x| !at(x)) && label(b).is_some();
    let bullet = b.glyphs.first().is_some_and(|g| is_bullet(g.c));
    let counted = |l: &Line| leading_number(&l.glyphs);
    let next = counted(&lines[first]).is_some_and(|n| counted(b) == Some(n + 1));
    aligned && !item && !bullet && !next
}

/// Whether letters, each with its width, are as wide as each other: narrow
/// ones like others. So they are in a typewriter font.
pub fn is_even(letters: &[(char, f32)]) -> bool {
    let is_narrow = |c: char| matches!(c, 'f' | 'i' | 'j' | 'l' | 'r' | 't' | 'I');
    let of = |narrow: bool| {
        let letters = letters.iter().filter(|(c, _)| c.is_ascii_alphabetic());
        letters.filter(move |&&(c, _)| is_narrow(c) == narrow)
    };
    let Some(&(_, width)) = of(true).next() else {
        return false;
    };
    of(false).next().is_some()
        && letters
            .iter()
            .all(|(_, w)| (w - width).abs() <= 0.03 * width)
}

/// The number a line starts with, up to three digits, if it is one by
/// itself.
fn leading_number(glyphs: &[Glyph]) -> Option<u32> {
    let digits = glyphs.iter().take_while(|g| g.c.is_ascii_digit()).count();
    let after = glyphs.get(digits)?.c;
    if !(1..=3).contains(&digits) || !(after.is_whitespace() || is_cjk(after)) {
        return None;
    }
    let digits: String = glyphs[..digits].iter().map(|g| g.c).collect();
    digits.parse().ok()
}

/// A line of text, to tell where the full ones of its column end.
struct Text {
    /// Without the empty half of the mark at the end, which is let stick
    /// out of the column.
    rect: Rect,
    size: f32,
    /// It is Chinese and ends with a punctuation mark.
    marked: bool,
}

impl Text {
    fn of(l: &Line) -> Text {
        let mut rect = l.rect;
        let last = l.glyphs.iter().rev().find(|g| !g.c.is_whitespace());
        let mark = last.filter(|g| matches!(g.c, '。' | '，' | '；' | '：' | '！' | '？' | '、'));
        if let Some(g) = mark {
            rect.max.x = rect.max.x.min(g.rect.center().x);
        }
        Text {
            rect,
            size: l.size,
            marked: mark.is_some(),
        }
    }
}

/// Where some lines end, from left to right.
struct Ends(Vec<f32>);

impl Ends {
    fn new(ends: impl Iterator<Item = f32>) -> Ends {
        let mut ends: Vec<f32> = ends.collect();
        ends.sort_by(f32::total_cmp);
        Ends(ends)
    }

    /// How many are not further than `within` from `x`.
    fn count(&self, x: f32, within: f32) -> usize {
        let from = self.0.partition_point(|&end| end < x - within);
        self.0[from..].partition_point(|&end| end <= x + within)
    }
}

/// Where the lines of text on a page end.
struct Edges {
    width: f32,
    /// The left margin.
    left: f32,
    /// Not the cells of tables, of which many can end at one place.
    text: Vec<Text>,
}

impl Edges {
    fn of(lines: &[Line], width: f32) -> Edges {
        let level = lines.iter().filter(|l| l.is_level());
        let beside = |i: usize| lines.get(i + 1).is_some_and(|l| lines[i].is_beside(l));
        let in_row = |i: usize| beside(i) || (i > 0 && beside(i - 1));
        let text = lines.iter().enumerate();
        let text = text.filter(|&(i, l)| l.is_prose() && !in_row(i));
        Edges {
            width,
            left: level.map(|l| l.rect.min.x).fold(width, f32::min),
            text: text.map(|(_, l)| Text::of(l)).collect(),
        }
    }

    /// Where the full lines of the paragraph end that line `i` is in, and
    /// the next one if it goes on: where most lines like them do. None if
    /// nothing tells, as for a list of short items, or a few lines each
    /// broken by hand.
    fn right(&self, lines: &[Line], i: usize) -> Option<f32> {
        let (a, left) = (&lines[i], lines[i + 1].rect.min.x);
        let em = a.size;
        let column = || {
            self.text
                .iter()
                .filter(|l| (l.size - em).abs() <= 0.05 * em)
                .filter(|l| l.rect.min.x < a.rect.max.x && l.rect.max.x > a.rect.min.x)
        };
        let all = Ends::new(column().map(|l| l.rect.max.x));
        // Those of lines that start where these do tell more: a quotation
        // is narrower than the text around it.
        let like = column().filter(|l| (l.rect.min.x - left).abs() <= 0.6 * em);
        let like = Ends::new(like.map(|l| l.rect.max.x));
        // Lines set flush end at the very same place: of those near each
        // other, take where most do, not one that sticks out a little.
        let mut best: Vec<((usize, usize, usize), f32)> = all
            .0
            .iter()
            .map(|&edge| {
                let like = like.count(edge, 0.6 * em);
                let like = if like < 3 { 0 } else { like };
                let count = |within| all.count(edge, within * em);
                ((like, count(0.6), count(0.1)), edge)
            })
            .collect();
        best.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
        best.dedup_by(|a, b| (a.1 - b.1).abs() < 0.01 * em);

        // One that few lines share, after so many others, tells nothing.
        const TRIES: usize = 8;
        let find = |ends: &dyn Fn(f32) -> bool| {
            let ends = best.iter().map(|b| b.1).filter(|&edge| ends(edge));
            ends.take(TRIES).find(|&edge| {
                let ending = column().filter(|l| (l.rect.max.x - edge).abs() <= 0.6 * em);
                self.is_edge(lines, edge, left, em, &ending.collect::<Vec<_>>())
            })
        };
        // A line that sticks out by more is an exception.
        let end = Text::of(a).rect.max.x;
        let several = |edge| all.count(edge, 0.6 * em) > 1;
        find(&|edge| edge >= end - 0.6 * em)
            .or_else(|| find(&|edge| edge >= end - 5.0 * em && several(edge)))
    }

    /// Whether `edge`, where `ending` do, is the edge of a column, or of
    /// text that starts at `left`: lines that end at the same place by
    /// chance end anywhere.
    fn is_edge(&self, lines: &[Line], edge: f32, left: f32, em: f32, ending: &[&Text]) -> bool {
        let count = ending.len();
        let room = self.width - edge;
        let at_margin = room <= self.left + 0.75 * em;
        // The lines of a poem.
        let marked = ending.iter().filter(|l| l.marked).count();
        if !at_margin && count > 1 && marked * 4 >= count * 3 {
            return false;
        }

        // Where the next column starts, if there is one.
        let near = |l: &&Text| (l.rect.max.x - edge).abs() <= 0.6 * em;
        let column = self.text.iter().filter(near);
        let (top, bottom) = column.fold((f32::MAX, f32::MIN), |(top, bottom), l| {
            (top.min(l.rect.min.y), bottom.max(l.rect.max.y))
        });
        let next = lines
            .iter()
            .filter(|l| l.is_level() && l.rect.min.x >= edge - 0.5 * em)
            .filter(|l| l.rect.max.y > top && l.rect.min.y < bottom)
            .map(|l| l.rect.min.x)
            .reduce(f32::min);

        // Set in at the right as far as at the left, as a quotation is and
        // an abstract.
        let set_in = |l: &Text, off: f32| {
            let by = left - l.rect.min.x;
            by > 0.0 && (by - (l.rect.max.x - edge)).abs() <= off * em
        };

        // The edge has the margin of the page next to it, up to twice as
        // wide as the left one in a book, or the next column. That one can
        // be empty, on the last page of a paper: then the edge is about in
        // the middle of the page, and some more lines have to agree. One
        // line alone has to reach the margin exactly. Or text in another
        // size, that of the page around a footnote, a caption or an
        // abstract, shows where the edge is.
        let others = |shows: &dyn Fn(&Text) -> bool| {
            let others = self.text.iter().filter(|l| (l.size - em).abs() > 0.05 * em);
            others.filter(|l| shows(l)).count() >= 2
        };
        let half = count > 3 && (-2.0 * em..=4.0 * em).contains(&(room - edge));
        let likely =
            at_margin || (count > 1 && (room <= 2.2 * self.left + em || half || next.is_some()));
        if !likely && !others(&|l| near(&l)) && !others(&|l| set_in(l, 0.75)) {
            return false;
        }

        // Lines each broken by hand can end at one place too. Then the text
        // around them goes on further, and they are not set in like that.
        let further = || {
            let in_column =
                |l: &&Text| l.rect.min.x < edge && next.is_none_or(|x| l.rect.max.x < x + 0.5 * em);
            let further = |l: &&Text| l.rect.max.x > edge + 0.75 * em;
            self.text.iter().filter(in_column).filter(further)
        };
        let ends = Ends::new(further().map(|l| l.rect.max.x));
        let is_body = |l: &&Text| {
            let same = ends.count(l.rect.max.x, em);
            same >= 2 && count < 5 * same
        };
        !further().any(|l| is_body(&l)) || further().filter(is_body).any(|l| set_in(l, 2.0))
    }
}

/// Whether line `a` ends at the edge of its column, or, in Chinese, so near
/// that the word line `b` starts with had no room: on slides, whose lines
/// are not spread out to the edge. Entries of an English list can be just
/// as long, and widely spaced English text on slides is rare.
fn is_full(a: &Line, b: &Line, edge: f32) -> bool {
    let em = a.size;
    if !is_mostly_cjk(std::slice::from_ref(a)) {
        // Set flush, but for a hyphen or a dot that sticks out a little.
        return a.rect.max.x + 0.35 * em >= edge;
    }
    let word = match b.glyphs.iter().find(|g| !g.c.is_whitespace()) {
        Some(g) if is_cjk(g.c) => g.rect.width(),
        Some(first) => {
            let word = b.glyphs.iter().skip_while(|g| g.c.is_whitespace());
            let end = word
                .take_while(|g| !g.c.is_whitespace() && !is_cjk(g.c))
                .last()
                .unwrap_or(first);
            // With the space before it.
            end.rect.max.x - first.rect.min.x + 0.2 * em
        }
        None => 0.0,
    };
    a.rect.max.x + word.clamp(0.75 * em, 8.0 * em) >= edge
}

/// A character as a search compares it.
struct Token {
    c: char,
    /// Written without spaces around it.
    cjk: bool,
    /// It matches also when it is not there: the hyphen at the end of a
    /// line may be the word's own or only show that it is broken.
    optional: bool,
    /// The line and the glyph it is, unless it is a space.
    at: Option<(usize, usize)>,
}

/// Text made ready to be compared: upper and lower case, the kinds of
/// quotes and of dashes, full and half width, the letters of formulas and
/// ordinary ones, a ligature and its letters are the same, and spaces are
/// one space, or none next to Chinese or Japanese.
#[derive(Default)]
struct Plain(Vec<Token>);

impl Plain {
    fn push(&mut self, c: char, at: Option<(usize, usize)>) {
        let last = self.0.last().map(|t| (t.c, t.cjk));
        if c.is_whitespace() {
            if last.is_some_and(|(c, cjk)| c != ' ' && !cjk) {
                self.0.push(Token {
                    c: ' ',
                    cjk: false,
                    optional: false,
                    at: None,
                });
            }
            return;
        }
        let cjk = is_cjk(c);
        if cjk && last.is_some_and(|(c, _)| c == ' ') {
            self.0.pop();
        }
        let mut add = |c: char| {
            self.0.push(Token {
                c,
                cjk,
                optional: false,
                at,
            });
        };
        if c.is_ascii() {
            return add(c.to_ascii_lowercase());
        }
        if c == '\u{AD}' {
            add('-');
            if let Some(t) = self.0.last_mut() {
                t.optional = true;
            }
            return;
        }
        decompose_compatible(c, |c| {
            let plain = match c {
                '\u{2018}' | '\u{2019}' | '\u{2032}' => '\'',
                '\u{201C}' | '\u{201D}' => '"',
                '\u{2010}'..='\u{2013}' | '\u{2212}' => '-',
                '\u{2044}' | '\u{2215}' => '/',
                '\u{2217}' => '*',
                '\u{223C}' => '~',
                _ => c,
            };
            // An accent that stands alone comes with a space to stand on.
            if !plain.is_whitespace() {
                plain
                    .to_uppercase()
                    .flat_map(char::to_lowercase)
                    .for_each(&mut add);
            }
        });
    }

    fn of_lines(lines: &[Line]) -> Plain {
        let mut plain = Plain::default();
        for (i, line) in lines.iter().enumerate() {
            for (j, g) in line.glyphs.iter().enumerate() {
                plain.push(g.c, Some((i, j)));
            }
            let next = lines.get(i + 1).filter(|next| !line.is_beside(next));
            let last = line.glyphs.iter().rev().map(|g| g.c);
            let mut last = last.skip_while(|c| c.is_whitespace());
            if last.next().is_some_and(is_hyphen)
                && last.next().is_some_and(char::is_alphanumeric)
                && next
                    .and_then(|l| l.glyphs.first())
                    .is_some_and(|g| g.c.is_alphanumeric())
            {
                plain.0.pop_if(|t| t.c == ' ');
                if let Some(t) = plain.0.last_mut() {
                    t.optional = true;
                }
            } else {
                plain.push(' ', None);
            }
        }
        plain
    }

    /// How many tokens from number `start` on are `needle`, if they are.
    fn matches(&self, start: usize, needle: &[Token]) -> Option<usize> {
        let mut i = start;
        for n in needle {
            let mut t = self.0.get(i)?;
            if t.c != n.c && t.optional && i > start {
                i += 1;
                t = self.0.get(i)?;
            }
            if t.c != n.c {
                return None;
            }
            i += 1;
        }
        Some(i - start)
    }
}

/// Where `needle` is in the text: for each match its boxes, one per line it
/// is on, up to `max` matches. It is found as it is written, however the
/// page sets it: see [`Plain`].
pub fn find(lines: &[Line], needle: &str, max: usize) -> Vec<Vec<Rect>> {
    let mut wanted = Plain::default();
    for c in needle.trim().chars() {
        wanted.push(c, None);
    }
    let mut hits = Vec::new();
    if wanted.0.is_empty() {
        return hits;
    }
    let text = Plain::of_lines(lines);
    let mut start = 0;
    while start < text.0.len() && hits.len() < max {
        let Some(n) = text.matches(start, &wanted.0) else {
            start += 1;
            continue;
        };
        let glyphs: Vec<(usize, usize)> = text.0[start..start + n]
            .iter()
            .filter_map(|t| t.at)
            .collect();
        let rects = glyphs
            .chunk_by(|a, b| a.0 == b.0)
            .map(|part| {
                let line = &lines[part[0].0];
                line.band(&line.glyphs[part[0].1..=part[part.len() - 1].1])
            })
            .collect();
        hits.push(rects);
        start += n;
        // Not again in the same glyph, as a dot in "…".
        while start < text.0.len() && text.0[start].at == text.0[start - 1].at {
            start += 1;
        }
    }
    hits
}

/// How far a point is from a box of text, to find the text it belongs
/// to: first how far above or below it, in steps of `step` points (none
/// for a point beside the box), then how far left or right of it, then
/// how far above or below exactly. For text that is not `level`, read up
/// or down the page, the other way round.
fn distance(r: Rect, p: Pos2, step: f32, level: bool) -> (f32, f32, f32) {
    let dx = (r.min.x - p.x).max(p.x - r.max.x).max(0.0);
    let dy = (r.min.y - p.y).max(p.y - r.max.y).max(0.0);
    let (across, along) = if level { (dy, dx) } else { (dx, dy) };
    ((across / step.max(0.5)).floor(), along, across)
}

/// The link at `p`, if there is one: its index.
pub fn link_at(links: &[Link], p: Pos2) -> Option<usize> {
    links.iter().position(|l| l.rect.contains(p))
}

impl PageContent {
    /// Whether text is drawn at `p`, or within `slack` points of it.
    pub fn text_at(&self, p: Pos2, slack: f32) -> bool {
        self.lines
            .iter()
            .any(|l| l.rect.expand(slack).contains(p) && !l.glyphs.is_empty())
    }

    /// The words in `r`, the box of a link.
    pub fn words_in(&self, r: Rect) -> String {
        let lines = self.lines.iter().filter(|l| l.rect.intersects(r));
        let glyphs = lines.flat_map(|l| &l.glyphs);
        let glyphs = glyphs.filter(|g| r.contains(g.rect.center()));
        glyphs.map(|g| g.c).collect()
    }

    /// The place in the text nearest to `p`; None on a page without text.
    ///
    /// The block of text (a paragraph, a heading, a column's worth) is
    /// found first, then the line in it. A block within a line's height
    /// above or below the point counts as beside it, so that between two
    /// columns that do not line up the nearer column is taken, and right
    /// of a short heading the heading, not the wide paragraph under it.
    /// Within a block the steps are a fifth of a line's height, as lines
    /// are close: right of a paragraph's short last line that line is
    /// taken, not the longer one above it.
    pub fn cursor_at(&self, p: Pos2) -> Option<Cursor> {
        let mut best: Option<((f32, f32, f32), usize)> = None;
        let mut start = 0;
        // Among level text, turned text counts only close to it: the stamp
        // in the margin of a paper, or the label of an axis.
        let glyphs = |level: bool| -> usize {
            let lines = self.lines.iter().filter(|l| l.is_level() == level);
            lines.map(|l| l.glyphs.len()).sum()
        };
        let mostly_level = glyphs(true) >= glyphs(false);
        while start < self.lines.len() {
            let end = self.lines[start..]
                .iter()
                .position(|l| l.ends_block)
                .map_or(self.lines.len(), |i| start + i + 1);
            let lines = || {
                self.lines[start..end]
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| !l.glyphs.is_empty())
            };
            let line = lines()
                .map(|(i, l)| {
                    let far = distance(l.rect, p, 0.2 * l.thickness(), l.is_level());
                    (far, start + i)
                })
                .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            if let (Some((_, line)), Some((_, first))) = (line, lines().next()) {
                let around = lines().fold(Rect::NOTHING, |r, (_, l)| r.union(l.rect));
                let near = around.expand(2.0 * first.thickness()).contains(p);
                if mostly_level && !first.is_level() && !near {
                    start = end;
                    continue;
                }
                let far = distance(around, p, first.thickness(), first.is_level());
                if best.is_none_or(|(least, _)| far < least) {
                    best = Some((far, line));
                }
            }
            start = end;
        }
        let (_, line) = best?;
        Some(Cursor {
            line,
            glyph: self.lines[line].glyph_at(p),
        })
    }

    /// The word at `p`, from where to where: letters and digits, or a single
    /// sign. A word broken at the end of a line is one with the rest of it.
    /// Chinese has no spaces between its words: there it is what is between
    /// two marks, or the ends of the line.
    pub fn word_at(&self, p: Pos2) -> Option<(Cursor, Cursor)> {
        let mut best: Option<((f32, f32), usize, usize)> = None;
        for (i, l) in self.lines.iter().enumerate() {
            let reach = 0.3 * l.size;
            for (j, g) in l.glyphs.iter().enumerate() {
                // The boxes of letters in lines close to each other overlap.
                let away = (g.rect.distance_to_pos(p), g.rect.center().distance(p));
                let nearer = best.is_none_or(|(least, ..)| away < least);
                if !g.c.is_whitespace() && away.0 <= reach && nearer {
                    best = Some((away, i, j));
                }
            }
        }
        let (_, line, glyph) = best?;
        let (first, end) = word_around(&self.lines[line].glyphs, glyph);
        let mut from = Cursor { line, glyph: first };
        let mut to = Cursor { line, glyph: end };
        // Whether line `i` ends with a part of a word that goes on in the next.
        let is_broken = |i: usize| {
            let (a, b) = (&self.lines[i], &self.lines[i + 1]);
            !a.ends_block && !a.is_beside(b) && is_broken(&a.glyphs, &b.glyphs)
        };
        let glyphs = &self.lines[line].glyphs;
        let rest = || glyphs[end..].iter().filter(|g| !g.c.is_whitespace());
        if line + 1 < self.lines.len()
            && rest().all(|g| is_hyphen(g.c))
            && glyphs[first..end].iter().all(|g| is_of_word(g.c))
            && is_broken(line)
        {
            let next = &self.lines[line + 1].glyphs;
            to = Cursor {
                line: line + 1,
                glyph: word_around(next, 0).1,
            };
        }
        if line > 0 && first == 0 && is_broken(line - 1) {
            let before = &self.lines[line - 1].glyphs;
            let last = before.iter().rposition(|g| is_of_word(g.c))?;
            from = Cursor {
                line: line - 1,
                glyph: word_around(before, last).0,
            };
        }
        Some((from, to))
    }

    pub fn start(&self) -> Cursor {
        Cursor { line: 0, glyph: 0 }
    }

    pub fn end(&self) -> Cursor {
        match self.lines.len().checked_sub(1) {
            Some(line) => Cursor {
                line,
                glyph: self.lines[line].glyphs.len(),
            },
            None => self.start(),
        }
    }

    /// The glyphs of line `i` between two places, `from` before `to`.
    fn part(&self, i: usize, from: Cursor, to: Cursor) -> &[Glyph] {
        let Some(l) = self.lines.get(i) else {
            return &[];
        };
        let n = l.glyphs.len();
        let a = if i == from.line { from.glyph.min(n) } else { 0 };
        let b = if i == to.line { to.glyph.min(n) } else { n };
        l.glyphs.get(a..b.max(a)).unwrap_or(&[])
    }

    /// The boxes to mark for the text between two places: one per line.
    pub fn rects(&self, from: Cursor, to: Cursor) -> Vec<Rect> {
        let mut out = Vec::new();
        if to <= from {
            return out;
        }
        for i in from.line..=to.line.min(self.lines.len().saturating_sub(1)) {
            let glyphs = self.part(i, from, to);
            if !glyphs.is_empty() {
                out.push(self.lines[i].band(glyphs));
            }
        }
        out
    }

    /// The text between two places, added to `out`. Lines of a paragraph
    /// are joined into one: with a space, or directly where a word was
    /// broken with a hyphen at the end of a line, and next to a Chinese or
    /// Japanese character. Paragraphs end with a line break. Parts of a
    /// row side by side are set apart by a space.
    pub fn text(&self, from: Cursor, to: Cursor, out: &mut String) {
        if to <= from {
            return;
        }
        let last = to.line.min(self.lines.len().saturating_sub(1));
        let parts = (from.line..=last).map(|i| (i, self.part(i, from, to)));
        self.join(parts, out);
    }

    /// The text of the letters whose middle is in one of these rectangles,
    /// with what is between them on a line, joined in the same way; and the
    /// place before it. None if there are none.
    pub fn text_in(&self, rects: &[Rect]) -> Option<(String, Cursor)> {
        let is_in = |g: &Glyph| rects.iter().any(|r| r.contains(g.rect.center()));
        let found: Vec<(usize, usize, &[Glyph])> = (self.lines.iter().enumerate())
            .filter_map(|(i, l)| {
                let first = l.glyphs.iter().position(is_in)?;
                let last = l.glyphs.iter().rposition(is_in)?;
                Some((i, first, &l.glyphs[first..=last]))
            })
            .collect();
        let &(line, glyph, _) = found.first()?;
        let mut out = String::new();
        self.join(found.iter().map(|&(i, _, glyphs)| (i, glyphs)), &mut out);
        Some((trimmed(out), Cursor { line, glyph }))
    }

    /// How many letters there are before a place.
    pub fn before(&self, at: Cursor) -> usize {
        let whole = self.lines.iter().take(at.line);
        whole.map(|l| l.glyphs.len()).sum::<usize>() + at.glyph
    }

    /// Adds parts of lines to `out`, each with the number of its line.
    fn join<'a>(&self, parts: impl Iterator<Item = (usize, &'a [Glyph])>, out: &mut String) {
        let mut parts = parts.peekable();
        while let Some((i, glyphs)) = parts.next() {
            out.extend(glyphs.iter().map(|g| g.c));
            let Some(&(next, glyphs)) = parts.peek() else {
                break;
            };
            if self.lines[i..next].iter().any(|l| l.ends_block) {
                trim_end(out);
                out.push('\n');
                continue;
            }
            if let Some(mark) = self.after_cell(i).filter(|_| next == i + 1) {
                trim_end(out);
                out.push(mark);
                continue;
            }
            let next = glyphs.first().map_or(' ', |g| g.c);
            join_lines(out, next, self.lines[i].cjk);
        }
    }

    /// What sets line `i` apart from the next one of its block, if the two
    /// are not lines of a paragraph, or of one cell of a table: a space
    /// between cells, a line break between rows.
    fn after_cell(&self, i: usize) -> Option<char> {
        let (a, b) = (&self.lines[i], self.lines.get(i + 1)?);
        let em = a.size;
        let beside = |j: usize| {
            let next = self.lines.get(j + 1);
            !self.lines[j].ends_block && next.is_some_and(|l| self.lines[j].is_beside(l))
        };
        // Cells of a table, a heading and its number, or parts of a formula.
        if beside(i) {
            return Some(' ');
        }
        // Not a line of a paragraph that has a wide gap or a formula in it.
        let apart = |j: usize| {
            let gap = self.lines[j + 1].rect.min.x - self.lines[j].rect.max.x;
            beside(j) && gap > 0.75 * em
        };
        let ends = (0..i).rev().take_while(|&j| beside(j)).any(apart);
        let starts = (i + 1..self.lines.len()).take_while(|&j| beside(j));
        let row_next = starts.clone().any(apart);
        if !(ends || row_next) {
            return None;
        }
        let left = |j: usize| self.lines[j].rect.min.x;
        let before = (0..i).rev().take_while(|&j| !self.lines[j].ends_block);
        let rows = before.clone().chain(starts.clone()).filter(|&j| apart(j));
        let start = rows.map(left).fold(left(i).min(left(i + 1)), f32::min);
        if a.is_prose() {
            // It can be the last line of a wide cell.
            let right = before.map(|j| self.lines[j].rect.max.x);
            let short = right.fold(0.0, f32::max) - a.rect.max.x > 2.0 * em;
            let set_in = left(i) > start + em && left(i + 1) <= start + em;
            return (row_next && short && set_in).then_some('\n');
        }

        // A new row starts at the left of the table, or, if it has nothing
        // there, has several cells.
        let at = |j: usize, k: usize| (left(j) - left(k)).abs() <= 0.3 * em;
        let row = || (0..=i).rev().take_while(|&j| j == i || beside(j));
        let several = starts
            .clone()
            .any(|j| apart(j) && row().any(|k| at(j + 1, k)));
        if left(i + 1) <= start + em || several || b.has_leader() {
            // But for a word broken in the first cell.
            return (!is_broken(&a.glyphs, &b.glyphs)).then_some('\n');
        }
        // Else a cell goes on: this one, or another.
        let cell = row().any(|k| left(k) > start + em && at(i + 1, k));
        (!cell && !is_broken(&a.glyphs, &b.glyphs)).then_some(' ')
    }
}

/// Whether `c` is a character of words.
fn is_of_word(c: char) -> bool {
    // Accents can be characters of their own.
    c.is_alphanumeric() || c == '_' || matches!(c, '\u{300}'..='\u{36F}')
}

/// The word that glyph `i` of a line is in: its first glyph and the one after
/// its last. A sign that is not of a word is alone.
fn word_around(glyphs: &[Glyph], i: usize) -> (usize, usize) {
    let c = |i: usize| glyphs.get(i).map_or(' ', |g| g.c);
    // "don't" is one word, and "3.14" one number.
    let is_joint = |i: usize| {
        let both = |of: fn(&char) -> bool| i > 0 && of(&c(i - 1)) && of(&c(i + 1));
        match c(i) {
            '\'' | '\u{2019}' => both(|c| c.is_alphabetic()),
            '.' | ',' => both(char::is_ascii_digit),
            '\u{AD}' => true,
            _ => false,
        }
    };
    if !is_of_word(c(i)) && !is_joint(i) {
        return (i, i + 1);
    }
    let cjk = is_cjk(c(i));
    let is_mine = |i: usize| is_of_word(c(i)) && is_cjk(c(i)) == cjk;
    let is_in = |i: usize| is_mine(i) || !cjk && is_joint(i);
    let first = (0..i).rev().take_while(|&j| is_in(j)).last().unwrap_or(i);
    let last = (i + 1..glyphs.len()).take_while(|&j| is_in(j)).last();
    (first, last.unwrap_or(i) + 1)
}

/// Whether line `a` ends with a part of a word that goes on in line `b`.
fn is_broken(a: &[Glyph], b: &[Glyph]) -> bool {
    let mut end = a.iter().rev().filter(|g| !g.c.is_whitespace());
    end.next().is_some_and(|g| is_hyphen(g.c))
        && end.next().is_some_and(|g| g.c.is_alphabetic())
        && b.first().is_some_and(|g| g.c.is_lowercase())
}

/// A text that was begun at the end of a paragraph or ended at the start of
/// one: the copy does not begin or end with the break between them.
fn trimmed(mut s: String) -> String {
    trim_end(&mut s);
    s.trim_matches('\n').to_string()
}

fn trim_end(s: &mut String) {
    let n = s.trim_end_matches([' ', '\u{a0}']).len();
    s.truncate(n);
}

fn is_hyphen(c: char) -> bool {
    matches!(c, '-' | '\u{2010}' | '\u{AD}')
}

/// Whether `c` is a Chinese or Japanese character or a mark that goes with
/// them: text that is written without spaces.
pub fn is_cjk(c: char) -> bool {
    let c = c as u32;
    (0x2E80..=0x9FFF).contains(&c)
        || (0xF900..=0xFAFF).contains(&c)
        || (0xFF00..=0xFFEF).contains(&c)
        || (0x20000..=0x3FFFF).contains(&c)
}

/// Ends a line of a paragraph in `out`, the next line starting with `next`.
/// `cjk`: the paragraph is Chinese or Japanese.
fn join_lines(out: &mut String, next: char, cjk: bool) {
    let spaced = out.ends_with(' ');
    trim_end(out);
    let Some(last) = out.chars().next_back() else {
        return;
    };
    if last == '\n' {
        return;
    }
    let before = out.chars().rev().nth(1).unwrap_or(' ');
    if (is_hyphen(last) || last == '\u{2013}') && before.is_alphanumeric() {
        // A word broken at the end of the line loses the hyphen. Before a
        // capital or a digit, or after one, the hyphen is the word's own
        // ("X-" "Ray", "3-" "dimensional", "1990-" "2000").
        if is_hyphen(last) && before.is_alphabetic() && next.is_lowercase() {
            out.pop();
        }
    } else if match (is_cjk(last), is_cjk(next)) {
        (false, false) => true,
        // A name in Chinese in an English sentence.
        (true, false) | (false, true) if !cjk => true,
        // Next to Chinese a space only if there is one in the text.
        _ => spaced && last.is_alphanumeric(),
    } {
        out.push(' ');
    }
}

/// The text selected: from where the pointer went down to where it is, in
/// either order. Each end is a page and a place in its text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Selection {
    pub anchor: (usize, Cursor),
    pub focus: (usize, Cursor),
}

impl Selection {
    /// The two ends, the earlier one first.
    pub fn ordered(&self) -> ((usize, Cursor), (usize, Cursor)) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }

    /// The pages it reaches over.
    pub fn pages(&self) -> std::ops::RangeInclusive<usize> {
        let (a, b) = self.ordered();
        a.0..=b.0
    }

    /// The part of page `page` it covers, whose text is `content`.
    pub fn on_page(&self, page: usize, content: &PageContent) -> Option<(Cursor, Cursor)> {
        let (a, b) = self.ordered();
        if !(a.0..=b.0).contains(&page) {
            return None;
        }
        let from = if page == a.0 { a.1 } else { content.start() };
        let to = if page == b.0 { b.1 } else { content.end() };
        Some((from, to))
    }

    /// The boxes to mark on page `page`.
    pub fn rects(&self, page: usize, content: &PageContent) -> Vec<Rect> {
        match self.on_page(page, content) {
            Some((from, to)) => content.rects(from, to),
            None => Vec::new(),
        }
    }

    /// The selected text, from the pages known in `pages`. Returns None
    /// while the text of a page it reaches over is not known yet.
    pub fn text(&self, pages: &HashMap<usize, Arc<PageContent>>) -> Option<String> {
        let mut out = String::new();
        for page in self.pages() {
            let content = pages.get(&page)?;
            let (from, to) = self.on_page(page, content)?;
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            content.text(from, to, &mut out);
        }
        Some(trimmed(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    /// A level line of text starting at `(x, y)`, each glyph 6 wide and 10
    /// high.
    fn line(text: &str, x: f32, y: f32, ends_block: bool) -> Line {
        let glyphs: Vec<Glyph> = text
            .chars()
            .enumerate()
            .map(|(i, c)| Glyph {
                c,
                rect: Rect::from_min_size(pos2(x + 6.0 * i as f32, y), egui::vec2(6.0, 10.0)),
            })
            .collect();
        let rect = glyphs
            .iter()
            .fold(Rect::NOTHING, |r, g| r.union(g.rect))
            .expand2(egui::vec2(0.0, 1.0));
        Line {
            rect,
            glyphs,
            size: 10.0,
            dir: Vec2::X,
            mono: false,
            cjk: false,
            ends_block,
        }
    }

    fn page() -> PageContent {
        PageContent {
            lines: vec![
                line("A heading", 100.0, 100.0, true),
                line(
                    "The quick brown fox jumps over the pre-",
                    100.0,
                    130.0,
                    false,
                ),
                line("viewer and a well-", 100.0, 142.0, false),
                line("Known dog.", 100.0, 154.0, true),
                line("Last words", 100.0, 180.0, true),
            ],
        }
    }

    /// The letters in rectangles are joined like those that are selected.
    #[test]
    fn text_in_rectangles() {
        let p = page();
        let r = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
        let of = |rects: &[Rect]| p.text_in(rects).map(|(text, at)| (text, p.before(at)));
        let some = |text: &str, before: usize| Some((text.to_string(), before));
        // They go by their middle.
        assert_eq!(of(&[r(122.0, 130.0, 155.0, 140.0)]), some("quick", 13));
        assert_eq!(of(&[r(308.0, 130.0, 400.0, 160.0)]), some("pre-", 44));
        // A broken word is one again, whichever rectangle comes first.
        let lines = [r(100.0, 142.0, 136.0, 152.0), r(284.0, 130.0, 340.0, 140.0)];
        assert_eq!(of(&lines), some("the previewer", 40));
        // What is between two of them on a line belongs to it.
        let parts = [r(100.0, 130.0, 118.0, 140.0), r(160.0, 130.0, 190.0, 140.0)];
        assert_eq!(of(&parts), some("The quick brown", 9));
        // A paragraph ends, also where its last line is left out.
        let apart = [r(100.0, 142.0, 136.0, 152.0), r(100.0, 180.0, 200.0, 190.0)];
        assert_eq!(of(&apart), some("viewer\nLast words", 48));
        assert_eq!(of(&[r(0.0, 0.0, 90.0, 400.0)]), None);
        assert_eq!(of(&[]), None);
        assert_eq!(PageContent::default().text_in(&[Rect::EVERYTHING]), None);
    }

    fn all(p: &PageContent) -> String {
        let mut s = String::new();
        p.text(p.start(), p.end(), &mut s);
        s
    }

    #[test]
    fn pointing_at_text_and_links() {
        let p = page();
        assert!(p.text_at(pos2(130.0, 135.0), 0.0));
        assert!(!p.text_at(pos2(130.0, 121.0), 0.0));
        assert!(p.text_at(pos2(130.0, 127.0), 3.0));
        let links = [Link {
            rect: Rect::from_min_max(pos2(124.0, 130.0), pos2(154.0, 140.0)),
            to: LinkTo::Uri("https://example.org/".into()),
            name: String::new(),
        }];
        assert_eq!(link_at(&links, pos2(130.0, 135.0)), Some(0));
        assert_eq!(link_at(&links, pos2(160.0, 135.0)), None);
        assert_eq!(p.words_in(links[0].rect), "quick");
        // The place nearest to a point: before the glyph whose middle is
        // right of it.
        assert_eq!(
            p.cursor_at(pos2(100.0, 135.0)),
            Some(Cursor { line: 1, glyph: 0 })
        );
        assert_eq!(
            p.cursor_at(pos2(110.0, 135.0)),
            Some(Cursor { line: 1, glyph: 2 })
        );
        // Left of, right of and below the text: the nearest line's ends.
        assert_eq!(
            p.cursor_at(pos2(20.0, 104.0)),
            Some(Cursor { line: 0, glyph: 0 })
        );
        assert_eq!(
            p.cursor_at(pos2(500.0, 104.0)),
            Some(Cursor { line: 0, glyph: 9 })
        );
        assert_eq!(p.cursor_at(pos2(300.0, 700.0)), Some(p.end()));
        // Just under a line, beside a column further left: the nearer one.
        let columns = PageContent {
            lines: vec![
                line("left column", 100.0, 100.0, true),
                line("right column", 300.0, 103.0, true),
            ],
        };
        assert_eq!(
            columns.cursor_at(pos2(310.0, 99.0)),
            Some(Cursor { line: 1, glyph: 2 })
        );
        // Right of a paragraph's short last line, level with its middle:
        // that line, not the longer one just above it.
        let paragraph = PageContent {
            lines: vec![
                line("a long line of many words", 100.0, 100.0, false),
                line("short", 100.0, 114.0, true),
            ],
        };
        assert_eq!(
            paragraph.cursor_at(pos2(200.0, 119.0)),
            Some(Cursor { line: 1, glyph: 5 })
        );
        assert_eq!(PageContent::default().cursor_at(pos2(0.0, 0.0)), None);
    }

    #[test]
    fn the_word_at_a_place() {
        let word = |p: &PageContent, line: usize, glyph: usize| {
            let at = p.lines[line].glyphs[glyph].rect.center();
            let (from, to) = p.word_at(at)?;
            let mut out = String::new();
            p.text(from, to, &mut out);
            Some(out)
        };
        let one = |text: &str, glyph: usize| {
            let lines = vec![line(text, 50.0, 100.0, true)];
            word(&PageContent { lines }, 0, glyph)
        };
        let text = "We don't use low-bit (3.14, 1,000) x_1 = 2.";
        for (at, expected) in [
            (0, "We"),
            (3, "don't"),
            (7, "don't"),
            (14, "low"),
            (16, "-"),
            (18, "bit"),
            (21, "("),
            (22, "3.14"),
            (24, "3.14"),
            (26, ","),
            (29, "1,000"),
            (35, "x_1"),
            (39, "="),
            (41, "2"),
            (42, "."),
        ] {
            assert_eq!(one(text, at).as_deref(), Some(expected), "{at}");
        }
        // Not a gap between two words, nor the margin.
        let gap = PageContent {
            lines: vec![line("a          b", 50.0, 100.0, true)],
        };
        assert_eq!(word(&gap, 0, 5), None);
        assert_eq!(gap.word_at(pos2(10.0, 95.0)), None);
        assert_eq!(gap.word_at(pos2(50.0, 300.0)), None);
        assert_eq!(PageContent::default().word_at(pos2(50.0, 100.0)), None);

        // Between two marks in Chinese; a name in Latin letters is another.
        let zh = "本文提出一种方法，用CNN做检测。";
        assert_eq!(one(zh, 2).as_deref(), Some("本文提出一种方法"));
        assert_eq!(one(zh, 9).as_deref(), Some("用"));
        assert_eq!(one(zh, 11).as_deref(), Some("CNN"));
        assert_eq!(one(zh, 14).as_deref(), Some("做检测"));

        // Broken at the end of a line, from either half of it.
        let broken = PageContent {
            lines: vec![
                line("on the detec-", 50.0, 100.0, false),
                line("tion of targets", 50.0, 112.0, true),
                line("a low-", 50.0, 140.0, true),
                line("bit one", 50.0, 160.0, true),
            ],
        };
        assert_eq!(word(&broken, 0, 9).as_deref(), Some("detection"));
        assert_eq!(word(&broken, 1, 2).as_deref(), Some("detection"));
        assert_eq!(word(&broken, 0, 4).as_deref(), Some("the"));
        assert_eq!(word(&broken, 1, 6).as_deref(), Some("of"));
        // Of another paragraph.
        assert_eq!(word(&broken, 2, 3).as_deref(), Some("low"));
        assert_eq!(word(&broken, 3, 1).as_deref(), Some("bit"));
    }

    #[test]
    fn copied_text_reads_as_paragraphs() {
        let p = page();
        assert_eq!(
            all(&p),
            "A heading\nThe quick brown fox jumps over the previewer and a well-Known dog.\n\
             Last words"
        );
        // Part of one line, and from the middle of one to the middle of
        // the next.
        let mut s = String::new();
        p.text(
            Cursor { line: 1, glyph: 4 },
            Cursor { line: 1, glyph: 9 },
            &mut s,
        );
        assert_eq!(s, "quick");
        s.clear();
        p.text(
            Cursor { line: 1, glyph: 35 },
            Cursor { line: 2, glyph: 6 },
            &mut s,
        );
        assert_eq!(s, "previewer");
        // A hyphen or a dash after a digit is not a broken word's.
        let numbers = PageContent {
            lines: vec![
                line("in the 3-", 100.0, 100.0, false),
                line("dimensional case, 10\u{2013}", 100.0, 112.0, false),
                line("20 times -", 100.0, 124.0, false),
                line("or so", 100.0, 136.0, true),
            ],
        };
        assert_eq!(
            all(&numbers),
            "in the 3-dimensional case, 10\u{2013}20 times - or so"
        );
        // Nothing between a place and itself, or backwards.
        s.clear();
        p.text(p.end(), p.start(), &mut s);
        assert_eq!(s, "");
        // Chinese lines are joined without a space.
        let mut zh = PageContent {
            lines: vec![
                line("分布式相参", 0.0, 0.0, false),
                line("雷达 radar ", 0.0, 12.0, false),
                line("检测“目标”", 0.0, 24.0, false),
                line("的 radar", 0.0, 36.0, false),
                line("系统", 0.0, 48.0, true),
            ],
        };
        for l in &mut zh.lines {
            l.cjk = true;
        }
        // With Latin letters at the end of a line, a space only if the
        // line has one there.
        assert_eq!(all(&zh), "分布式相参雷达 radar 检测“目标”的 radar系统");
        // A heading comes in two parts side by side, and so do the cells
        // of a table.
        let heading = PageContent {
            lines: vec![
                line("1", 100.0, 100.0, false),
                line("引言", 120.0, 101.0, false),
                line("精度", 200.0, 100.0, true),
            ],
        };
        assert_eq!(all(&heading), "1 引言 精度");
        // Rows of a table, and a label between two of them.
        let table = PageContent {
            lines: vec![
                line("方法", 100.0, 100.0, false),
                line("0.91", 200.0, 100.0, false),
                line("第二种", 100.0, 112.0, false),
                line("0.93", 200.0, 112.0, false),
                line("模型", 100.0, 130.0, false),
                line("0.80", 200.0, 124.0, false),
                line("1", 300.0, 124.0, true),
            ],
        };
        assert_eq!(all(&table), "方法 0.91\n第二种 0.93\n模型 0.80 1");
        // A name in Chinese in an English sentence, at the end of a line.
        let english = PageContent {
            lines: vec![
                line("He lives in 北京", 100.0, 100.0, false),
                line("and in 上", 100.0, 112.0, false),
                line("海.", 100.0, 124.0, true),
            ],
        };
        assert_eq!(all(&english), "He lives in 北京 and in 上海.");
    }

    /// Lines 60 points or more wide of 10 point text, a block each, as
    /// they come with wide spacing: their text, and their left and top. The
    /// page is 300 points wide.
    fn blocks(lines: &[(&str, f32, f32)]) -> PageContent {
        let mut lines: Vec<Line> = lines
            .iter()
            .map(|(t, x, y)| {
                let mut l = line(t, *x, *y, true);
                l.size = 5.0;
                l
            })
            .collect();
        let gaps = vec![Vec::new(); lines.len()];
        set_paragraphs(&mut lines, &gaps, 300.0);
        PageContent { lines }
    }

    #[test]
    fn lines_far_apart_are_joined_into_paragraphs() {
        // Two paragraphs, their first lines set in, and a heading.
        let p = blocks(&[
            ("第一节清晨", 100.0, 80.0),
            ("清晨的风从松林里吹过来带", 112.0, 100.0),
            ("着一点潮湿的气味小路沿着山", 106.0, 110.0),
            ("坡向下一直通到木桥旁边有。", 106.0, 120.0),
            ("桥的另一头挂着一块牌子写", 118.0, 130.0),
            ("着方向。", 106.0, 140.0),
            ("最后一段只有一行。", 118.0, 150.0),
        ]);
        assert_eq!(
            all(&p),
            "第一节清晨\n\
             清晨的风从松林里吹过来带着一点潮湿的气味小路沿着山坡向下一直通到木桥旁边有。\n\
             桥的另一头挂着一块牌子写着方向。\n\
             最后一段只有一行。"
        );
        // Double-spaced English, too; not over a gap, a picture's, nor
        // into larger text.
        let mut p = blocks(&[
            ("The quick brown fox jumped", 100.0, 100.0),
            ("over the lazy dog and runs", 100.0, 111.0),
            ("into the dark green forest", 100.0, 140.0),
            ("where it sleeps until noon", 100.0, 151.0),
        ]);
        assert_eq!(
            all(&p),
            "The quick brown fox jumped over the lazy dog and runs\n\
             into the dark green forest where it sleeps until noon"
        );
        for l in &mut p.lines {
            l.ends_block = true;
        }
        p.lines[1].size = 6.0;
        p.lines[3].size = 6.0;
        join_blocks(&mut p.lines, 300.0);
        assert!(p.lines.iter().all(|l| l.ends_block));
    }

    #[test]
    fn list_items_and_contents_stay_apart() {
        let p = blocks(&[
            ("• 第一条说明写满了整整的一整行", 100.0, 100.0),
            ("• 第二条说明写满了一整行然后还", 100.0, 110.0),
            ("有第二行。", 112.0, 120.0),
            ("• 第三条。", 100.0, 130.0),
            ("(1) 第一条说明写满了一行。", 100.0, 150.0),
            ("(2) 第二条说明写满了一行然", 100.0, 160.0),
            ("后还有第二行。", 100.0, 170.0),
        ]);
        assert_eq!(
            all(&p),
            "• 第一条说明写满了整整的一整行\n\
             • 第二条说明写满了一整行然后还有第二行。\n\
             • 第三条。\n\
             (1) 第一条说明写满了一行。\n\
             (2) 第二条说明写满了一行然后还有第二行。"
        );
        let p = blocks(&[
            ("一引言 . . . . . . . . . 1", 100.0, 100.0),
            ("二方法 . . . . . . . . . 5", 100.0, 110.0),
        ]);
        assert!(p.lines[0].ends_block);
        // A page number far from the title it belongs to.
        let mut wide = line("一引言写得长一些比较好一些1", 100.0, 100.0, true);
        wide.size = 5.0;
        wide.glyphs[13].rect = wide.glyphs[13].rect.translate(egui::vec2(60.0, 0.0));
        wide.rect.max.x += 60.0;
        let mut lines = vec![wide.clone(), wide];
        lines[1].rect = lines[1].rect.translate(egui::vec2(0.0, 10.0));
        join_blocks(&mut lines, 300.0);
        assert!(lines[0].ends_block);
        // Not the last line of a paragraph and the first of a second one
        // that is not set in: the last line is short.
        let p = blocks(&[
            ("清晨的风从松林里吹过来带着", 100.0, 100.0),
            ("一点潮湿的气味。小路。", 100.0, 110.0),
            ("桥的另一头挂着一块牌子写着", 100.0, 120.0),
        ]);
        assert!(!p.lines[0].ends_block && p.lines[1].ends_block);
    }

    #[test]
    fn lines_that_are_not_full_stay_apart() {
        let kept = |lines: &[(&str, f32, f32)]| -> Vec<bool> {
            blocks(lines).lines.iter().map(|l| l.ends_block).collect()
        };
        // The items of a list on a slide, with a number each, or a bullet
        // that is a drawing: about as long, but far from the margin.
        let numbered = [
            ("1 第一点说明要长一些", 60.0, 100.0),
            ("2 第二点说明要长一些啊", 60.0, 110.0),
            ("3 第三点说明", 60.0, 120.0),
        ];
        assert_eq!(kept(&numbered), [true; 3]);
        let plain = [
            ("第一点说明要长一些啊", 60.0, 100.0),
            ("第二点说明要长一些啊", 60.0, 110.0),
            ("第三点说明", 60.0, 120.0),
        ];
        assert_eq!(kept(&plain), [true; 3]);
        // English ones, the next of which starts with a long word.
        let list = [
            ("(Sans-Bold) one two three", 100.0, 100.0),
            ("(Sans-Oblique) one two three", 100.0, 110.0),
            ("(Sans) one two three", 148.0, 120.0),
        ];
        assert_eq!(kept(&list), [true; 3]);
        // On a slide, an English word that did not fit any more.
        let slide = [
            ("清晨的风从松林里吹过来带着一点潮湿", 100.0, 100.0),
            ("又在地图上画了一个圈", 100.0, 110.0),
            ("workshop里约好明天", 100.0, 120.0),
        ];
        assert_eq!(kept(&slide), [false, true, true]);
        let slide = [
            ("清晨的风从松林里吹过来带着一点潮湿", 100.0, 100.0),
            ("又在地图上画了一个圈约好明", 100.0, 110.0),
            ("workshop里约好明天", 100.0, 120.0),
        ];
        assert_eq!(kept(&slide), [false, false, true]);
        // Numbered ones that do reach the margin.
        let full = [
            ("1 第一点说明写满了整整一行没有剩下", 100.0, 100.0),
            ("2 第二点说明写满了整整一行没有剩下", 100.0, 110.0),
        ];
        assert_eq!(kept(&full), [true; 2]);
        // Close to each other, one block.
        let mut close = vec![
            line("▶快速渲染页面", 60.0, 100.0, false),
            line("▶支持搜索", 60.0, 112.0, false),
            line("●", 60.0, 124.0, false),
            line("复制文字", 80.0, 124.0, true),
        ];
        join_blocks(&mut close, 300.0);
        let ends: Vec<bool> = close.iter().map(|l| l.ends_block).collect();
        assert_eq!(ends, [true, true, false, true]);
        // One line and a bit is a paragraph if it reaches the margin.
        let short = |x: f32| {
            [
                ("清晨的风从松林里吹过来带着一点潮湿", x, 100.0),
                ("的气味。", x, 110.0),
            ]
        };
        assert_eq!(kept(&short(100.0)), [false, true]);
        assert_eq!(kept(&short(60.0)), [true, true]);
        // The last page of a paper in two columns.
        let half = [
            ("清晨的风从松林里吹过来带着一", 60.0, 100.0),
            ("点潮湿的气味小路沿着山坡向下", 60.0, 110.0),
            ("一直通到木桥旁边有人在桥头停", 60.0, 120.0),
            ("下看水里的云慢慢散开又慢慢聚", 60.0, 130.0),
            ("在一起。", 60.0, 140.0),
        ];
        assert_eq!(kept(&half), [false, false, false, false, true]);
        assert_eq!(kept(&half[2..]), [true; 3]);
    }

    #[test]
    fn one_line_that_sticks_out_does_not_matter() {
        // Into the margin, or over both columns of the page.
        let p = blocks(&[
            ("清晨的风从松林里吹过来带", 112.0, 100.0),
            ("着一点潮湿的气味小路沿着山", 106.0, 110.0),
            ("坡向下看水里的云慢慢散开又聚在一", 106.0, 120.0),
            ("起一直通到木桥旁边有。", 106.0, 130.0),
        ]);
        assert_eq!(all(&p).lines().count(), 1, "{}", all(&p));
    }

    #[test]
    fn lines_of_code_stay_apart() {
        let mut p = blocks(&[
            ("sudo apt install texlive-f", 100.0, 100.0),
            ("latexmk -xelatex main.tex ", 100.0, 110.0),
        ]);
        assert!(!p.lines[0].ends_block);
        for l in &mut p.lines {
            l.ends_block = true;
            l.mono = true;
        }
        join_blocks(&mut p.lines, 300.0);
        assert!(p.lines[0].ends_block);
    }

    #[test]
    fn the_direction_of_a_line_is_that_of_its_letters() {
        // The 2 of "x²" stands higher than the x, but the line is level.
        let mut square = line("x2", 100.0, 100.0, true);
        square.glyphs[1].rect = square.glyphs[1].rect.translate(egui::vec2(-1.0, -5.0));
        let ahead = egui::vec2(9.0, 0.0);
        assert_eq!(direction(ahead, &square.glyphs, 10.0), Vec2::X);
        // Turned text, and Chinese written down the page.
        assert_eq!(direction(-ahead.rot90(), &[], 10.0), Vec2::Y);
        let mut down = line("清晨的风", 100.0, 100.0, true);
        for (i, g) in down.glyphs.iter_mut().enumerate() {
            g.rect = Rect::from_min_size(pos2(100.0, 100.0 + 10.0 * i as f32), Vec2::splat(10.0));
        }
        assert_eq!(direction(ahead, &down.glyphs, 10.0), Vec2::Y);
        assert_eq!(direction(Vec2::ZERO, &[], 10.0), Vec2::X);
    }

    #[test]
    fn letters_are_found_in_any_form() {
        let lines = [
            line("let 𝑓(𝑥) = 𝛼 be 5 µm\u{2026}", 100.0, 100.0, true),
            line("e\u{FB03}cient, ca\u{E9}, 𝟏\u{2F00}", 100.0, 112.0, true),
            line(
                "m\u{B2} f\u{2032} \u{2122} Stra\u{DF}e ½",
                100.0,
                124.0,
                true,
            ),
        ];
        for needle in [
            "f(x)",
            "α",
            "5 μm",
            "5 µm",
            "m...",
            "efficient",
            "cafe",
            "café",
            "cafe\u{301}",
            "1一",
            "m2",
            "f'",
            "TM",
            "strasse",
            "STRAßE",
            "1/2",
            "𝛼",
        ] {
            let expected = if needle.starts_with("caf") { 0 } else { 1 };
            assert_eq!(find(&lines, needle, 10).len(), expected, "{needle}");
        }
        assert_eq!(find(&lines, "caé", 10).len(), 1);
        // Once in a glyph.
        assert_eq!(find(&lines, ".", 10).len(), 1);
        assert_eq!(find(&lines, "s", 10).len(), 2);
    }

    #[test]
    fn a_paragraph_is_chinese_or_not_as_a_whole() {
        let lines = [
            ("我们使用 LaTeX Workshop 和 MuPDF 渲染", true),
            ("The cities 北京 and 上海 are in 中国", false),
            ("数了 12 只", true),
            ("0.91 0.82", false),
        ];
        for (text, cjk) in lines {
            assert_eq!(is_mostly_cjk(&[line(text, 0.0, 0.0, true)]), cjk, "{text}");
        }
    }

    #[test]
    fn spaces_that_only_set_chinese_off_are_dropped() {
        let show = |text: &str, gaps: &[usize], size: f32| {
            let mut l = line(text, 0.0, 0.0, true);
            drop_false_spaces(&mut l.glyphs, gaps, size);
            l.glyphs.iter().map(|g| g.c).collect::<String>()
        };
        // The gap is 6 wide.
        assert_eq!(
            show("在 Blue Lake 的方", &[1, 6, 11], 12.0),
            "在Blue Lake的方"
        );
        assert_eq!(show("数了 12 只", &[2, 5], 12.0), "数了12只");
        // One that is in the text stays, and so does a wide one.
        assert_eq!(show("在 Blue Lake 的方", &[6], 12.0), "在 Blue Lake 的方");
        assert_eq!(show("图一 标题", &[2], 9.0), "图一 标题");
        assert_eq!(show("• 第一条", &[1], 12.0), "• 第一条");
        assert_eq!(show("[1] 张三 A", &[3, 6], 12.0), "[1] 张三A");
        assert_eq!(
            show("见 [1] 的 A. 风", &[1, 5, 7, 10], 12.0),
            "见[1]的A. 风"
        );
        assert_eq!(show(" 的", &[0], 12.0), " 的");
    }

    #[test]
    fn chinese_is_found_over_line_ends_and_spaces() {
        let lines = [
            line("沿着山坡向下看Blue", 100.0, 100.0, true),
            line("Lake 的云慢", 100.0, 120.0, true),
            line("慢散开", 100.0, 140.0, true),
        ];
        let hits = find(&lines, "慢慢散开", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].len(), 2);
        assert_eq!(hits[0][0].min, pos2(100.0 + 7.0 * 6.0, 119.0));
        assert_eq!(hits[0][1].max, pos2(118.0, 151.0));
        for needle in ["blue lake的", "Blue Lake 的", "看 BLUE", "山坡"] {
            assert_eq!(find(&lines, needle, 10).len(), 1, "{needle}");
        }
        assert_eq!(find(&lines, "山路", 10).len(), 0);
        assert_eq!(find(&lines, " ", 10).len(), 0);
        assert_eq!(find(&lines, "慢", 1).len(), 1);
        assert_eq!(find(&lines, "慢慢慢", 10).len(), 0);
    }

    #[test]
    fn words_are_found_however_the_page_sets_them() {
        let lines = [
            line("Newton\u{2019}s  method in a two-", 100.0, 100.0, false),
            line("dimensional pre-", 100.0, 112.0, false),
            line(
                "viewer, \u{201C}quoted\u{201D} 10\u{2013}20",
                100.0,
                124.0,
                true,
            ),
            line("The End - ", 100.0, 150.0, true),
            line("of it", 100.0, 162.0, true),
        ];
        let count = |needle: &str| find(&lines, needle, 10).len();
        for needle in [
            "Newton's",
            "newton\u{2019}s method",
            "two-dimensional",
            "twodimensional",
            "previewer",
            "a two-dimensional previewer",
            "\"quoted\"",
            "10-20",
            "end - of it ",
            "two-",
            "pre",
        ] {
            assert_eq!(count(needle), 1, "{needle}");
        }
        for needle in ["two dimensional", "endof", "the endo", "newtons", "-of"] {
            assert_eq!(count(needle), 0, "{needle}");
        }
        let hits = find(&lines, "two-dimensional", 10);
        assert_eq!(hits[0].len(), 2);
        assert_eq!(hits[0][0].max.x, lines[0].rect.max.x);
        assert_eq!(hits[0][1].width(), 11.0 * 6.0);
        // One match after the other, not one inside the other.
        let aaaa = [line("aaaa", 0.0, 0.0, true)];
        assert_eq!(find(&aaaa, "aa", 10).len(), 2);
        assert_eq!(find(&[], "a", 10).len(), 0);
    }

    /// Text turned a quarter round in the margin, as on the first page of
    /// a paper from arXiv, does not take what is between paragraphs.
    #[test]
    fn turned_text_in_the_margin_is_not_beside_the_page() {
        let mut stamp = line("arXiv:2401.01234v1 [cs.CL] 2 Jan", 0.0, 0.0, true);
        for (i, g) in stamp.glyphs.iter_mut().enumerate() {
            let at = pos2(30.0, 400.0 - 6.0 * i as f32);
            g.rect = Rect::from_min_size(at, egui::vec2(10.0, 6.0));
        }
        stamp.dir = -Vec2::Y;
        stamp.rect = stamp
            .glyphs
            .iter()
            .fold(Rect::NOTHING, |r, g| r.union(g.rect));
        let p = PageContent {
            lines: vec![
                line("The first paragraph", 100.0, 200.0, true),
                line("and the second one", 100.0, 300.0, true),
                stamp,
            ],
        };
        let line_at = |x, y| p.cursor_at(pos2(x, y)).map(|c| c.line);
        assert_eq!(line_at(300.0, 235.0), Some(0));
        assert_eq!(line_at(150.0, 280.0), Some(1));
        assert_eq!(line_at(150.0, 700.0), Some(1));
        // On it and next to it, it is the one.
        assert_eq!(line_at(35.0, 300.0), Some(2));
        assert_eq!(line_at(25.0, 330.0), Some(2));
    }

    #[test]
    fn marked_boxes_follow_the_lines() {
        let p = page();
        let r = p.rects(Cursor { line: 1, glyph: 4 }, Cursor { line: 3, glyph: 5 });
        assert_eq!(r.len(), 3);
        // From the fifth glyph to the end of the line, as high as the line.
        assert_eq!(r[0].min, pos2(124.0, 129.0));
        assert_eq!(r[0].max, pos2(100.0 + 39.0 * 6.0, 141.0));
        assert_eq!(r[1].min.x, 100.0);
        assert_eq!(r[2].max.x, 130.0);
        assert!(
            p.rects(Cursor { line: 1, glyph: 4 }, Cursor { line: 1, glyph: 4 })
                .is_empty()
        );
        // Text turned a quarter round: places go along it, down the page.
        let turned = Line {
            rect: Rect::from_min_max(pos2(50.0, 100.0), pos2(60.0, 130.0)),
            glyphs: "abc"
                .chars()
                .enumerate()
                .map(|(i, c)| Glyph {
                    c,
                    rect: Rect::from_min_size(
                        pos2(50.0, 100.0 + 10.0 * i as f32),
                        egui::vec2(10.0, 10.0),
                    ),
                })
                .collect(),
            dir: Vec2::Y,
            ends_block: true,
            ..line("", 0.0, 0.0, true)
        };
        assert_eq!(turned.glyph_at(pos2(55.0, 112.0)), 1);
        assert_eq!(turned.glyph_at(pos2(55.0, 200.0)), 3);
    }

    #[test]
    fn a_selection_reaches_over_pages() {
        let pages: HashMap<usize, Arc<PageContent>> =
            [(3, Arc::new(page())), (4, Arc::new(page()))].into();
        // Dragged upwards, from page 5 back into page 4.
        let s = Selection {
            anchor: (4, Cursor { line: 0, glyph: 1 }),
            focus: (3, Cursor { line: 4, glyph: 5 }),
        };
        assert_eq!(s.pages(), 3..=4);
        assert_eq!(s.text(&pages).as_deref(), Some("words\nA"));
        assert_eq!(s.rects(3, &pages[&3]).len(), 1);
        assert_eq!(s.rects(4, &pages[&4]).len(), 1);
        assert!(s.rects(5, &pages[&4]).is_empty());
        // The text of a page in between is not known yet.
        let far = Selection {
            anchor: (1, Cursor { line: 0, glyph: 0 }),
            focus: (4, Cursor { line: 0, glyph: 1 }),
        };
        assert_eq!(far.text(&pages), None);
        // From the end of the heading: the copy starts with the words
        // after it, not with the line break.
        let after = Selection {
            anchor: (3, Cursor { line: 0, glyph: 9 }),
            focus: (3, Cursor { line: 1, glyph: 3 }),
        };
        assert_eq!(after.text(&pages).as_deref(), Some("The"));
        let none = Selection {
            anchor: (3, Cursor { line: 2, glyph: 2 }),
            focus: (3, Cursor { line: 2, glyph: 2 }),
        };
        assert!(none.is_empty());
        assert_eq!(none.text(&pages).as_deref(), Some(""));
    }

    /// A line of Chinese text of `n` characters 10 wide, the last a mark if
    /// `mark` is one, starting at `(x, y)`; each is a block of its own.
    fn zh(n: usize, mark: char, x: f32, y: f32) -> Line {
        let glyphs: Vec<Glyph> = (0..n)
            .map(|i| Glyph {
                c: if i + 1 == n { mark } else { '字' },
                rect: Rect::from_min_size(pos2(x + 10.0 * i as f32, y), egui::vec2(10.0, 10.0)),
            })
            .collect();
        let rect = glyphs.iter().fold(Rect::NOTHING, |r, g| r.union(g.rect));
        Line {
            rect,
            glyphs,
            ..line("", 0.0, 0.0, true)
        }
    }

    /// How many lines each paragraph of a page has.
    fn paragraphs(mut lines: Vec<Line>, width: f32) -> Vec<usize> {
        let gaps = vec![Vec::new(); lines.len()];
        set_paragraphs(&mut lines, &gaps, width);
        let paragraphs = lines.split_inclusive(|l| l.ends_block);
        paragraphs.map(|p| p.len()).collect()
    }

    #[test]
    fn a_table_does_not_keep_text_from_being_joined() {
        // Three lines of text, and more rows of a table narrower than it.
        let mut lines = vec![
            zh(38, '字', 120.0, 100.0),
            zh(40, '字', 100.0, 116.0),
            zh(9, '。', 100.0, 132.0),
        ];
        for row in 0..12 {
            let y = 170.0 + 16.0 * row as f32;
            lines.push(zh(5, '字', 160.0, y));
            lines.push(zh(5, '字', 250.0, y));
            lines.push(zh(3, '字', 340.0, y));
        }
        let joined = paragraphs(lines, 600.0);
        assert_eq!(joined[0], 3);
        assert!(joined[1..].iter().all(|&n| n == 1));

        // Nor is the caption joined to the first row.
        let caption = vec![
            zh(38, '字', 120.0, 100.0),
            zh(40, '字', 100.0, 116.0),
            zh(21, '字', 160.0, 160.0),
            zh(5, '字', 160.0, 176.0),
            zh(5, '字', 250.0, 176.0),
            zh(3, '字', 340.0, 176.0),
        ];
        assert_eq!(paragraphs(caption, 600.0), [2, 1, 1, 1, 1]);
    }

    #[test]
    fn lines_broken_by_hand_at_one_place_stay_apart() {
        // A poem, by itself and with text around it.
        let poem = |y: f32| (0..4).map(move |i| zh(12, '。', 160.0, y + 16.0 * i as f32));
        assert_eq!(paragraphs(poem(100.0).collect(), 600.0), [1, 1, 1, 1]);
        let body = [
            zh(32, '字', 153.0, 100.0),
            zh(34, '字', 133.0, 116.0),
            zh(9, '。', 133.0, 132.0),
        ];
        let page = body.iter().cloned().chain(poem(170.0)).collect();
        assert_eq!(paragraphs(page, 612.0), [3, 1, 1, 1, 1]);

        // Lines of an address, each about as long as the other.
        let address = [17, 17, 16, 17].iter().enumerate();
        let address = address.map(|(i, &n)| zh(n, '字', 133.0, 170.0 + 16.0 * i as f32));
        let page = body.into_iter().chain(address).collect();
        assert_eq!(paragraphs(page, 612.0), [3, 1, 1, 1, 1]);
    }

    #[test]
    fn a_quotation_is_joined_like_the_text_around_it() {
        let mut lines = Vec::new();
        for i in 0..9 {
            lines.push(zh(40, '字', 100.0, 100.0 + 16.0 * i as f32));
        }
        // Set in by three at both sides, with a mark that sticks out.
        for i in 0..4 {
            let mark = if i == 1 { '，' } else { '字' };
            let n = if i == 1 { 35 } else { 34 };
            lines.push(zh(n, mark, 130.0, 260.0 + 16.0 * i as f32));
        }
        lines.push(zh(6, '。', 130.0, 324.0));
        assert_eq!(paragraphs(lines, 600.0), [9, 5]);
    }

    #[test]
    fn text_around_shows_where_a_footnote_ends() {
        // The right margin is far wider than the left one.
        let mut lines = vec![
            zh(38, '字', 80.0, 100.0),
            zh(40, '字', 60.0, 116.0),
            zh(40, '字', 60.0, 132.0),
        ];
        let small = |mut l: Line| {
            l.size = 8.0;
            l
        };
        lines.push(small(zh(40, '字', 60.0, 700.0)));
        lines.push(small(zh(9, '。', 60.0, 713.0)));
        assert_eq!(paragraphs(lines, 600.0), [3, 2]);
    }

    #[test]
    fn a_line_that_sticks_out_a_little_is_not_the_edge() {
        let mut lines: Vec<Line> = (0..6)
            .map(|i| line(&"word ".repeat(16), 100.0, 100.0 + 20.0 * i as f32, true))
            .collect();
        // By half the font size: a word too long for the line.
        lines[2].rect.max.x += 5.0;
        assert_eq!(paragraphs(lines, 680.0), [6]);
    }

    #[test]
    fn cells_of_several_lines_are_copied_in_one_piece() {
        let page = PageContent {
            lines: vec![
                line("Name", 100.0, 100.0, false),
                line("Description", 160.0, 100.0, false),
                line("Rate", 100.0, 112.0, false),
                line("Size of", 160.0, 112.0, false),
                line("the", 220.0, 112.0, false),
                line("op-", 250.0, 112.0, false),
                line("timization", 160.0, 124.0, false),
                line("0.1", 260.0, 112.0, false),
                line("Drop", 100.0, 136.0, false),
                line("Chance", 160.0, 136.0, true),
            ],
        };
        let mut out = String::new();
        let end = Cursor { line: 9, glyph: 6 };
        page.text(Cursor { line: 0, glyph: 0 }, end, &mut out);
        let copied = "Name Description\nRate Size of the optimization 0.1\nDrop Chance";
        assert_eq!(out, copied);
    }

    #[test]
    fn code_in_single_spacing_keeps_its_lines() {
        let mono = |mut l: Line| {
            l.mono = true;
            l
        };
        let lines = vec![
            mono(line("for i in x:", 100.0, 100.0, false)),
            mono(line("print(i)", 124.0, 112.0, true)),
            // With a number at each line.
            line("1", 80.0, 130.0, false),
            mono(line("for i in x:", 100.0, 130.0, false)),
            line("2", 80.0, 142.0, false),
            mono(line("print(i)", 124.0, 142.0, true)),
        ];
        assert_eq!(paragraphs(lines, 600.0), [1, 1, 2, 2]);

        assert!(is_even(&[('i', 5.0), ('m', 5.0), ('1', 5.0)]));
        assert!(!is_even(&[('i', 3.0), ('m', 8.0)]));
        // Letters that are all wide say nothing.
        assert!(!is_even(&[('o', 5.0), ('n', 5.0)]));
    }

    /// Not a test of speed as such: with a cost that grows with the third
    /// power of the number of lines, this would take very long.
    #[test]
    fn a_page_of_very_many_lines_is_no_trouble() {
        let lines = (0..1000).map(|i| {
            let n = 30 + (i * 7919) % 23;
            zh(n, '字', (i % 5) as f32 * 7.3, 16.0 * i as f32)
        });
        assert!(paragraphs(lines.collect(), 600.0).len() > 10);
    }
}
