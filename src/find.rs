//! What a search of the document found, and which match is the current one.
//!
//! The render thread reports matches a page at a time, starting with the
//! page being read (see `render::Request::Search`). Kept free of widget
//! types, so that it can be tested directly.

use std::collections::BTreeMap;

use egui::{Pos2, Rect};

use crate::words::Words;

/// One match: the page it is on (0-based) and its number among the page's
/// matches.
pub type Match = (usize, usize);

#[derive(Clone, Debug, Default)]
pub struct Found {
    /// For each page with matches: the boxes of each match, in points from
    /// the top left corner of the page, in reading order.
    pages: BTreeMap<usize, Vec<Vec<Rect>>>,
    total: usize,
    current: Option<Match>,
    /// The page the search began on: it goes on to the end of the document
    /// from there, and then through the pages before.
    pub from: usize,
    /// Whether every page has been searched.
    pub done: bool,
}

impl Found {
    /// Takes what was found on a page.
    pub fn add(&mut self, page: usize, hits: Vec<Vec<Rect>>) {
        if hits.is_empty() {
            return;
        }
        self.total += hits.len();
        if let Some(old) = self.pages.insert(page, hits) {
            self.total -= old.len();
        }
    }

    pub fn total(&self) -> usize {
        self.total
    }

    /// The matches on a page.
    pub fn on_page(&self, page: usize) -> &[Vec<Rect>] {
        self.pages.get(&page).map_or(&[], Vec::as_slice)
    }

    pub fn current(&self) -> Option<Match> {
        self.current
    }

    /// The boxes of a match.
    pub fn rects(&self, (page, i): Match) -> &[Rect] {
        self.on_page(page).get(i).map_or(&[], Vec::as_slice)
    }

    /// The current match's place among all the matches found so far,
    /// counted from 1 in the order of the document.
    pub fn number(&self) -> Option<usize> {
        let (page, i) = self.current?;
        let before: usize = self.pages.range(..page).map(|(_, h)| h.len()).sum();
        Some(before + i + 1)
    }

    /// Every match with the box it begins in, in the order of the document.
    pub fn all(&self) -> impl Iterator<Item = (Match, Rect)> {
        self.pages.iter().flat_map(|(&page, hits)| {
            let first = hits.iter().enumerate();
            first.filter_map(move |(i, rects)| Some(((page, i), *rects.first()?)))
        })
    }

    /// The box around all of a match.
    pub fn around(&self, m: Match) -> Option<Rect> {
        self.rects(m).iter().copied().reduce(|a, b| a.union(b))
    }

    /// Makes the first match at or after `y` points down page `page`
    /// current, if none is yet. With `wrap`, when there is none after that
    /// place, the first match of the document. Returns whether one was
    /// chosen.
    pub fn choose_from(&mut self, page: usize, y: f32, wrap: bool) -> bool {
        if self.current.is_some() {
            return false;
        }
        let top = |rects: &Vec<Rect>| rects.iter().map(|r| r.top()).fold(f32::MAX, f32::min);
        let on_page = self
            .on_page(page)
            .iter()
            .position(|rects| top(rects) >= y - 1.0)
            .map(|i| (page, i));
        let after = || self.pages.range(page + 1..).next().map(|(&p, _)| (p, 0));
        let first = || self.pages.iter().next().map(|(&p, _)| (p, 0));
        self.current = on_page
            .or_else(after)
            .or_else(|| if wrap { first() } else { None });
        self.current.is_some()
    }

