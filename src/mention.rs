//! What the text says of other places in the document where it has no links:
//! "[12]" is an entry of the references, "(3)" an equation, "Fig. 3" a figure
//! and "Theorem 3" a theorem. Many papers come without links, and there this
//! tells what the pointer is on.
//!
//! A number in brackets can be many things: an interval, an item of a list, a
//! year. It only counts if the words around it say what it is, and if there
//! is one place in the document, and not more, that it can be of. A line that
//! begins with "Fig. 3" is the caption of it, or one of the text that goes on
//! with these words: what comes after them tells, and where the line is.
//!
//! Kept free of PDF and widget types, so that it can be tested directly.
//! All positions are in points from the top left corner of the page.

use std::collections::HashMap;

use egui::{Pos2, Rect, pos2};

use crate::refer::{self, Scene};
use crate::text::{Glyph, Line, PageContent, is_cjk};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// An entry of the list of references.
    Entry,
    Equation,
    /// These three have a caption.
    Figure,
    Table,
    Algorithm,
    /// These have a text of their own that begins with their name. Each kind
    /// is told from the others: they can share their numbers or not.
    Theorem,
    Lemma,
    Proposition,
    Corollary,
    Definition,
    Assumption,
    Remark,
    Example,
    Property,
    Claim,
    Conjecture,
}

impl Kind {
    pub fn has_caption(self) -> bool {
        matches!(self, Kind::Figure | Kind::Table | Kind::Algorithm)
    }
}

/// A number in the text that is that of something else.
#[derive(Clone, Debug, PartialEq)]
pub struct Mention {
    pub kind: Kind,
    /// The number as it is compared: `12`, `3.5a`.
    pub label: String,
    /// What it is a part of if that is one number: of "3-5" in "Figs. 3-5",
    /// which can also be the figures from 3 to 5.
    pub joined: Option<String>,
    /// Where it is on the page: of several in one pair of brackets, this one.
    pub rect: Rect,
}

/// How many characters there can be in the brackets around a source, with
/// what is said of it: "[12, Theorem 3.1]".
const MAX_IN_BRACKETS: usize = 60;
/// How many lines there can be from one entry of a list of references to the
/// next one, with what is between two columns or pages.
const MAX_ENTRY: usize = 60;
/// How many entries in a row can be missing: their numbers may not be read as
/// such, in a paper that was scanned.
const MAX_MISSING: u32 = 2;
/// A list this long is one of references whatever is above it.
const LONG_LIST: usize = 4;

/// The number that is at `p` on a page, if it is that of something else.
pub fn at(page: &PageContent, p: Pos2) -> Option<Mention> {
    let lines = &page.lines;
    let is_here = |l: &Line| l.is_level() && !l.mono && l.rect.expand(1.0).contains(p);
    let here = lines.iter().enumerate().filter(|(_, l)| is_here(l));
    // A bracket can be closed on the next line, and the words that say what
    // is in it can be on the line before.
    here.flat_map(|(i, _)| {
        let mut first = i;
        while first > 0 && i - first < 2 && !lines[first - 1].ends_block {
            first -= 1;
        }
        let mut end = i + 1;
        while end < lines.len() && end - i < 3 && !lines[end - 1].ends_block {
            end += 1;
        }
        all_in(&lines[first..end])
    })
    .find(|m| m.rect.expand(1.0).contains(p))
}

/// All such numbers in some lines of a paragraph.
fn all_in(lines: &[Line]) -> Vec<Mention> {
    let text = Text::of(lines);
    let mut found = Vec::new();
    // Where the last equation mentioned ends.
    let mut last = None;
    let mut i = 0;
    while i < text.0.len() {
        let end = match text.c(i) {
            '[' => text.sources(i, &mut found),
            _ => text.named(i, &mut found).or_else(|| {
                let end = text.equation(i, last, &mut found);
                last = end.or(last);
                end
            }),
        };
        i = end.unwrap_or(i + 1);
    }
    found
}

/// A character of some lines, with one kind of each bracket and dash.
struct Char {
    c: char,
    rect: Rect,
    /// Between two lines, or a space.
    is_gap: bool,
    /// The size of its line.
    size: f32,
    /// Most of the line it is in are words.
    in_words: bool,
}

struct Text(Vec<Char>);

/// The same sign for all its forms.
fn plain(c: char) -> char {
    match c {
        '［' | '【' => '[',
        '］' | '】' => ']',
        '（' => '(',
        '）' => ')',
        '\u{2010}'..='\u{2015}' | '\u{2212}' | '－' => '-',
        '，' | '、' => ',',
        '；' => ';',
        '．' => '.',
        '\u{2032}' | '\u{2019}' => '\'',
        _ => c,
    }
}

impl Text {
    fn of(lines: &[Line]) -> Text {
        let mut all: Vec<Char> = Vec::new();
        for l in lines {
            // A word that goes on here: "Theo-", "rem 1", or in Chinese, where
            // there is no sign for it.
            let last = all.iter().rev().find(|c| !c.is_gap).map(|c| c.c);
            let first = l.glyphs.iter().map(|g| g.c).find(|c| !c.is_whitespace());
            let is_broken = match (last, first) {
                (Some('-'), Some(c)) => {
                    let before = all.iter().rev().filter(|c| !c.is_gap).nth(1);
                    let is_of = |of: fn(char) -> bool| before.is_some_and(|b| of(b.c)) && of(c);
                    c.is_lowercase() && is_of(char::is_alphabetic) || is_of(|c| c.is_ascii_digit())
                }
                (Some(a), Some(b)) => is_cjk(a) && is_cjk(b),
                _ => false,
            };
            if is_broken {
                all.pop_if(|c| c.is_gap);
                if first.is_some_and(char::is_lowercase) {
                    all.pop_if(|c| c.c == '-');
                }
            }
            let in_words = refer::is_wordy(l);
            let char = |g: &Glyph| Char {
                c: plain(g.c),
                rect: g.rect,
                is_gap: g.c.is_whitespace(),
                size: l.size,
                in_words,
            };
            all.extend(l.glyphs.iter().map(char));
            all.push(Char {
                c: ' ',
                rect: Rect::NOTHING,
                is_gap: true,
                size: l.size,
                in_words,
            });
        }
        // One space for several.
        all.dedup_by(|b, a| a.is_gap && b.is_gap);
        Text(all)
    }

    fn c(&self, i: usize) -> char {
        self.0.get(i).map_or(' ', |c| c.c)
    }

    /// The first character from `i` on that is not a space.
    fn skip_gap(&self, i: usize) -> usize {
        if self.0.get(i).is_some_and(|c| c.is_gap) {
            i + 1
        } else {
            i
        }
    }

    /// The digits from `i` on, at most `max`: where they end.
    fn digits(&self, i: usize, max: usize) -> Option<usize> {
        let n = (i..self.0.len()).take_while(|&j| self.c(j).is_ascii_digit());
        let n = n.count();
        (1..=max).contains(&n).then_some(i + n)
    }

    fn string(&self, from: usize, to: usize) -> String {
        (from..to.min(self.0.len())).map(|i| self.c(i)).collect()
    }

    fn hull(&self, from: usize, to: usize) -> Rect {
        let shown = self.0[from..to].iter().filter(|c| !c.is_gap);
        // Of two lines, the part on the first one.
        let mut hull = Rect::NOTHING;
        for c in shown {
            if hull.is_positive() && c.rect.left() < hull.left() {
                break;
            }
            hull = hull.union(c.rect);
        }
        hull
    }

    /// What is before `i`, but for a space: the word that ends there, in
    /// small letters, or else the sign.
    fn word_before(&self, i: usize) -> String {
        let mut end = i;
        while end > 0 && self.0[end - 1].is_gap {
            end -= 1;
        }
        // Of an abbreviation, "Eq."
        let stop = end > 1 && self.c(end - 1) == '.' && self.c(end - 2).is_alphabetic();
        let end = end - usize::from(stop);
        let is_letter = |c: char| c.is_alphabetic() && !is_cjk(c);
        let start = (0..end).rev().take_while(|&j| is_letter(self.c(j))).last();
        match start {
            Some(start) => self.string(start, end).to_lowercase(),
            None if end > 0 => self.c(end - 1).to_string(),
            None => String::new(),
        }
    }

    fn word_after(&self, i: usize) -> String {
        let start = self.skip_gap(i);
        let is_letter = |c: char| c.is_alphabetic() && !is_cjk(c);
        let end = (start..self.0.len()).take_while(|&j| is_letter(self.c(j)));
        match end.last() {
            Some(end) => self.string(start, end + 1).to_lowercase(),
            None => self.c(start).to_string(),
        }
    }

