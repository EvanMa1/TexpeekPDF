//! What the text says of other places in the document where it has no links:
//! "[12]" is an entry of the references, "(3)" an equation. Many papers come
//! without links, and there this tells what the pointer is on.
//!
//! A number in brackets can be many things: an interval, an item of a list, a
//! year. It only counts if the words around it say what it is, and if there
//! is one place in the document, and not more, that it can be of.
//!
//! Kept free of PDF and widget types, so that it can be tested directly.
//! All positions are in points from the top left corner of the page.

use std::collections::HashMap;

use egui::{Pos2, Rect, pos2};

use crate::refer::{self, Scene};
use crate::text::{Glyph, Line, PageContent, is_cjk};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An entry of the list of references.
    Entry,
    Equation,
}

/// A number in the text that is that of something else.
#[derive(Clone, Debug, PartialEq)]
pub struct Mention {
    pub kind: Kind,
    /// The number as it is compared: `12`, `3.5a`.
    pub label: String,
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
            _ => text.equation(i, last, &mut found).inspect(|end| {
                last = Some(*end);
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
        // The letter of an appendix.
        let mut i = i;
        if self.c(i).is_ascii_uppercase() {
            i += 1 + usize::from(".-".contains(self.c(i + 1)));
        }
        i = self.digits(i, 3)?;
        for _ in 0..2 {
            if ".-".contains(self.c(i))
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
            rect: self.hull(i, end),
        });
        Some(end)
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
        }
    }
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
}

/// Where the number is that a mention is about: that of the equation, or the
/// beginning of the entry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub page: usize,
    pub number: Rect,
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
        }
    }

    /// The place of what is mentioned on page `page`: None if it is not
    /// certain.
    pub fn find(&self, page: usize, mention: &Mention) -> Option<Place> {
        match mention.kind {
            Kind::Entry => self.entry(page, mention),
            Kind::Equation => {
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
                })
            }
        }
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
        })
    }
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