    /// Makes the match on page `page` nearest to `at` current, if none is
    /// yet: the one that was, when the document is searched again. None is
    /// chosen further away than `reach` points.
    pub fn choose_near(&mut self, page: usize, at: Pos2, reach: f32) -> bool {
        if self.current.is_some() {
            return false;
        }
        let far = |rects: &Vec<Rect>| rects.first().map_or(f32::MAX, |r| r.min.distance(at));
        self.current = self
            .on_page(page)
            .iter()
            .map(far)
            .enumerate()
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|(_, d)| *d <= reach)
            .map(|(i, _)| (page, i));
        self.current.is_some()
    }

    /// Whether the match [`step`](Found::step) goes to is known to be the
    /// one: while the search is under way, a nearer one may still be found.
    pub fn sure(&self, forward: bool) -> bool {
        let Some((page, i)) = self.current else {
            return self.done;
        };
        if self.done || (forward && i + 1 < self.on_page(page).len()) || (!forward && i > 0) {
            return true;
        }
        let next = if forward {
            self.pages.range(page + 1..).next()
        } else {
            self.pages.range(..page).next_back()
        };
        // Pages are searched in order from `from` on, and in order before.
        next.is_some_and(|(&p, _)| (p >= self.from) == (page >= self.from))
    }

    /// Goes to the next match, or with `forward` false to the one before,
    /// going round at the ends of the document. Returns the match gone to.
    pub fn step(&mut self, forward: bool) -> Option<Match> {
        let Some((page, i)) = self.current else {
            self.current = if forward {
                self.pages.iter().next().map(|(&p, _)| (p, 0))
            } else {
                self.pages
                    .iter()
                    .next_back()
                    .map(|(&p, h)| (p, h.len() - 1))
            };
            return self.current;
        };
        let here = self.on_page(page).len();
        self.current = if forward {
            if i + 1 < here {
                Some((page, i + 1))
            } else {
                self.pages
                    .range(page + 1..)
                    .next()
                    .or_else(|| self.pages.iter().next())
                    .map(|(&p, _)| (p, 0))
            }
        } else if i > 0 && here > 0 {
            Some((page, (i - 1).min(here - 1)))
        } else {
            self.pages
                .range(..page)
                .next_back()
                .or_else(|| self.pages.iter().next_back())
                .map(|(&p, h)| (p, h.len() - 1))
        };
        self.current
    }
}