    /// The numbers in the brackets that open at `open`, if they are those of
    /// sources: "[3]", "[3, 5]", "[3-7]", "[3, p. 12]". Returns where the
    /// brackets close.
    fn sources(&self, open: usize, found: &mut Vec<Mention>) -> Option<usize> {
        let until = (open + 1..self.0.len()).take(MAX_IN_BRACKETS);
        let close = until.clone().find(|&i| matches!(self.c(i), ']' | '['))?;
        if self.c(close) != ']' {
            return None;
        }
        // Each number from where to where, and whether a range ends with it.
        let mut numbers: Vec<(usize, usize, bool)> = Vec::new();
        let (mut i, mut to_here) = (self.skip_gap(open + 1), false);
        loop {
            let end = self.digits(i, 3)?;
            if self.c(i) == '0' {
                return None;
            }
            numbers.push((i, end, to_here));
            i = self.skip_gap(end);
            match self.c(i) {
                ']' => break,
                ',' | ';' => to_here = false,
                '-' | '~' | '～' => to_here = true,
                _ => return None,
            }
            i = self.skip_gap(i + 1);
            if !to_here && !self.c(i).is_ascii_digit() {
                // What is said of the last one: "p. 12". It begins with a
                // word, and not with a variable.
                let next = self.c(i + 1);
                if !self.c(i).is_alphabetic() || !(next.is_alphanumeric() || next == '.') {
                    return None;
                }
                break;
            }
        }
        let value = |&(from, to, _): &(usize, usize, bool)| -> u32 {
            self.string(from, to).parse().unwrap_or(0)
        };
        let goes_up = |p: &[(usize, usize, bool)]| !p[1].2 || value(&p[1]) > value(&p[0]);
        if !numbers.windows(2).all(goes_up) || !self.can_be_sources(open, &numbers) {
            return None;
        }
        let last = numbers.len() - 1;
        for (n, &(from, to, _)) in numbers.iter().enumerate() {
            // With the brackets at its side.
            let from_here = if n == 0 { open } else { from };
            let to_here = if n == last && self.skip_gap(to) == close {
                close + 1
            } else {
                to
            };
            let mut rect = self.hull(from_here, to_here);
            if !rect.is_positive() {
                rect = self.hull(from, to);
            }
            found.push(Mention {
                kind: Kind::Entry,
                label: self.string(from, to),
                joined: None,
                rect,
            });
        }
        Some(close + 1)
    }

    /// Whether what is before the brackets, open at `open`, does not say that
    /// it is something else: an index, "x[1]", or an interval.
    fn can_be_sources(&self, open: usize, numbers: &[(usize, usize, bool)]) -> bool {
        let bracket = &self.0[open];
        if let Some(before) = open.checked_sub(1).map(|i| &self.0[i])
            && !before.is_gap
        {
            let raised = before.rect.bottom() - bracket.rect.bottom() > 0.12 * before.size;
            let letters = (0..open).rev().map(|i| self.c(i));
            let letters = letters.take_while(|c| c.is_alphanumeric() && !is_cjk(*c));
            // One or two letters are a variable.
            if !raised && (before.c.is_ascii_digit() || (1..3).contains(&letters.count())) {
                return false;
            }
        }
        let mut before = (0..open).rev().filter(|&i| !self.0[i].is_gap);
        let sign = before.next().map_or(' ', |i| self.c(i));
        let is_operator = "∈∉⊂⊆⊃=≠≈≡<>≤≥×·+±∪∩∼~|∥/^*{".contains(sign);
        // "[3]-[7]"
        let is_minus = sign == '-' && before.next().is_none_or(|i| self.c(i) != ']');
        if is_operator || is_minus {
            return false;
        }
        if numbers.len() == 1 {
            return true;
        }
        let interval = ["interval", "intervals", "range", "ranges", "间", "围"];
        let word = self.word_before(open);
        // Several numbers can be most of a short line.
        let is_word = word.chars().count() > 2 || word.chars().any(is_cjk);
        (bracket.in_words || is_word) && !interval.contains(&word.as_str())
    }

    /// The number of an equation from `i` on, as in "(3.5a)" or "(A.1)":
    /// where it ends.
    fn number(&self, i: usize) -> Option<usize> {
        self.number_with(i, ".-")
    }

    /// The same with these signs between its parts.
    fn number_with(&self, i: usize, signs: &str) -> Option<usize> {
        // The letter of an appendix.
        let mut i = i;
        if self.c(i).is_ascii_uppercase() {
            i += 1 + usize::from(signs.contains(self.c(i + 1)));
        }
        i = self.digits(i, 3)?;
        for _ in 0..2 {
            if signs.contains(self.c(i))
                && let Some(end) = self.digits(i + 1, 3)
            {
                i = end;
            }
        }
        i += usize::from(self.c(i).is_ascii_lowercase());
        i += usize::from(matches!(self.c(i), '\'' | '*'));
        Some(i)
    }

    /// The number of an equation at `i`: in brackets, or after a word for it
    /// as in "Eq. 3". `last` is where the one before ends. Returns where this
    /// one does.
    fn equation(&self, i: usize, last: Option<usize>, found: &mut Vec<Mention>) -> Option<usize> {
        let in_brackets = self.c(i) == '(';
        let from = if in_brackets { self.skip_gap(i + 1) } else { i };
        if !in_brackets && !(self.c(i).is_ascii_digit() || self.c(i).is_ascii_uppercase()) {
            return None;
        }
        let to = self.number(from)?;
        let mut end = to;
        if in_brackets {
            end = self.skip_gap(to);
            if self.c(end) != ')' {
                return None;
            }
            end += 1;
        }
        let before = self.word_before(i);
        // Nothing is between a function and its argument.
        let is_attached = i > 0 && self.c(i - 1).is_alphanumeric() && !is_cjk(self.c(i - 1));
        if is_attached && !(in_brackets && is_equation_word(&before)) {
            return None;
        }
        let said = is_equation_word(&before) || self.is_formula(i);
        let certain = if in_brackets {
            said || last.is_some_and(|last| self.goes_on(last, i)) || self.is_equation(i, end)
        } else {
            // Not the first letter of a word, nor a number that goes on.
            let after = self.c(end);
            said && (!after.is_alphanumeric() || is_cjk(after))
                && !(after == '.' && self.c(end + 1).is_ascii_digit())
        };
        if !certain || self.is_elsewhere(end) {
            return None;
        }
        found.push(Mention {
            kind: Kind::Equation,
            label: label(&self.string(from, to)),
            joined: None,
            rect: self.hull(i, end),
        });
        Some(end)
    }

    /// The word for something with a number that begins at `i`: what it is,
    /// whether it is for several, and where the number after it begins.
    fn name(&self, i: usize) -> Option<(Kind, bool, usize)> {
        let first = self.c(i);
        let before = i.checked_sub(1).map_or(' ', |j| self.c(j));
        if is_cjk(first) {
            let is_here = |w: &str| w.chars().enumerate().all(|(n, c)| self.c(i + n) == c);
            let words = CHINESE.iter();
            let mut words = words.flat_map(|(kind, words)| words.iter().map(|w| (*kind, *w)));
            let (kind, word) = words.find(|(_, w)| is_here(w))?;
            let before: String = (0..i)
                .rev()
                .filter(|&j| !self.0[j].is_gap)
                .take(2)
                .map(|j| self.c(j))
                .collect();
            if !can_come_before(&before, word) {
                return None;
            }
            return Some((kind, false, self.skip_gap(i + word.chars().count())));
        }
        if !first.is_ascii_alphabetic() || before.is_alphanumeric() && !is_cjk(before) {
            return None;
        }
        let end = (i..self.0.len()).take_while(|&j| self.c(j).is_ascii_alphabetic());
        let end = i + end.take(16).count();
        let word = self.string(i, end).to_lowercase();
        let one = |w: &(&str, &str, Kind, bool)| (w.0 == word).then_some((w.2, false, w.3));
        let many = |w: &(&str, &str, Kind, bool)| (w.1 == word).then_some((w.2, true, w.3));
        let known = ENGLISH.iter().find_map(|w| one(w).or_else(|| many(w)));
        let (kind, several, can_be_small) = known?;
        if first.is_ascii_lowercase() && !can_be_small {
            return None;
        }
        // Numbered apart: "Extended Data Fig. 3".
        let before = self.word_before(i);
        if [
            "supplementary",
            "supplemental",
            "supporting",
            "data",
            "extended",
        ]
        .contains(&before.as_str())
        {
            return None;
        }
        // Not the name of a program, "algorithm2e".
        if first.is_ascii_lowercase() && self.c(end).is_ascii_digit() {
            return None;
        }
        let stop = usize::from(self.c(end) == '.');
        Some((kind, several, self.skip_gap(end + stop)))
    }

    /// The number of a figure, a table or the like at `i`, with these signs
    /// between its parts: where it ends. It can be a Roman one, after a word
    /// with a capital.
    fn number_of_name(&self, i: usize, signs: &str, roman: bool) -> Option<usize> {
        let ends = |end: usize| {
            let after = self.c(end);
            let goes_on = after.is_alphanumeric() && !is_cjk(after);
            // "2.5.1.3", "3%"
            let more = ".-".contains(after) && self.c(end + 1).is_ascii_digit() && signs == ".-";
            !goes_on && !more && !"%°".contains(after)
        };
        if let Some(end) = self.number_with(i, signs) {
            // Up to the number of a note.
            let first = &self.0[i].rect;
            let is_raised = |c: &Char| {
                let up = first.bottom() - c.rect.bottom();
                let is_small = c.rect.height() < 0.85 * first.height();
                c.c.is_alphanumeric() && is_small && up > 0.12 * first.height()
            };
            if let Some(note) = (i..end).find(|&j| is_raised(&self.0[j])) {
                let is_sign = self.c(note - 1) == '.';
                return Some(note - usize::from(is_sign)).filter(|&end| end > i);
            }
            return Some(end).filter(|&end| ends(end) || self.0.get(end).is_some_and(is_raised));
        }
        let of_roman = |&j: &usize| "IVXL".contains(self.c(j));
        let end = i + (i..self.0.len()).take_while(of_roman).take(8).count();
        (roman && end > i && ends(end)).then_some(end)
    }

    /// Where the parts end that are named after a number at `i`: "(a)",
    /// "(a)-(c)", "(a, b)".
    fn parts(&self, i: usize) -> usize {
        let part = |i: usize| -> Option<usize> {
            if self.c(i) != '(' {
                return None;
            }
            let close = (i + 1..i + 8).find(|&j| self.c(j) == ')')?;
            let letter = |j: usize| self.c(j).is_ascii_lowercase();
            let alone = |j: usize| !letter(j) || !letter(j - 1);
            let is_sign = |j: usize| letter(j) || ",- ".contains(self.c(j));
            let inside = i + 1..close;
            (letter(i + 1) && inside.clone().all(is_sign) && inside.skip(1).all(alone))
                .then_some(close + 1)
        };
        let Some(mut end) = part(i).or_else(|| part(self.skip_gap(i))) else {
            return i;
        };
        while self.c(end) == '-'
            && let Some(next) = part(end + 1)
        {
            end = next;
        }
        end
    }

    /// The boxes of what is from `from` to `to`: one for each line.
    fn boxes(&self, from: usize, to: usize) -> Vec<Rect> {
        let mut boxes: Vec<Rect> = Vec::new();
        for c in self.0[from..to].iter().filter(|c| !c.is_gap) {
            match boxes.last_mut() {
                Some(last) if c.rect.left() >= last.left() => *last = last.union(c.rect),
                _ => boxes.push(c.rect),
            }
        }
        boxes
    }

    /// The figures, the tables, the theorems and so on named from `i` on:
    /// "Fig. 3", "Tables 1 and 2", "图 3 和图 4". Returns where that ends.
    fn named(&self, i: usize, found: &mut Vec<Mention>) -> Option<usize> {
        let (kind, several, mut from) = self.name(i)?;
        let chinese = is_cjk(self.c(i));
        // "3-5" is one number, but after the word for several it can be a range.
        let signs = if several { "." } else { ".-" };
        let roman = self.c(i).is_uppercase() && matches!(kind, Kind::Figure | Kind::Table);
        // Each from where to where, with what is said of its parts.
        let mut numbers: Vec<(usize, usize, usize)> = Vec::new();
        while let Some(to) = self.number_of_name(from, signs, roman) {
            let end = if kind.has_caption() {
                self.parts(to)
            } else {
                to
            };
            if chinese && self.is_counted(end, kind) {
                break;
            }
            // "In Figs. 3 and 4, 5 lines": of a list, what comes next is told
            // by a comma, a word or its end.
            let after_comma = numbers.last().is_some_and(|n| {
                let between = self.string(n.2, from).to_lowercase();
                between.contains(',') && !between.contains("and") && !between.contains('&')
            });
            let next = self.skip_gap(end);
            let next_word = self.word_after(end);
            let goes_on = ",;.)&-".contains(self.c(next))
                || matches!(next_word.as_str(), "and" | "or" | "to")
                || next >= self.0.len();
            if after_comma && !chinese && !goes_on {
                break;
            }
            numbers.push((from, to, end));
            let Some(next) = self.next_of_several(end, several, chinese) else {
                break;
            };
            from = next;
        }
        let &(_, _, end) = numbers.last()?;
        if self.is_of_another_paper(i, end) {
            return Some(end);
        }
        for (n, &(from, to, end)) in numbers.iter().enumerate() {
            let is_joined = |a: usize, b: usize| b == a + 1 && self.c(a) == '-';
            let joined = if n > 0 && is_joined(numbers[n - 1].1, from) {
                Some(self.string(numbers[n - 1].0, to))
            } else if let Some(next) = numbers.get(n + 1)
                && is_joined(to, next.0)
            {
                Some(self.string(from, next.1))
            } else {
                None
            };
            for rect in self.boxes(if n == 0 { i } else { from }, end) {
                found.push(Mention {
                    kind,
                    label: label(&self.string(from, to)),
                    joined: joined.as_deref().map(label),
                    rect,
                });
            }
        }
        Some(end)
    }

    /// Where the next number is in a row of them, after one that ends at
    /// `end`: "3 and 4", "3-5", "3、4".
    fn next_of_several(&self, end: usize, several: bool, chinese: bool) -> Option<usize> {
        let at = self.skip_gap(end);
        if chinese {
            let is_between = |c: char| "和与及或至到~～,".contains(c);
            return is_between(self.c(at)).then(|| self.skip_gap(at + 1));
        }
        if !several {
            // "in Tab. 1 and 2.": what ends there is not counted.
            let is_and = self.string(at, at + 3) == "and" && self.c(at + 3).is_whitespace();
            let next = self.skip_gap(at + 3);
            let to = self
                .number_with(next, ".-")
                .filter(|_| is_and && at > end)?;
            let is_end = to >= self.0.len() || ",;.)]".contains(self.c(to));
            return is_end.then_some(next);
        }
        let mut at = at;
        if ",-&~".contains(self.c(at)) {
            at = self.skip_gap(at + 1);
        } else if at == end {
            return None;
        }
        for word in ["and", "or", "to", "through", "&"] {
            let n = word.chars().count();
            let is_here = word.chars().enumerate().all(|(n, c)| self.c(at + n) == c);
            if is_here && self.c(at + n).is_whitespace() {
                return Some(self.skip_gap(at + n));
            }
        }
        // Something has to be between the two.
        (at > self.skip_gap(end)).then_some(at)
    }

    /// Whether the number before `end` says how many there are of what comes
    /// next, and is not a name: "假设 3 个目标", "代码见图 2 张".
    fn is_counted(&self, end: usize, kind: Kind) -> bool {
        let next = self.c(self.skip_gap(end));
        let counts = if kind.has_caption() {
            "张幅篇份"
        } else {
            "个种次条类名台部架组套点帧层维步倍项块段颗只位片路发米秒"
        };
        counts.contains(next) || !kind.has_caption() && next.is_ascii_alphanumeric()
    }

    /// Whether what comes after a name that begins a line, which ends at
    /// `end`, is as after the name in a caption or at the beginning of a
    /// theorem: `Some(true)` if it says so, `Some(false)` if it only can be.
    /// In a sentence there is a verb or a comma.
    fn is_title(&self, kind: Kind, end: usize) -> Option<bool> {
        let next = self.skip_gap(end);
        let rest: String = self.string(next, self.0.len()).to_lowercase();
        // The rest of a table on the next page, or what is proved at the end.
        if ["continued", "cont.", "cont'd", "(续", "续表", "restat"]
            .iter()
            .any(|w| rest.contains(w))
        {
            return None;
        }
        let Some(first) = self.0.get(next).filter(|c| !c.is_gap) else {
            return Some(kind.has_caption());
        };
        let gap = match end.checked_sub(1).and_then(|i| self.0.get(i)) {
            Some(last) => (first.rect.left() - last.rect.right()) / first.size.max(1.0),
            None => 0.0,
        };
        let after = self.skip_gap(next + 1);
        let then = self.c(after);
        match first.c {
            ':' | '：' | '∶' | '|' => Some(true),
            // A sentence goes on small after an abbreviation.
            '.' | '。' => Some(!then.is_ascii_lowercase()).filter(|&sure| sure),
            '-' if next > end => (!then.is_ascii_digit()).then_some(true),
            '(' => {
                let is_word = then.is_uppercase() || self.c(after + 1).is_alphabetic();
                (then == '[' || then.is_alphabetic() && is_word).then_some(true)
            }
            c if is_cjk(c) => {
                let text: Vec<char> = (next..next + 3).map(|j| self.c(j)).collect();
                if gap < 0.9 && goes_on_in_chinese(&text) {
                    return None;
                }
                Some(gap >= 0.45)
            }
            c if c.is_ascii_uppercase() => (next > end).then_some(true),
            // In Chinese it can be the name of something.
            c if c.is_ascii_lowercase() && is_cjk(self.c(self.skip_gap(0))) => Some(false),
            c if c.is_ascii_lowercase() || ",;)".contains(c) => None,
            // A number, or a formula.
            _ => (next > end).then_some(false),
        }
    }

    /// Whether what is named from `i` to `end` is in another paper: "Fig. 3
    /// of [12]", "[12], Fig. 3", "(Smith, 2015, Fig. 3)", "文献[12]的图 3".
    fn is_of_another_paper(&self, i: usize, end: usize) -> bool {
        if self.is_elsewhere(end) {
            return true;
        }
        // "Fig. 3 of Smith", but not "Theorem 3 of Section 2".
        if ["of", "in", "from"].contains(&self.word_after(end).as_str()) {
            let next = self.skip_gap(self.skip_gap(self.skip_gap(end)) + 1);
            let start = (next..self.0.len()).find(|&j| self.0[j].is_gap);
            let start = start.map(|j| self.skip_gap(j));
            if let Some(start) = start
                && self.c(start).is_ascii_uppercase()
                && self.c(start + 1).is_alphabetic()
                && !HERE.contains(&self.word_after(start).as_str())
            {
                return true;
            }
        }
        let mut before = (0..i).rev().filter(|&j| !self.0[j].is_gap);
        let mut before = before.by_ref().map(|j| self.c(j)).peekable();
        while before.next_if(|&c| "中的里内,".contains(c)).is_some() {}
        if before.next() == Some(']') {
            return true;
        }
        // In the brackets of a source by its year.
        let open = (0..i).rev().take(MAX_IN_BRACKETS);
        let open = open
            .take_while(|&j| self.c(j) != ')')
            .find(|&j| self.c(j) == '(');
        open.is_some_and(|open| {
            let inside: String = self.string(open, i);
            let mut words = inside.split(|c: char| !c.is_ascii_digit());
            words.any(|w| w.len() == 4 && (w.starts_with("19") || w.starts_with("20")))
        })
    }

    /// Whether there is 式 before `i`: a formula, and not a mode or a form,
    /// which are written with it too.
    fn is_formula(&self, i: usize) -> bool {
        let mut before = (0..i).rev().filter(|&j| !self.0[j].is_gap);
        let mut next = || before.next().map_or(' ', |j| self.c(j));
        next() == '式' && !"模形方格样款制".contains(next())
    }