/// The text shown beside the search box: which match of how many.
pub fn count_text(found: &Found, searching: bool, words: &Words) -> String {
    let total = found.total();
    let more = if total >= crate::render::MAX_HITS {
        "+"
    } else {
        ""
    };
    match (found.number(), total) {
        (_, 0) if searching => String::new(),
        (_, 0) => words.no_matches.into(),
        (Some(n), _) => format!("{n} / {total}{more}"),
        (None, _) => format!("{total}{more}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    /// A match `y` points down the page.
    fn hit(y: f32) -> Vec<Rect> {
        vec![Rect::from_min_size(pos2(100.0, y), vec2(40.0, 10.0))]
    }

    fn found() -> Found {
        let mut f = Found::default();
        // Reported from page 3 on, then from the start.
        f.add(3, vec![hit(100.0), hit(400.0)]);
        f.add(7, vec![hit(50.0)]);
        f.add(1, vec![hit(200.0), hit(300.0)]);
        f
    }

    #[test]
    fn the_first_match_from_where_one_reads_is_current() {
        let mut f = found();
        assert_eq!((f.total(), f.current(), f.number()), (5, None, None));
        // Reading page 4 at 150 points: the match below that on it.
        assert!(f.choose_from(3, 150.0, false));
        assert_eq!(f.current(), Some((3, 1)));
        assert_eq!(f.number(), Some(4));
        assert_eq!(f.rects((3, 1)), hit(400.0).as_slice());
        // One is chosen once.
        assert!(!f.choose_from(0, 0.0, true));
        assert_eq!(f.current(), Some((3, 1)));

        // Past the last match on the page: the next page that has one.
        let mut f = found();
        assert!(f.choose_from(3, 500.0, false));
        assert_eq!(f.current(), Some((7, 0)));
        // Past all of them: none until the search is over, then the first.
        let mut f = found();
        assert!(!f.choose_from(8, 0.0, false));
        assert!(f.choose_from(8, 0.0, true));
        assert_eq!((f.current(), f.number()), (Some((1, 0)), Some(1)));
        // Nothing found.
        assert!(!Found::default().choose_from(0, 0.0, true));
    }

    /// Two columns: a match on the right is not taken for one further down
    /// on the left, which is read before it.
    #[test]
    fn the_match_in_the_same_place_stays_current() {
        let at = |x: f32, y: f32| vec![Rect::from_min_size(pos2(x, y), vec2(40.0, 10.0))];
        let found = || {
            let mut f = Found::default();
            f.add(
                2,
                vec![
                    at(60.0, 100.0),
                    at(60.0, 500.0),
                    at(320.0, 300.0),
                    at(320.0, 600.0),
                ],
            );
            f
        };
        let mut f = found();
        assert!(f.choose_near(2, pos2(320.0, 300.0), 2.0));
        assert_eq!(f.current(), Some((2, 2)));
        assert!(!f.choose_near(2, pos2(60.0, 100.0), 2.0));
        // Moved a little by what was changed above it.
        let mut f = found();
        assert!(!f.choose_near(2, pos2(320.0, 288.0), 2.0));
        assert!(f.choose_near(2, pos2(320.0, 288.0), f32::INFINITY));
        assert_eq!(f.current(), Some((2, 2)));
        assert!(!found().choose_near(1, pos2(320.0, 300.0), f32::INFINITY));
    }

    #[test]
    fn a_step_waits_for_the_pages_not_searched_yet() {
        let mut f = found();
        f.from = 3;
        assert!(!f.sure(true));
        // On page 8, the search still under way in the pages from the first
        // on: only where it has been is known.
        f.choose_from(7, 0.0, false);
        assert!(!f.sure(true) && f.sure(false));
        assert_eq!(f.step(false), Some((3, 1)));
        assert!(f.sure(true) && f.sure(false));
        assert_eq!(f.step(false), Some((3, 0)));
        assert!(!f.sure(false));
        f.done = true;
        assert!(f.sure(false) && f.sure(true));
        assert_eq!(f.step(false), Some((1, 1)));
        f.done = false;
        assert!(f.sure(false) && !f.sure(true));
    }

    #[test]
    fn stepping_goes_round_the_document() {
        let mut f = found();
        f.choose_from(1, 0.0, false);
        let mut seen = vec![f.current().unwrap()];
        for _ in 0..5 {
            seen.push(f.step(true).unwrap());
        }
        assert_eq!(seen, [(1, 0), (1, 1), (3, 0), (3, 1), (7, 0), (1, 0)]);
        assert_eq!(f.step(false), Some((7, 0)));
        assert_eq!(f.step(false), Some((3, 1)));
        assert_eq!(f.number(), Some(4));
        // With no current match: the first, or the last going backwards.
        let mut f = found();
        assert_eq!(f.step(false), Some((7, 0)));
        let mut f = found();
        assert_eq!(f.step(true), Some((1, 0)));
        assert_eq!(Found::default().step(true), None);
        // A single match stays the current one.
        let mut f = Found::default();
        f.add(2, vec![hit(10.0)]);
        assert_eq!(f.step(true), Some((2, 0)));
        assert_eq!(f.step(true), Some((2, 0)));
        assert_eq!(f.step(false), Some((2, 0)));
    }

    #[test]
    fn the_count_says_what_was_found() {
        let mut f = found();
        assert_eq!(count_text(&f, true, &Words::ENGLISH), "5");
        f.choose_from(3, 0.0, false);
        assert_eq!(count_text(&f, false, &Words::ENGLISH), "3 / 5");
        assert_eq!(count_text(&Found::default(), true, &Words::ENGLISH), "");
        assert_eq!(
            count_text(&Found::default(), false, &Words::ENGLISH),
            "No matches"
        );
        // Reported again for a page: counted once.
        f.add(3, vec![hit(1.0)]);
        assert_eq!(f.total(), 4);
    }
}