    /// Whether what is between the end of one, `last`, and `i` only joins the
    /// two: "(1) and (2)", "(1)-(3)".
    fn goes_on(&self, last: usize, i: usize) -> bool {
        let between = self.string(last, i).to_lowercase();
        let between = between.trim().trim_start_matches(',').trim();
        matches!(
            between,
            "" | "and" | "or" | "to" | "-" | "~" | "和" | "与" | "或" | "及" | "到" | "至"
        )
    }

    /// Whether a number alone in brackets, from `i` to `end`, is that of an
    /// equation by the words around it: "in (3)", "(3) becomes". An item of a
    /// list has other ones, "we (1) show".
    fn is_equation(&self, i: usize, end: usize) -> bool {
        let (before, after) = (self.word_before(i), self.word_after(end));
        let (before, after) = (before.as_str(), after.as_str());
        if OTHERS.contains(&before) {
            return false;
        }
        // Not the argument of a function: "γ (0) is".
        let is_name = before.chars().count() == 1 && before.chars().all(char::is_alphabetic);
        if after == "式" || PREDICATES.contains(&after) && !is_name {
            return true;
        }
        if BEFORE.contains(&before) {
            return true;
        }
        let ends_so = before.len() > 5 && before.ends_with("ing");
        if ends_so && !["including", "following", "containing", "involving"].contains(&before) {
            return true;
        }
        // These come before a list as well: "by (1) taking".
        let is_word = after.chars().all(char::is_alphabetic) && !after.chars().any(is_cjk);
        BEFORE_ANY.contains(&before) && (!is_word || AFTER.contains(&after))
    }

    /// Whether an equation is one of another paper: "(3) in [12]".
    fn is_elsewhere(&self, end: usize) -> bool {
        let word = self.word_after(end);
        if !["of", "in", "from"].contains(&word.as_str()) {
            return false;
        }
        let next = self.skip_gap(self.skip_gap(end) + word.len());
        self.c(next) == '[' || self.word_after(next).starts_with("ref")
    }
}

/// The words for what has a number: for one, for several, what it is, and
/// whether it can be written small. "for example 3" is not one.
const ENGLISH: [(&str, &str, Kind, bool); 22] = [
    ("fig", "figs", Kind::Figure, true),
    ("figure", "figures", Kind::Figure, true),
    ("table", "tables", Kind::Table, true),
    ("tab", "tabs", Kind::Table, false),
    ("algorithm", "algorithms", Kind::Algorithm, true),
    ("alg", "algs", Kind::Algorithm, false),
    ("theorem", "theorems", Kind::Theorem, true),
    ("thm", "thms", Kind::Theorem, false),
    ("lemma", "lemmas", Kind::Lemma, true),
    ("lemma", "lemmata", Kind::Lemma, true),
    ("proposition", "propositions", Kind::Proposition, true),
    ("prop", "props", Kind::Proposition, false),
    ("corollary", "corollaries", Kind::Corollary, true),
    ("cor", "cors", Kind::Corollary, false),
    ("definition", "definitions", Kind::Definition, false),
    ("def", "defs", Kind::Definition, false),
    ("assumption", "assumptions", Kind::Assumption, false),
    ("remark", "remarks", Kind::Remark, false),
    ("example", "examples", Kind::Example, false),
    ("property", "properties", Kind::Property, false),
    ("claim", "claims", Kind::Claim, false),
    ("conjecture", "conjectures", Kind::Conjecture, false),
];
const CHINESE: [(Kind, &[&str]); 14] = [
    (Kind::Figure, &["图", "圖", "図"]),
    (Kind::Table, &["表"]),
    (Kind::Algorithm, &["算法", "演算法"]),
    (Kind::Theorem, &["定理"]),
    (Kind::Lemma, &["引理"]),
    (Kind::Proposition, &["命题", "命題"]),
    (Kind::Corollary, &["推论", "推論"]),
    (Kind::Definition, &["定义", "定義"]),
    (Kind::Assumption, &["假设", "假設"]),
    (Kind::Remark, &["备注", "注记", "注"]),
    (Kind::Example, &["例"]),
    (Kind::Property, &["性质", "性質"]),
    (Kind::Claim, &["断言"]),
    (Kind::Conjecture, &["猜想"]),
];

/// Whether `word` is a word of its own after what is `before` it, the last
/// character first: 图 is, after 如, and it is not in 地图. "发表 3 篇"
/// has no table in it.
fn can_come_before(before: &str, word: &str) -> bool {
    let mut chars = before.chars();
    let (last, one_before) = (chars.next().unwrap_or(' '), chars.next().unwrap_or(' '));
    match word {
        "图" | "圖" | "図" => {
            !"地附视截草蓝略企意框程构谱热方点版拼贴绘作制像底原子云波".contains(last)
        }
        "表" => {
            !"代发列报仪钟手外年图课格附录量".contains(last) && (one_before, last) != ('数', '据')
        }
        "例" | "注" => !is_cjk(last) || "见如由在和与对是从按据及、".contains(last),
        _ => true,
    }
}

/// Whether the characters after "图 3" go on with a sentence, not with the
/// words of a caption: "图 3 给出了", but not "图 3 中心频率".
fn goes_on_in_chinese(text: &[char]) -> bool {
    let text: String = text.iter().collect();
    const VERBS: [&str; 42] = [
        "所示", "给出", "展示", "显示", "表明", "说明", "列出", "总结", "反映", "画出", "描述",
        "绘制", "示出", "呈现", "提供", "可以", "可知", "可得", "可看", "可见", "对应", "分别",
        "是", "为", "的", "和", "与", "及", "或", "则", "将", "也", "还", "都", "我们", "知", "、",
        ",", "，", "。", "成立", "得",
    ];
    // 中 is the first character of many words: here it is one of its own.
    const AFTER_IN: &str = "可的,，给我展显看为所还也将分列每各是有不左右上下红蓝黑绿虚实 ";
    let is_in = text.starts_with('中') && text.chars().nth(1).is_none_or(|c| AFTER_IN.contains(c));
    let is_verb = VERBS.iter().any(|w| text.starts_with(w));
    is_in || is_verb && !text.starts_with("可见光")
}

/// Parts of the paper itself: "Theorem 3 of Section 2".
const HERE: [&str; 12] = [
    "section",
    "sections",
    "sec",
    "chapter",
    "part",
    "appendix",
    "fig",
    "figure",
    "table",
    "algorithm",
    "eq",
    "equation",
];

/// Before the number of an equation, and hardly ever before that of an item.
const BEFORE: [&str; 40] = [
    "in",
    "from",
    "into",
    "see",
    "using",
    "of",
    "via",
    "than",
    "that",
    "both",
    "problem",
    "problems",
    "model",
    "expression",
    "expressions",
    "formula",
    "formulas",
    "inequality",
    "inequalities",
    "constraint",
    "constraints",
    "relation",
    "substitute",
    "insert",
    "solve",
    "minimize",
    "maximize",
    "satisfies",
    "satisfy",
    "rewrite",
    "combine",
    "由",
    "将",
    "把",
    "从",
    "见",
    "据",
    "解",
    "入",
    "合",
];
const BEFORE_ANY: [&str; 10] = [
    "by", "to", "with", "as", "for", "on", "at", "under", "where", "then",
];
/// After it, where an item goes on with a word of its own.
const AFTER: [&str; 26] = [
    "and", "or", "with", "when", "if", "for", "in", "into", "as", "by", "at", "on", "to", "we",
    "where", "which", "that", "then", "over", "under", "it", "the", "will", "must", "since", "but",
];
const PREDICATES: [&str; 24] = [
    "is",
    "can",
    "becomes",
    "holds",
    "follows",
    "reduces",
    "yields",
    "implies",
    "gives",
    "has",
    "satisfies",
    "may",
    "could",
    "simplifies",
    "leads",
    "means",
    "shows",
    "describes",
    "defines",
    "represents",
    "admits",
    "requires",
    "states",
    "corresponds",
];

/// What has a number and is no equation.
const OTHERS: [&str; 26] = [
    "fig",
    "figs",
    "figure",
    "figures",
    "tab",
    "table",
    "tables",
    "sec",
    "section",
    "sections",
    "chapter",
    "part",
    "theorem",
    "lemma",
    "corollary",
    "proposition",
    "definition",
    "remark",
    "example",
    "algorithm",
    "step",
    "case",
    "item",
    "ref",
    "reference",
    "page",
];

fn is_equation_word(word: &str) -> bool {
    matches!(
        word,
        "eq" | "eqs" | "eqn" | "eqns" | "equation" | "equations"
    )
}

/// A number as it is compared.
fn label(number: &str) -> String {
    number
        .chars()
        .map(plain)
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// How the number of an entry is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    /// `[12]`
    Brackets,
    /// `12.`
    Stop,
}

/// Something on a page that a list of references is told by.
#[derive(Clone, Debug, PartialEq)]
enum Sign {
    /// The heading of one.
    Heading,
    /// A number that a line begins with, in points from the left and the top.
    Number(u32, Style, Pos2),
}

/// What on a page can be mentioned elsewhere.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Marks {
    /// The signs of a list of references, each with the line it is on.
    signs: Vec<(usize, Sign)>,
    /// How many lines the page has.
    lines: usize,
    /// The numbers of the equations, and whether they are at the right.
    equations: Vec<(String, Rect, bool)>,
    /// The captions, and where theorems and the like begin.
    names: Vec<Name>,
}

impl Marks {
    pub fn of(page: &Scene) -> Marks {
        let lines = page.lines.iter().enumerate();
        let sign = |(i, l): (usize, &Line)| Some((i, sign_of(page.lines, i, l)?));
        let equations = refer::equation_numbers(page);
        Marks {
            signs: lines.filter_map(sign).collect(),
            lines: page.lines.len(),
            equations: equations
                .into_iter()
                .map(|(n, r, right)| (label(&n), r, right))
                .collect(),
            names: names_on(page.lines),
        }
    }
}

/// A line that begins with the name of a figure, a theorem or the like, and
/// is where that is.
#[derive(Clone, Debug, PartialEq)]
struct Name {
    kind: Kind,
    label: String,
    /// The box of the name: "Fig. 3".
    rect: Rect,
    /// What comes after it says so. Otherwise there has to be a figure or a
    /// table with it.
    is_sure: bool,
    is_chinese: bool,
    /// How the words after it begin.
    title: String,
}

fn names_on(lines: &[Line]) -> Vec<Name> {
    let found = lines.iter().enumerate();
    let found: Vec<(Name, bool)> = found.filter_map(|(i, _)| name_on(lines, i)).collect();
    // The list of the figures at the front: its entries have dots before the
    // number of the page, if not all of them on their first line.
    let is_list = found.iter().any(|(_, is_listed)| *is_listed);
    let is_there = |(n, is_listed): &(Name, bool)| !is_listed && !(is_list && n.kind.has_caption());
    let found = found.into_iter().filter(is_there);
    found.map(|(name, _)| name).collect()
}

/// The name that line `i` begins with, if that is where the figure, the
/// theorem and so on is, and whether it is an entry of a list of them.
fn name_on(lines: &[Line], i: usize) -> Option<(Name, bool)> {
    let l = &lines[i];
    if !l.is_level() || l.mono {
        return None;
    }
    let text = Text::of(std::slice::from_ref(l));
    let start = text.skip_gap(0);
    let (kind, several, from) = text.name(start)?;
    if several || text.c(start).is_ascii_lowercase() {
        return None;
    }
    let roman = matches!(kind, Kind::Figure | Kind::Table);
    let end = text.number_of_name(from, ".-", roman)?;
    let name = |is_sure| Name {
        kind,
        label: label(&text.string(from, end)),
        rect: text.hull(start, end),
        is_sure,
        is_chinese: is_cjk(text.c(start)),
        title: text
            .string(end, text.0.len())
            .chars()
            .filter(|c| c.is_alphanumeric())
            .take(30)
            .collect(),
    };
    if is_listed(lines, i) {
        return Some((name(false), true));
    }
    let is_sure = text.is_title(kind, end)?;
    if goes_on_from_above(lines, i) {
        return None;
    }
    Some((name(is_sure), false))
}

/// Whether a line has the number of a page at its far end, with dots or a
/// wide gap before that.
fn is_listed(lines: &[Line], i: usize) -> bool {
    let l = &lines[i];
    let near = &lines[i.saturating_sub(2)..lines.len().min(i + 3)];
    let mut after = near
        .iter()
        .filter(|o| o.is_beside(l) && o.rect.left() > l.rect.right() - 1.0);
    l.has_leader() || after.any(|o| o.has_leader())
}

/// What a line begins with the name of, and whether that is in Chinese.
fn name_of(l: &Line) -> Option<(Kind, bool)> {
    let text = Text::of(std::slice::from_ref(l));
    let start = text.skip_gap(0);
    let (kind, _, _) = text.name(start)?;
    Some((kind, is_cjk(text.c(start))))
}

/// Whether a line is one of a paragraph that begins further up.
fn goes_on_from_above(lines: &[Line], i: usize) -> bool {
    let l = &lines[i];
    let size = l.size;
    // The one before it, if both are in one block.
    let before = i.checked_sub(1).map(|j| &lines[j]);
    let before = before.filter(|o| !o.ends_block);
    // What is one line to the reader can be in pieces. Two captions can be
    // side by side, though.
    let is_piece = |o: &&Line| {
        let gap = l.rect.left() - o.rect.right();
        o.is_beside(l) && (0.0..3.0 * size).contains(&gap) && name_of(o).is_none()
    };
    if before.as_ref().is_some_and(is_piece) {
        return true;
    }
    // The row next above it.
    let is_above = |o: &&Line| {
        let step = l.rect.bottom() - o.rect.bottom();
        let is_next = (0.5 * size..1.45 * size).contains(&step);
        o.is_level() && is_next && (o.size - size).abs() < 0.15 * size
    };
    let row = lines[i.saturating_sub(12)..i].iter().filter(is_above);
    let row: Vec<&Line> = row.collect();
    let above = row.iter().fold(Rect::NOTHING, |r, o| r.union(o.rect));
    let is_over = above.left() < l.rect.right() && above.right() > l.rect.left();
    let indent = l.rect.left() - above.left();
    let last = row
        .iter()
        .max_by(|a, b| a.rect.right().total_cmp(&b.rect.right()));
    // What is short can be of a figure, if it is somewhere else.
    let is_text =
        |o: &&&Line| above.width() > 10.0 * size || !o.ends_block && indent.abs() < 3.0 * size;
    let Some(last) = last.filter(|o| is_over && is_text(o)) else {
        // A paragraph with more room between its lines.
        return before.is_some_and(|o| o.is_prose() && !o.is_beside(l));
    };
    // The same caption in another language.
    let names = name_of(l).zip(row.iter().find_map(|o| name_of(o)));
    if names.is_some_and(|(own, other)| own.0 == other.0 && own.1 != other.1) {
        return false;
    }
    // The first line of a paragraph is set in.
    if indent > 0.7 * size {
        let below = lines[i + 1..].iter().take(2).find(|o| !o.is_beside(l));
        return below.is_some_and(|b| b.is_prose() && b.rect.left() > l.rect.left() - 0.5 * size);
    }
    // Or the one above it ends early, with a full stop.
    let around = &lines[i.saturating_sub(6)..lines.len().min(i + 4)];
    let prose = around.iter().filter(|o| o.is_prose());
    let edge = prose.map(|o| o.rect.right()).fold(l.rect.right(), f32::max);
    let mut shown = last.glyphs.iter().rev().map(|g| g.c);
    let end = shown.find(|c| !c.is_whitespace()).unwrap_or(' ');
    !(".。:：!?".contains(end) && above.right() < edge - 2.0 * size)
}

fn sign_of(lines: &[Line], i: usize, l: &Line) -> Option<Sign> {
    if !l.is_level() || l.mono {
        return None;
    }
    if is_heading(l) {
        return Some(Sign::Heading);
    }
    let shown: Vec<&Glyph> = l.glyphs.iter().filter(|g| !g.c.is_whitespace()).collect();
    let c = |i: usize| shown.get(i).map_or(' ', |g| plain(g.c));
    let (from, style) = match c(0) {
        '[' => (1, Style::Brackets),
        '1'..='9' => (0, Style::Stop),
        _ => return None,
    };
    let to = (from..shown.len()).find(|&i| !c(i).is_ascii_digit())?;
    let closed = match style {
        Style::Brackets => c(to) == ']',
        // Not "2.1" or "3.5 dB".
        Style::Stop => c(to) == '.' && !c(to + 1).is_ascii_digit(),
    };
    if !closed || !(1..=3).contains(&(to - from)) {
        return None;
    }
    // Not in the middle of a row.
    let before = i.checked_sub(1).map(|i| &lines[i]);
    let is_after = |b: &Line| {
        b.is_beside(l) && (0.0..2.0 * l.size).contains(&(l.rect.left() - b.rect.right()))
    };
    if before.is_some_and(is_after) {
        return None;
    }
    let number: String = (from..to).map(c).collect();
    Some(Sign::Number(
        number.parse().ok()?,
        style,
        pos2(l.rect.left(), l.rect.top()),
    ))
}

/// Whether a line is the heading of a list of references.
fn is_heading(l: &Line) -> bool {
    if l.glyphs.len() > 40 {
        return false;
    }
    let letters = l.glyphs.iter().map(|g| g.c).filter(|c| c.is_alphabetic());
    let words: String = letters.flat_map(char::to_lowercase).collect();
    // With the number of the section: "VII."
    let words = words.trim_start_matches(['i', 'v', 'x']);
    matches!(
        words,
        "references"
            | "reference"
            | "bibliography"
            | "referencesandnotes"
            | "literaturecited"
            | "referencescited"
            | "workscited"
            | "literature"
            | "参考文献"
            | "主要参考文献"
    )
}

/// A list of references.
#[derive(Debug)]
struct List {
    /// The number of each entry and where it is, in order: the page, and points
    /// from its left and top.
    entries: Vec<(u32, usize, Pos2)>,
}

/// Where everything is that can be mentioned in a document.
#[derive(Debug, Default)]
pub struct Index {
    lists: Vec<List>,
    /// By their label: the page and the box of the number.
    equations: HashMap<String, Vec<(usize, Rect)>>,
    /// What has a name: None if there are several of that name.
    names: HashMap<(Kind, String), Option<Place>>,
}

/// Where the number is that a mention is about: that of the equation, the
/// beginning of the entry, or the name in the caption.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub page: usize,
    pub number: Rect,
    /// The name below that in another language.
    pub other: Option<Rect>,
    /// Not so if it only looks like a caption: there has to be a figure or a
    /// table with it.
    pub is_sure: bool,
}

impl Index {
    pub fn new(pages: &[Marks]) -> Index {
        // All numbers are on one side. What looks like one on the other is
        // something else, as the first word of a line.
        let all = || pages.iter().flat_map(|marks| &marks.equations);
        let at_right = 2 * all().filter(|e| e.2).count() >= all().count();
        let mut equations: HashMap<String, Vec<(usize, Rect)>> = HashMap::new();
        for (page, marks) in pages.iter().enumerate() {
            for (label, rect, _) in marks.equations.iter().filter(|e| e.2 == at_right) {
                let places = equations.entry(label.clone()).or_default();
                places.push((page, *rect));
            }
        }
        Index {
            lists: lists(pages),
            equations,
            names: names(pages),
        }
    }

    /// The place of what is mentioned on page `page`: None if it is not
    /// certain.
    pub fn find(&self, page: usize, mention: &Mention) -> Option<Place> {
        match mention.kind {
            Kind::Entry => self.entry(page, mention),
            Kind::Equation => self.equation(page, mention),
            _ => self.name(page, mention),
        }
    }

    fn equation(&self, page: usize, mention: &Mention) -> Option<Place> {
        let places = self.equations.get(&mention.label)?;
        let [(there, number)] = places.as_slice() else {
            return None;
        };
        // Not the number itself.
        if *there == page && number.intersects(mention.rect) {
            return None;
        }
        Some(Place {
            page: *there,
            number: *number,
            other: None,
            is_sure: true,
        })
    }

    fn name(&self, page: usize, mention: &Mention) -> Option<Place> {
        let get = |label: &str| self.names.get(&(mention.kind, label.to_owned()));
        // "3-5", or 3 of it; "3a", or the part a of 3.
        let whole = mention.joined.as_deref().and_then(get);
        let part = || {
            let number = mention
                .label
                .trim_end_matches(|c: char| c.is_ascii_lowercase());
            get(number).filter(|_| mention.kind.has_caption())
        };
        let place = whole.or_else(|| get(&mention.label)).or_else(part);
        let place = place.copied().flatten()?;
        // Not the name itself.
        let is_here = |r: Rect| r.intersects(mention.rect);
        let is_own = is_here(place.number) || place.other.is_some_and(is_here);
        (place.page != page || !is_own).then_some(place)
    }

    fn entry(&self, page: usize, mention: &Mention) -> Option<Place> {
        // Each chapter can have a list of its own, after it. What comes after
        // the last one is an appendix.
        let after = self.lists.iter().find(|l| {
            let (_, last, at) = l.entries[l.entries.len() - 1];
            // Its own numbers can be read after those of the next column.
            page < last
                || page == last && mention.rect.top() <= at.y.max(0.0)
                || l.entries.iter().any(|e| e.1 == page)
        });
        let list = after.or(self.lists.last())?;
        let number: u32 = mention.label.parse().ok()?;
        let &(_, there, at) = list.entries.iter().find(|e| e.0 == number)?;
        let number = Rect::from_min_size(at, egui::vec2(1.0, 1.0));
        // Not the entry's own number.
        if there == page && mention.rect.expand(2.0).intersects(number) {
            return None;
        }
        Some(Place {
            page: there,
            number,
            other: None,
            is_sure: true,
        })
    }
}

/// Where everything is that has a name.
fn names(pages: &[Marks]) -> HashMap<(Kind, String), Option<Place>> {
    let mut found: HashMap<(Kind, String), Vec<(usize, &Name)>> = HashMap::new();
    for (page, marks) in pages.iter().enumerate() {
        for n in &marks.names {
            let places = found.entry((n.kind, n.label.clone())).or_default();
            places.push((page, n));
        }
    }
    let found = found.into_iter();
    found.map(|(name, places)| (name, one_of(places))).collect()
}

/// The one place, of several that begin with the same name, that has it.
fn one_of(mut places: Vec<(usize, &Name)>) -> Option<Place> {
    // A caption in two languages, one below the other.
    let is_other = |(a, m): &(usize, &Name), (b, n): &(usize, &Name)| {
        let down = n.rect.top() - m.rect.top();
        a == b && m.is_chinese != n.is_chinese && (0.0..5.0 * m.rect.height()).contains(&down)
    };
    let mut others = Vec::new();
    let mut i = 0;
    while i + 1 < places.len() {
        if is_other(&places[i], &places[i + 1]) {
            others.push((places[i].1.rect, places.remove(i + 1).1.rect));
        }
        i += 1;
    }
    // What only looks like one does not count beside one that is.
    if places.iter().any(|p| p.1.is_sure) {
        places.retain(|p| p.1.is_sure);
    }
    // A table that goes on on the next page has its caption there again, and
    // a theorem that is proved at the end is there again.
    let (page, first) = places[0];
    let is_same = |(_, n): &(usize, &Name)| n.title == first.title && n.title.chars().count() > 5;
    if !places[1..].iter().all(is_same) {
        return None;
    }
    let other = others.iter().find(|(rect, _)| *rect == first.rect);
    Some(Place {
        page,
        number: first.rect,
        other: other.map(|(_, other)| *other),
        is_sure: first.is_sure || other.is_some(),
    })
}

/// A number of an entry, or what looks like one.
struct Node {
    number: u32,
    style: Style,
    page: usize,
    at: Pos2,
    /// The line it is on, of the whole document.
    line: usize,
    /// The entry before it.
    before: Option<usize>,
    /// How many there are up to it: none if the first ones are not there.
    length: u32,
}

/// The lists of references of a document. Their entries are numbered one after
/// the other, near each other; a line of the text that begins with "[7]" by
/// chance is not one.
fn lists(pages: &[Marks]) -> Vec<List> {
    let mut nodes: Vec<Node> = Vec::new();
    let mut headings: Vec<usize> = Vec::new();
    let mut line = 0;
    for (page, marks) in pages.iter().enumerate() {
        for (i, sign) in &marks.signs {
            match *sign {
                Sign::Heading => headings.push(line + i),
                Sign::Number(number, style, at) => {
                    let mut node = Node {
                        number,
                        style,
                        page,
                        at,
                        line: line + i,
                        before: None,
                        length: 0,
                    };
                    node.before = entry_before(&nodes, &node, headings.last().copied());
                    node.length = match node.before {
                        Some(before) => nodes[before].length + 1,
                        None => u32::from(number <= MAX_MISSING + 1),
                    };
                    nodes.push(node);
                }
            }
        }
        line += marks.lines;
    }
    let mut longest: Vec<usize> = (0..nodes.len()).filter(|&i| nodes[i].length > 0).collect();
    longest.sort_by_key(|&i| std::cmp::Reverse((nodes[i].length, i)));
    // From the first line of each list to the last one.
    let mut found: Vec<(usize, usize, List)> = Vec::new();
    for last in longest {
        let mut chain = vec![last];
        while let Some(before) = nodes[chain[chain.len() - 1]].before {
            chain.push(before);
        }
        chain.reverse();
        let (start, end) = (nodes[chain[0]].line, nodes[last].line);
        if found.iter().any(|f| f.0 <= end && start <= f.1) {
            continue;
        }
        // The number can be read after its entry.
        let is_below = |h: &usize| (0..20).contains(&(start as isize - *h as isize));
        let is_dense = end - start <= 20 * chain.len();
        let is_long = nodes[last].style == Style::Brackets && chain.len() >= LONG_LIST;
        // One list to a heading.
        let heading = headings.iter().rposition(is_below);
        if heading.is_none() && !(is_long && is_dense) {
            continue;
        }
        heading.map(|h| headings.remove(h));
        let entry = |&i: &usize| (nodes[i].number, nodes[i].page, nodes[i].at);
        let entries = chain.iter().map(entry).collect();
        found.push((start, end, List { entries }));
    }
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|f| f.2).collect()
}

/// The entry that comes before `next`, among the numbers before it. `heading`
/// is the line of the last heading of a list.
fn entry_before(nodes: &[Node], next: &Node, heading: Option<usize>) -> Option<usize> {
    let near = |n: &Node| next.page - n.page <= 1 || next.line - n.line <= MAX_ENTRY;
    let all = nodes.iter().enumerate().rev();
    let all = all.take_while(|(_, n)| near(n));
    let fits = |n: &Node| {
        let step = 1..=MAX_MISSING + 1;
        n.length > 0 && n.style == next.style && step.contains(&next.number.wrapping_sub(n.number))
    };
    // In the same column, if there are several.
    let beside = |n: &Node| n.page == next.page && (n.at.x - next.at.x).abs() < 12.0;
    // Rather under the heading than in the text above it. Each page can have
    // one at its top, though.
    let under = |n: &Node| heading.is_none_or(|h| n.line > h);
    all.filter(|(_, n)| fits(n))
        .max_by_key(|(i, n)| (under(n), n.length, n.number, beside(n), *i))
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Vec2, vec2};

    /// A line of letters 5 points wide and 10 high.
    fn line(text: &str, x: f32, y: f32) -> Line {
        let glyph = |(i, c)| Glyph {
            c,
            rect: Rect::from_min_size(pos2(x + 5.0 * i as f32, y), vec2(5.0, 10.0)),
        };
        let glyphs: Vec<Glyph> = text.chars().enumerate().map(glyph).collect();
        Line {
            rect: glyphs.iter().fold(Rect::NOTHING, |r, g| r.union(g.rect)),
            glyphs,
            size: 10.0,
            dir: Vec2::X,
            mono: false,
            cjk: false,
            ends_block: false,
        }
    }

    /// The numbers in a paragraph that are those of something else: sources
    /// as `[3]`, equations as `(3)`.
    fn mentions(lines: &[&str]) -> String {
        let lines = lines.iter().enumerate();
        let lines: Vec<Line> = lines
            .map(|(i, text)| line(text, 50.0, 100.0 + 12.0 * i as f32))
            .collect();
        let shown = all_in(&lines).into_iter().map(|m| match m.kind {
            Kind::Entry => format!("[{}]", m.label),
            Kind::Equation => format!("({})", m.label),
            kind => format!("{kind:?}-{}", m.label),
        });
        shown.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn numbers_of_sources() {
        for (text, expected) in [
            ("as was shown in [12].", "[12]"),
            ("several papers [1, 3,5] say so", "[1] [3] [5]"),
            ("several papers [1]–[3] say so", "[1] [3]"),
            ("several papers [4-7] say so", "[4] [7]"),
            ("by a theorem [12, Theorem 3.1] it", "[12]"),
            ("see page [7, p. 3] of", "[7]"),
            ("文献[12,13]据此给出", "[12] [13]"),
            ("已有大量研究［4］。", "[4]"),
            ("the method[12] is", "[12]"),
            // Not a source.
            ("for x ∈ [1, 2] the", ""),
            ("x = [1, 2] is", ""),
            ("over the interval [1, 2] it", ""),
            ("在区间[1,2]上单调", ""),
            ("the sample x[3] of", ""),
            ("the range is [0, 1] here", ""),
            ("a matrix [1 2; 3 4] of", ""),
            ("a number [1.5] in", ""),
            ("a range [7-3] that falls", ""),
            ("a year [2015] in", ""),
            ("a word [sic] in", ""),
            ("never closed [12 and so on", ""),
            // A pair in a line of symbols.
            ("δ(ω) ≈ 3π/4 + φ, [1, 2]", ""),
        ] {
            assert_eq!(mentions(&[text]), expected, "{text}");
        }
        // On two lines.
        assert_eq!(mentions(&["several papers [1,", "2] say so"]), "[1] [2]");
    }

    #[test]
    fn numbers_of_equations() {
        for (text, expected) in [
            ("as in (3), the", "(3)"),
            ("Eq. (3) and Eqs. (4)–(6)", "(3) (4) (6)"),
            ("Equation 5 shows", "(5)"),
            ("Eq. 3.5 shows", "(3.5)"),
            ("from (1) and (2) we", "(1) (2)"),
            ("from (1), (2), and (3a) we", "(1) (2) (3a)"),
            ("Substituting (A.1) into (2-3) gives", "(A.1) (2-3)"),
            ("(5) can be written", "(5)"),
            ("Therefore, (5) becomes", "(5)"),
            ("reduces to (1) when", "(1)"),
            ("由式(3-5)可得", "(3-5)"),
            ("将（2）代入（1）得到", "(2) (1)"),
            ("公式3给出", "(3)"),
            ("(3)式成立", "(3)"),
            // Items, arguments, years and what else has a number.
            ("we (1) show that, (2) prove", ""),
            ("two parts: (1) a model and (2) a test", ""),
            ("本文：（1）推导；（2）分析", ""),
            ("by (1) taking samples", ""),
            ("the value f(3) is", ""),
            ("the value γ (0) is", ""),
            ("Fig. (3) is not", ""),
            ("Table (3) in the", ""),
            ("Smith (2015) is", ""),
            ("模式1和模式（2）不同", ""),
            ("Equipment 5 is", ""),
            // Of another paper.
            ("see (3) in [12] and", "[12]"),
            ("as in Eq. (5) of [12]", "[12]"),
            ("as in (5) of Ref. 12", ""),
        ] {
            assert_eq!(mentions(&[text]), expected, "{text}");
        }
        assert_eq!(mentions(&["as is shown in", "(3) for all"]), "(3)");
    }

    /// Figures, tables, theorems and so on, by their names.
    #[test]
    fn names_with_a_number() {
        for (text, expected) in [
            ("as Fig. 3 shows", "Figure-3"),
            ("Figure 3.2 and Table 4", "Figure-3.2 Table-4"),
            ("in Fig.3a, in Fig. 3(b)", "Figure-3a Figure-3"),
            ("in Figs. 3 and 4", "Figure-3 Figure-4"),
            ("in Figs. 3, 4, and 5(a)–(c)", "Figure-3 Figure-4 Figure-5"),
            ("in Figures 3–5", "Figure-3 Figure-5"),
            ("in Tab. 1 and 2.", "Table-1 Table-2"),
            ("Table IV shows", "Table-IV"),
            ("Tables I and II show", "Table-I Table-II"),
            ("the table 2 shows", "Table-2"),
            ("by Theorem 2.1, Lemma 3", "Theorem-2.1 Lemma-3"),
            ("Lemmas A.1 and A.2", "Lemma-A.1 Lemma-A.2"),
            ("Theorem 3 of Section 2", "Theorem-3"),
            ("Theorem 1', which", "Theorem-1'"),
            ("see Algorithm 2 for", "Algorithm-2"),
            ("如图3所示", "Figure-3"),
            ("由图 3-2（a）可见", "Figure-3-2"),
            ("图1、图2和图3", "Figure-1 Figure-2 Figure-3"),
            ("图1和2给出", "Figure-1 Figure-2"),
            ("见表 2～4。", "Table-2 Table-4"),
            ("根据表2.1得到", "Table-2.1"),
            ("由定理1和引理2可知", "Theorem-1 Lemma-2"),
            ("满足假设2，见例3", "Assumption-2 Example-3"),
            // Numbers of what is counted, and parts of other words.
            ("In Figs. 3 and 4, 5 lines", "Figure-3 Figure-4"),
            ("In Fig. 3, 5 lines", "Figure-3"),
            ("In Fig. 3 and 5 other ones", "Figure-3"),
            ("for example 3 of them", ""),
            ("the package algorithm2e is", ""),
            ("Table 3% of", ""),
            ("Table 2015 in", ""),
            ("prefigure 3 and", ""),
            ("地图3上，流程图 2", ""),
            ("发表2篇，代表3个，数据表4", ""),
            ("假设3个目标，假设 3 dB", ""),
            ("比例3，例如3", ""),
            // Of another paper, or numbered apart.
            ("Fig. 3 of [12] shows", "[12]"),
            ("by [12, Theorem 3] it", "[12]"),
            ("in [12], Fig. 3 shows", "[12]"),
            ("文献[12]中的图3", "[12]"),
            ("Fig. 3 of Smith et al.", ""),
            ("(Smith, 2015, Fig. 3)", ""),
            ("Supplementary Fig. 3 has", ""),
        ] {
            assert_eq!(mentions(&[text]), expected, "{text}");
        }
        // Over the end of a line: each part of it is there.
        assert_eq!(
            mentions(&["as shown in Fig.", "3 and so"]),
            "Figure-3 Figure-3"
        );
        assert_eq!(mentions(&["by Theo-", "rem 3 it"]), "Theorem-3 Theorem-3");
        assert_eq!(mentions(&["由定", "理3可知"]), "Theorem-3 Theorem-3");
        assert_eq!(mentions(&["见图3-", "2a。"]), "Figure-3-2a Figure-3-2a");
        // "3-5" may be one number, or a range.
        let page = [line("in Figs. 3-5 it", 0.0, 100.0)];
        let joined: Vec<_> = all_in(&page).into_iter().map(|m| m.joined).collect();
        assert_eq!(joined, [Some("3-5".to_owned()), Some("3-5".to_owned())]);
        // The number of a note is not a part of it.
        let mut note = line("as in Fig. 4.12 it", 0.0, 100.0);
        for glyph in &mut note.glyphs[13..15] {
            glyph.rect = Rect::from_min_size(glyph.rect.min, vec2(4.0, 6.0));
        }
        assert_eq!(all_in(&[note])[0].label, "4");
    }

    /// The names that lines begin with where a figure, a theorem and so on
    /// is: those that are certain, and those that may be.
    fn names(lines: &[Line]) -> String {
        let shown = names_on(lines).into_iter().map(|n| {
            let doubt = if n.is_sure { "" } else { "?" };
            format!("{:?}-{}{doubt}", n.kind, n.label)
        });
        shown.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn captions_and_theorems() {
        for (text, expected) in [
            ("Figure 3: A fox", "Figure-3"),
            ("Fig. 3. A fox", "Figure-3"),
            ("Fig. 3 A fox", "Figure-3"),
            ("Fig. 3 (Color online) A fox", "Figure-3"),
            ("Fig. 3 – 3D foxes", ""),
            ("Fig. 3 – “Foxes”", "Figure-3"),
            ("TABLE IV", "Table-IV"),
            ("Table 3", "Table-3"),
            ("Theorem 3. Let x be", "Theorem-3"),
            ("Theorem 3 Let x be", "Theorem-3"),
            ("Theorem 3 (Fox). Let x be", "Theorem-3"),
            ("Theorem 3 ([4]). Let x be", "Theorem-3"),
            ("Algorithm 1 OMP", "Algorithm-1"),
            ("图3-2：狐狸", "Figure-3-2"),
            ("图3 狐狸和狗", "Figure-3"),
            ("图3狐狸和狗", "Figure-3?"),
            ("图3 中心频率", "Figure-3"),
            ("定理3 设", "Theorem-3"),
            // Sentences.
            ("Figure 3 shows a fox", ""),
            ("Fig. 3, however, shows", ""),
            ("Fig. 3(a) shows a fox", ""),
            ("Figures 3 and 4 show", ""),
            ("Theorem 3 is proved", ""),
            ("Theorem 3) and so on", ""),
            ("图3给出了狐狸", ""),
            ("图3 给出了狐狸", ""),
            ("图3中的狐狸", ""),
            ("图3和图4", ""),
            // On the next page.
            ("Table 3 (continued)", ""),
            ("表3（续）", ""),
            ("Theorem 3 (Restated). Let x", ""),
        ] {
            assert_eq!(names(&[line(text, 50.0, 100.0)]), expected, "{text}");
        }
    }

    /// A sentence in a paragraph can begin with a name at the beginning of a
    /// line.
    #[test]
    fn names_within_a_paragraph() {
        let row = |text: &str, x: f32, n: usize| line(text, x, 100.0 + 12.0 * n as f32);
        const FULL: &str = "The quick brown fox jumps over the lazy dog, as is shown in";
        const NEXT: &str = "Theorem 3. The quick brown fox jumps over the lazy dog, and";
        let paragraph = [row(FULL, 50.0, 0), row(NEXT, 50.0, 1), row(FULL, 50.0, 2)];
        assert_eq!(names(&paragraph), "");
        // A paragraph of its own: set in, after a gap, or after a short line.
        let indented = [row(FULL, 50.0, 0), row(NEXT, 60.0, 1), row(FULL, 50.0, 2)];
        assert_eq!(names(&indented), "Theorem-3");
        let mut apart = [row(FULL, 50.0, 0), row(NEXT, 50.0, 2), row(FULL, 50.0, 3)];
        apart[0].ends_block = true;
        assert_eq!(names(&apart), "Theorem-3");
        let after = [
            row("ends here.", 50.0, 0),
            row(NEXT, 50.0, 1),
            row(FULL, 50.0, 2),
        ];
        assert_eq!(names(&after), "Theorem-3");
        // In pieces, where there are wide gaps.
        let pieces = [row(&FULL[..20], 50.0, 0), row("Lemma 3. The", 162.0, 0)];
        assert_eq!(names(&pieces), "");
        // Two captions side by side.
        let two = [
            row("Figure 3: A fox", 50.0, 0),
            row("Figure 4: A dog", 140.0, 0),
        ];
        assert_eq!(names(&two), "Figure-3 Figure-4");
        // The list of the figures.
        let listed = [
            row("Figure 1: A fox .......... 3", 50.0, 0),
            row("Figure 2: A dog that has a long", 50.0, 1),
            row("caption .................. 4", 60.0, 2),
        ];
        assert_eq!(names(&listed), "");
    }

    #[test]
    fn where_the_names_are() {
        let page = |lines: &[(&str, f32)]| {
            let lines: Vec<Line> = lines.iter().map(|(t, y)| line(t, 50.0, *y)).collect();
            Marks::of(&Scene {
                size: vec2(400.0, 600.0),
                lines: &lines,
                drawn: &[],
            })
        };
        let index = Index::new(&[
            page(&[("Fig. 1. A fox", 100.0), ("Fig. 2. A dog", 200.0)]),
            page(&[("Table 1: Foxes and dogs", 100.0), ("Fig. 3. A cat", 200.0)]),
            // The same table goes on, and another figure has the same number.
            page(&[("Table 1: Foxes and dogs", 100.0), ("Fig. 3. A cow", 200.0)]),
            page(&[("图4-1 狐狸", 100.0), ("Fig. 4-1 A fox", 112.0)]),
        ]);
        let find = |on: usize, kind: Kind, label: &str, joined: Option<&str>, y: f32| {
            let mention = Mention {
                kind,
                label: label.into(),
                joined: joined.map(str::to_owned),
                rect: Rect::from_min_size(pos2(60.0, y), vec2(5.0, 10.0)),
            };
            let place = index.find(on, &mention)?;
            Some((place.page, place.number.top() as i32))
        };
        assert_eq!(find(1, Kind::Figure, "1", None, 300.0), Some((0, 100)));
        assert_eq!(find(1, Kind::Figure, "2b", None, 300.0), Some((0, 200)));
        assert_eq!(find(0, Kind::Table, "1", None, 300.0), Some((1, 100)));
        assert_eq!(find(0, Kind::Figure, "3", None, 300.0), None);
        assert_eq!(find(0, Kind::Figure, "9", None, 300.0), None);
        assert_eq!(find(0, Kind::Algorithm, "1", None, 300.0), None);
        // "Figs. 4-1" and "Figs. 1-2".
        assert_eq!(
            find(0, Kind::Figure, "1", Some("4-1"), 300.0),
            Some((3, 100))
        );
        assert_eq!(
            find(0, Kind::Figure, "2", Some("1-2"), 300.0),
            Some((0, 200))
        );
        // Not from its own caption, in either language.
        assert_eq!(find(0, Kind::Figure, "1", None, 100.0), None);
        assert_eq!(find(3, Kind::Figure, "4-1", None, 112.0), None);
        // From where the table goes on, to where it begins.
        assert_eq!(find(2, Kind::Table, "1", None, 100.0), Some((1, 100)));
    }

    /// The pointer has to be on the number: of several, on that one.
    #[test]
    fn the_number_at_a_place() {
        let page = PageContent {
            lines: vec![line("several papers [1, 35] say so", 0.0, 100.0)],
        };
        let label = |glyph: usize| {
            let at = pos2(5.0 * glyph as f32 + 2.5, 105.0);
            super::at(&page, at).map(|m| m.label)
        };
        assert_eq!(label(9), None);
        assert_eq!(label(15).as_deref(), Some("1"));
        assert_eq!(label(16).as_deref(), Some("1"));
        assert_eq!(label(19).as_deref(), Some("35"));
        assert_eq!(label(21).as_deref(), Some("35"));
        assert_eq!(label(25), None);
        assert_eq!(super::at(&page, pos2(80.0, 130.0)), None);
        // Nor in code.
        let mut code = page.clone();
        code.lines[0].mono = true;
        assert_eq!(super::at(&code, pos2(82.0, 105.0)), None);
    }

    /// The marks of a page with these lines, one below the other.
    fn marks(lines: &[&str]) -> Marks {
        let lines = lines.iter().enumerate();
        let lines: Vec<Line> = lines
            .map(|(i, text)| line(text, 50.0, 12.0 * i as f32))
            .collect();
        Marks::of(&Scene {
            size: vec2(400.0, 12.0 * lines.len() as f32),
            lines: &lines,
            drawn: &[],
        })
    }

    fn entry(index: &Index, page: usize, label: &str) -> Option<(usize, i32)> {
        let mention = Mention {
            kind: Kind::Entry,
            label: label.into(),
            joined: None,
            rect: Rect::from_min_size(pos2(200.0, 1.0), vec2(5.0, 10.0)),
        };
        let place = index.find(page, &mention)?;
        Some((place.page, (place.number.top() / 12.0) as i32))
    }

    #[test]
    fn where_the_entries_are() {
        let text = "The quick brown fox jumps over";
        // A line of the text can begin with a number as well.
        let body = marks(&[text, "[1] has shown that", text, "[2] and others", text]);
        let list = marks(&[
            text,
            "References",
            "[1] A. First, On foxes",
            "and dogs",
            "[2] B. Second, On dogs",
            "[3] C. Third, On both",
        ]);
        let index = Index::new(&[body.clone(), list.clone()]);
        assert_eq!(entry(&index, 0, "1"), Some((1, 2)));
        assert_eq!(entry(&index, 0, "2"), Some((1, 4)));
        assert_eq!(entry(&index, 0, "3"), Some((1, 5)));
        assert_eq!(entry(&index, 0, "4"), None);
        // An appendix after the list.
        let index = Index::new(&[list.clone(), body.clone()]);
        assert_eq!(entry(&index, 1, "2"), Some((0, 4)));
        // Each chapter has its own.
        let index = Index::new(&[body.clone(), list.clone(), body.clone(), list.clone()]);
        assert_eq!(entry(&index, 0, "2"), Some((1, 4)));
        assert_eq!(entry(&index, 2, "2"), Some((3, 4)));

        // Without brackets it takes a heading.
        let plain = ["1. First, A.: On foxes", "2. Second, B.: On dogs"];
        let index = Index::new(&[body.clone(), marks(&[&["References"], &plain[..]].concat())]);
        assert_eq!(entry(&index, 0, "2"), Some((1, 2)));
        let index = Index::new(&[body.clone(), marks(&plain)]);
        assert_eq!(entry(&index, 0, "2"), None);
        // One that cannot be read is not taken for another.
        let scanned = [
            "REFERENCES",
            "[1] A. First",
            "[Z] B. Second",
            "[3] C. Third",
        ];
        let index = Index::new(&[body, marks(&scanned)]);
        assert_eq!(entry(&index, 0, "2"), None);
        assert_eq!(entry(&index, 0, "3"), Some((1, 3)));
    }

    /// The number of an equation has to be there once.
    #[test]
    fn where_the_equations_are() {
        let rect = |x| Rect::from_min_size(pos2(x, 300.0), vec2(15.0, 10.0));
        let page = |numbers: &[(&str, bool)]| Marks {
            equations: numbers
                .iter()
                .map(|(n, right)| {
                    (
                        n.to_string(),
                        rect(if *right { 500.0 } else { 50.0 }),
                        *right,
                    )
                })
                .collect(),
            ..Marks::default()
        };
        let index = Index::new(&[
            page(&[("1", true), ("2", true)]),
            // A line that begins with one: they are at the right here.
            page(&[("3", true), ("1", false)]),
            page(&[("2", true)]),
        ]);
        let find = |on: usize, label: &str, x: f32| {
            let mention = Mention {
                kind: Kind::Equation,
                label: label.into(),
                joined: None,
                rect: rect(x),
            };
            index.find(on, &mention).map(|p| p.page)
        };
        assert_eq!(find(1, "1", 200.0), Some(0));
        assert_eq!(find(0, "3", 200.0), Some(1));
        assert_eq!(find(0, "2", 200.0), None);
        assert_eq!(find(0, "4", 200.0), None);
        // It does not refer to itself.
        assert_eq!(find(1, "3", 500.0), None);
    }
}
