//! The document outline (its bookmarks) and the sidebar that shows it.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use egui::{Color32, Sense, pos2, vec2};
use mupdf::link::LinkDestination;
use mupdf::pdf::{PdfDocument, PdfObject};
use mupdf::{DestinationKind, Document, Error, Matrix, Rect};

use crate::chrome::{self, Chrome, Icon};
use crate::words::Words;

/// Entries beyond these are left out: a broken PDF can have any number.
const MAX_ENTRIES: usize = 20_000;
const MAX_DEPTH: usize = 32;
const MAX_TITLE: usize = 400;
/// Outlines this small are shown fully open at first.
const OPEN_UP_TO: usize = 40;
/// Indentation per level, in logical pixels.
const INDENT: f32 = 14.0;
/// The heights of the caption above the entries and of one entry.
const CAPTION: f32 = 34.0;
const ROW: f32 = 26.0;

/// One entry of the outline. Entries are listed in document order, each
/// followed by the entries under it, up to `end`.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub title: String,
    pub depth: usize,
    /// The index after the last entry under this one.
    pub end: usize,
    /// None for an entry that leads out of the document, or nowhere.
    pub target: Option<Target>,
    /// That is in the right one of two columns, going by where it is across
    /// the page.
    pub right: bool,
}

impl Entry {
    fn has_children(&self, index: usize) -> bool {
        self.end > index + 1
    }
}

/// A place in the document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    /// 0-based.
    pub page: usize,
    /// Points from the left edge of the page, if the entry says.
    pub x: Option<f32>,
    /// Points down from the top of the page, if the entry says.
    pub y: Option<f32>,
}

/// The outline of `doc`, whose pages have `bounds`.
///
/// Read from the PDF itself: `Document::outlines` crashes on an entry without
/// a title and on a link to an entry there is not, overflows the stack with
/// thousands of levels, and loses all entries for one it does not like. Here
/// what cannot be read is left out, and the rest is kept.
pub fn read(doc: &Document, bounds: &[Rect]) -> Vec<Entry> {
    let mut entries = Vec::new();
    let Ok(pdf) = PdfDocument::try_from(doc.clone()) else {
        return entries;
    };
    let Ok(catalog) = pdf.catalog() else {
        return entries;
    };
    let entry_at = |at: &PdfObject, key| {
        let entry = at.get_dict(key).ok()??;
        entry.is_dict().ok()?.then_some(entry)
    };
    let mut places = Places::new(&pdf, &catalog, bounds);
    // An outline can go in circles.
    let mut seen = HashSet::new();
    let mut todo: Vec<(PdfObject, usize)> = Vec::new();
    let root = entry_at(&catalog, "Outlines");
    todo.extend(root.and_then(|r| Some((entry_at(&r, "First")?, 0))));
    while let Some((item, depth)) = todo.pop() {
        let number = item.as_indirect().unwrap_or(0);
        if entries.len() >= MAX_ENTRIES || (number != 0 && !seen.insert(number)) {
            continue;
        }
        let title = item.get_dict("Title").ok().flatten();
        let target = places.of_entry(&item).ok().flatten();
        entries.push(Entry {
            title: clean_title(&title.map(|t| text_of(&pdf, &t)).unwrap_or_default()),
            depth,
            end: 0,
            right: target.is_some_and(|t| is_right(&t, bounds[t.page].width())),
            target,
        });
        // What is under it comes before what follows it.
        todo.extend(entry_at(&item, "Next").map(|e| (e, depth)));
        if depth + 1 < MAX_DEPTH {
            todo.extend(entry_at(&item, "First").map(|e| (e, depth + 1)));
        }
    }
    set_ends(&mut entries);
    entries
}

/// Whether a place on a page of this width is in the right one of two columns.
/// That one can begin a little before the middle, but no title in the middle of
/// the page does.
pub fn is_right(place: &Target, width: f32) -> bool {
    place.x.is_some_and(|x| x >= 0.49 * width)
}

/// Fills in where the entries under each entry end.
fn set_ends(entries: &mut [Entry]) {
    let mut open: Vec<usize> = Vec::new();
    for i in 0..=entries.len() {
        let depth = entries.get(i).map_or(0, |e| e.depth);
        while let Some(&o) = open.last()
            && (i == entries.len() || entries[o].depth >= depth)
        {
            entries[o].end = i;
            open.pop();
        }
        open.push(i);
    }
}

/// A string of a PDF, in whichever encoding it has.
fn text_of(pdf: &PdfDocument, string: &PdfObject) -> String {
    let text = string.as_string().or_else(|_| {
        // What MuPDF makes of a zero character, or of half of one that takes
        // two in UTF-16, is no UTF-8. So once more without these.
        let bytes = string.as_bytes()?;
        let unit = match bytes[..] {
            [0xfe, 0xff, ..] => Some(u16::from_be_bytes as fn([u8; 2]) -> u16),
            [0xff, 0xfe, ..] => Some(u16::from_le_bytes as fn([u8; 2]) -> u16),
            _ => None,
        };
        let kept: Vec<u8> = match unit {
            Some(unit) => {
                let units = bytes.as_chunks().0.iter().map(|&b| unit(b));
                let chars = char::decode_utf16(units).flatten();
                let text: String = chars.filter(|&c| c != '\0').collect();
                text.encode_utf16().flat_map(u16::to_be_bytes).collect()
            }
            None => bytes.into_iter().filter(|&b| b != 0).collect(),
        };
        let hex: String = kept.iter().map(|b| format!("{b:02x}")).collect();
        pdf.new_object_from_str(&format!("<{hex}>"))?.as_string()
    });
    text.unwrap_or_default()
}

/// Finds where the entries of the outline lead.
struct Places<'a> {
    pdf: &'a PdfDocument,
    catalog: &'a PdfObject,
    bounds: &'a [Rect],
    /// The destinations that have a name, once one is asked for.
    names: Option<HashMap<String, PdfObject>>,
}

impl<'a> Places<'a> {
    fn new(pdf: &'a PdfDocument, catalog: &'a PdfObject, bounds: &'a [Rect]) -> Places<'a> {
        Places {
            pdf,
            catalog,
            bounds,
            names: None,
        }
    }

    /// Where an entry leads in this document, if it does.
    fn of_entry(&mut self, item: &PdfObject) -> Result<Option<Target>, Error> {
        if let Some(dest) = item.get_dict("Dest")? {
            return self.of(dest);
        }
        let Some(action) = item.get_dict("A")? else {
            return Ok(None);
        };
        let kind = action.get_dict("S")?.map(|s| s.as_name());
        match kind.transpose()?.as_deref() {
            Some(b"GoTo") => action.get_dict("D")?.map_or(Ok(None), |d| self.of(d)),
            Some(b"Named") => {
                let name = action.get_dict("N")?.map(|n| n.as_name());
                let page = match name.transpose()?.as_deref() {
                    Some(b"FirstPage") => 0,
                    Some(b"LastPage") => self.bounds.len().saturating_sub(1),
                    _ => return Ok(None),
                };
                Ok(target(page, None, None, self.bounds))
            }
            _ => Ok(None),
        }
    }

    /// A destination is a name, or `[page /XYZ left top zoom]` or the like,
    /// which can be in a dictionary as /D.
    fn of(&mut self, mut dest: PdfObject) -> Result<Option<Target>, Error> {
        for _ in 0..8 {
            let next = if dest.is_string()? {
                self.named(&text_of(self.pdf, &dest))?
            } else if dest.is_name()? {
                self.named(&String::from_utf8_lossy(&dest.as_name()?))?
            } else if dest.is_dict()? {
                dest.get_dict("D")?
            } else if dest.is_array()? {
                return self.of_array(&dest);
            } else {
                None
            };
            let Some(next) = next else {
                return Ok(None);
            };
            dest = next;
        }
        Ok(None)
    }

    fn named(&mut self, name: &str) -> Result<Option<PdfObject>, Error> {
        // PDF 1.1 has them in a dictionary, later ones in a tree.
        if let Some(old) = self.catalog.get_dict("Dests")?
            && let Ok(Some(dest)) = old.get_dict(name)
        {
            return Ok(Some(dest));
        }
        let names = match &self.names {
            Some(names) => names,
            None => self.names.insert(self.read_names()),
        };
        names.get(name).map(PdfObject::try_clone).transpose()
    }

    fn read_names(&self) -> HashMap<String, PdfObject> {
        let mut names = HashMap::new();
        let mut seen = HashSet::new();
        let tree = |c: &PdfObject| c.get_dict("Names").ok()??.get_dict("Dests").ok()?;
        let mut todo: Vec<PdfObject> = tree(self.catalog).into_iter().collect();
        while let Some(node) = todo.pop() {
            let number = node.as_indirect().unwrap_or(0);
            if number != 0 && !seen.insert(number) {
                continue;
            }
            if let Ok(Some(kids)) = node.get_dict("Kids") {
                let kids = (0..kids.len().unwrap_or(0) as i32).map(|i| kids.get_array(i));
                todo.extend(kids.filter_map(|k| k.ok().flatten()));
            }
            if let Ok(Some(pairs)) = node.get_dict("Names") {
                for i in 0..pairs.len().unwrap_or(0) as i32 / 2 {
                    let name = pairs.get_array(2 * i).ok().flatten();
                    let dest = pairs.get_array(2 * i + 1).ok().flatten();
                    if let (Some(name), Some(dest)) = (name, dest) {
                        names.insert(text_of(self.pdf, &name), dest);
                    }
                }
            }
        }
        names
    }

    fn of_array(&self, dest: &PdfObject) -> Result<Option<Target>, Error> {
        let Some(mut page) = dest.get_array(0)? else {
            return Ok(None);
        };
        // Some programs give the number of the page. One that was cut out of
        // the document is not found.
        let number = if page.is_int()? {
            page.as_int()?
        } else if page.is_dict()? {
            self.pdf.lookup_page_number(&page)?
        } else {
            -1
        };
        if number < 0 || number as usize >= self.bounds.len() {
            return Ok(None);
        }
        if page.is_int()? {
            page = self.pdf.find_page(number)?;
        }
        let value = |i| match dest.get_array(i)? {
            Some(v) if v.is_number()? => v.as_float().map(Some),
            _ => Ok(None),
        };
        // From the space of the PDF, y going up, to that of the bounds.
        let ctm = page.page_ctm()?;
        let kind = dest.get_array(1)?.map(|k| k.as_name());
        let (left, top) = match kind.transpose()?.as_deref() {
            Some(b"Fit" | b"FitB") => (None, None),
            Some(b"FitH" | b"FitBH") => (None, value(2)?.map(|y| apply(&ctm, 0.0, y).1)),
            Some(b"FitV" | b"FitBV") => (value(2)?.map(|x| apply(&ctm, x, 0.0).0), None),
            Some(b"FitR") => {
                let corner = |x: Option<f32>, y: Option<f32>| {
                    apply(&ctm, x.unwrap_or(0.0), y.unwrap_or(0.0))
                };
                let (a, b) = (corner(value(2)?, value(3)?), corner(value(4)?, value(5)?));
                (Some(a.0.min(b.0)), Some(a.1.min(b.1)))
            }
            _ => {
                let (x, y) = (value(2)?, value(3)?);
                let at = apply(&ctm, x.unwrap_or(0.0), y.unwrap_or(0.0));
                (x.map(|_| at.0), y.map(|_| at.1))
            }
        };
        Ok(target(number as usize, left, top, self.bounds))
    }
}

fn apply(m: &Matrix, x: f32, y: f32) -> (f32, f32) {
    (m.a * x + m.c * y + m.e, m.b * x + m.d * y + m.f)
}

/// Where a destination is, on pages with `bounds`. MuPDF gives its
/// coordinates in the same space as the bounds: rotated as the page is
/// shown, y going down.
pub fn target_of(dest: LinkDestination, bounds: &[Rect]) -> Option<Target> {
    let (left, top) = match dest.kind {
        DestinationKind::XYZ { left, top, .. } => (left, top),
        DestinationKind::FitH { top } | DestinationKind::FitBH { top } => (None, top),
        DestinationKind::FitV { left } | DestinationKind::FitBV { left } => (left, None),
        // MuPDF names the corners as PDF does, y going up; here the
        // smaller y is the upper edge.
        DestinationKind::FitR {
            left,
            bottom,
            right,
            top,
        } => (Some(left.min(right)), Some(bottom.min(top))),
        _ => (None, None),
    };
    target(dest.loc.page_number as usize, left, top, bounds)
}

/// The place `left` and `top` on page `page`, in the space of its bounds.
fn target(page: usize, left: Option<f32>, top: Option<f32>, bounds: &[Rect]) -> Option<Target> {
    let b = bounds.get(page)?;
    let x = left
        .filter(|l| l.is_finite())
        .map(|l| (l - b.x0).clamp(0.0, b.x1 - b.x0));
    let y = top
        .filter(|t| t.is_finite())
        .map(|t| (t - b.y0).clamp(0.0, b.y1 - b.y0));
    Some(Target { page, x, y })
}

/// The title on one line, without control characters or runs of spaces.
fn clean_title(title: &str) -> String {
    let mut out = String::new();
    for word in title
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
    {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() > MAX_TITLE {
            let mut end = MAX_TITLE;
            while !out.is_char_boundary(end) {
                end -= 1;
            }
            out.truncate(end);
            out.push('…');
            break;
        }
    }
    out
}

/// The title without the number of its section in front, such as "2.1",
/// "A.1" or "第二章". The year of "2023 Exam" stays, and the "3D" of "3D Case":
/// it tells one entry from the next.
fn without_number(title: &str) -> &str {
    let is_part = |p: &str| match p.len() {
        1 => p.bytes().all(|b| b.is_ascii_alphanumeric()),
        2 | 3 => p.bytes().all(|b| b.is_ascii_digit()),
        _ => false,
    };
    let is_number = |n: &str| {
        let n = n.trim_matches(|c: char| !c.is_alphanumeric());
        n.contains(|c: char| c.is_ascii_digit()) && n.split('.').all(is_part)
    };
    match title.split_once(' ') {
        Some((n, title)) if n.starts_with('第') || is_number(n) => title,
        _ => title,
    }
}

/// The entries shown when those for which `open` is false are closed: an
/// entry is shown when every entry it is under is open.
pub fn visible(entries: &[Entry], open: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut rows = Vec::new();
    let mut i = 0;
    while i < entries.len() {
        rows.push(i);
        let e = &entries[i];
        i = if e.has_children(i) && !open(i) {
            e.end.max(i + 1)
        } else {
            i + 1
        };
    }
    rows
}

/// The entry of the part of the document at `y` points down page `page`:
/// the last one that starts there or before. If the page has two columns,
/// `right` says which one is being read: the left one comes first, all the way
/// down.
pub fn current(entries: &[Entry], page: usize, y: f32, right: bool) -> Option<usize> {
    let on_page = |e: &Entry| e.target.is_some_and(|t| t.page == page);
    let right = right && entries.iter().any(|e| e.right && on_page(e));
    let mut best: Option<(usize, (bool, f32), usize)> = None;
    for (i, e) in entries.iter().enumerate() {
        let Some(t) = e.target else { continue };
        let at = (e.right, t.y.unwrap_or(0.0));
        if t.page > page || (t.page == page && at > (right, y)) {
            continue;
        }
        // On a tie the later entry wins: it is the one further in. On a page
        // before this one it wins at any height: in two columns, the last
        // section need not be the lowest. On this page, of entries that say no
        // more than the page, it is the first: nobody has got to the others yet.
        let better = match best {
            None => true,
            Some((bp, _, _)) if t.page > bp || t.page == bp && t.page < page => true,
            Some((bp, b, _)) => t.page == bp && t.y.is_some() && at >= b,
        };
        if better {
            best = Some((t.page, at, i));
        }
    }
    best.map(|(_, _, i)| i)
}

/// The index into `rows` of the row that stands for entry `entry`: its own,
/// or that of the closed entry it is under.
fn row_of(entries: &[Entry], rows: &[usize], entry: usize) -> Option<usize> {
    let r = rows.partition_point(|&i| i <= entry).checked_sub(1)?;
    let i = rows[r];
    (i == entry || entries[i].end > entry).then_some(r)
}

/// The sidebar's own state: which entries are open, and where it is
/// scrolled to.
#[derive(Default)]
pub struct Sidebar {
    /// For each entry, a hash of the titles of the entries it is under and of
    /// its own, without their numbers. That an entry is open or closed is kept
    /// by these, so it stays so when the document is rebuilt with entries added
    /// or removed.
    keys: Vec<u64>,
    /// Entries opened or closed by the user, from how they start out.
    toggled: HashSet<u64>,
    open_at_first: bool,
    /// The row last highlighted and its entry, to bring it into view when it
    /// is another one or has moved.
    shown: Option<(usize, u64)>,
    /// The last click was the second of two.
    second: bool,
}

impl Sidebar {
    /// Takes the entries of a newly opened document; with `same_document`,
    /// of the document shown, rebuilt.
    pub fn set_entries(&mut self, entries: &[Entry], same_document: bool) {
        if !same_document {
            self.toggled.clear();
            self.shown = None;
        }
        // One entry more must not turn open into closed for all of them. But
        // a document may have none until LaTeX has run twice.
        let first = !same_document || (self.keys.is_empty() && self.toggled.is_empty());
        if first {
            self.open_at_first = entries.len() <= OPEN_UP_TO;
        }
        let mut path: Vec<u64> = Vec::new();
        let mut same: HashMap<u64, usize> = HashMap::new();
        let hash = |of: (Option<&u64>, &str, usize)| {
            let mut h = DefaultHasher::new();
            of.hash(&mut h);
            h.finish()
        };
        self.keys = entries
            .iter()
            .map(|e| {
                path.truncate(e.depth);
                let title = without_number(&e.title);
                // Entries of the same title in one place are counted.
                let nth = same.entry(hash((path.last(), title, 0))).or_default();
                *nth += 1;
                let key = hash((path.last(), title, *nth));
                path.push(key);
                key
            })
            .collect();
    }

    fn is_open(&self, i: usize) -> bool {
        let toggled = self.keys.get(i).is_some_and(|k| self.toggled.contains(k));
        self.open_at_first != toggled
    }

    fn toggle(&mut self, i: usize) {
        if let Some(k) = self.keys.get(i)
            && !self.toggled.remove(k)
        {
            self.toggled.insert(*k);
        }
    }

    /// The row highlighted, and the key of its entry.
    fn lit(
        &self,
        entries: &[Entry],
        rows: &[usize],
        current: Option<usize>,
    ) -> Option<(usize, u64)> {
        let r = row_of(entries, rows, current?)?;
        Some((r, *self.keys.get(rows[r])?))
    }

    /// Shows the outline under a caption: see [`Sidebar::list`].
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        chrome: &Chrome,
        words: &Words,
        entries: &[Entry],
        current: Option<usize>,
    ) -> Option<(usize, Target)> {
        let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), CAPTION), Sense::hover());
        let caption = chrome::caption(ui, words.outline, chrome.text2);
        let at = pos2(head.left() + 8.0, head.center().y - caption.size().y / 2.0);
        ui.painter().galley(at, caption, chrome.text2);
        self.list(ui, chrome, words, entries, current)
    }

    /// Shows the outline, with entry `current` (see [`current`]) highlighted.
    /// Returns the entry clicked and its target.
    pub fn list(
        &mut self,
        ui: &mut egui::Ui,
        chrome: &Chrome,
        words: &Words,
        entries: &[Entry],
        current: Option<usize>,
    ) -> Option<(usize, Target)> {
        if entries.is_empty() {
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(8, 0))
                .show(ui, |ui| {
                    ui.weak(words.no_outline);
                    if !words.outline_advice.is_empty() {
                        ui.add_space(4.0);
                        ui.weak(words.outline_advice);
                    }
                });
            return None;
        }
        let rows = visible(entries, |i| self.is_open(i));
        let lit = self.lit(entries, &rows, current);
        let row_h = ROW;

        let mut area = egui::ScrollArea::vertical()
            .auto_shrink(false)
            .id_salt("outline");
        let state_id = ui.make_persistent_id("outline-view");
        let last: Option<(f32, f32)> = ui.data(|d| d.get_temp(state_id));
        if let Some((r, _)) = lit
            && self.shown != lit
        {
            self.shown = lit;
            // Bring it into view, unless it is in view already.
            let (offset, height) = last.unwrap_or((0.0, ui.available_height()));
            let top = r as f32 * row_h;
            if top < offset || top + row_h > offset + height {
                area = area.vertical_scroll_offset((top - height / 3.0).max(0.0));
            }
        }

        let mut clicked = None;
        let mut toggle = None;
        // Rows touch, so row r is r * row_h down.
        ui.spacing_mut().item_spacing.y = 0.0;
        let output = area.show_rows(ui, row_h, rows.len(), |ui, range| {
            for r in range {
                let i = rows[r];
                let e = &entries[i];
                let width = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(vec2(width, row_h), Sense::CLICK);
                let is_lit = lit.is_some_and(|(row, _)| row == r);
                if is_lit {
                    ui.painter().rect_filled(rect, 6.0, chrome.on(chrome.side));
                } else if resp.hovered() {
                    ui.painter()
                        .rect_filled(rect, 6.0, chrome.hover(chrome.side));
                }
                let left = rect.left() + 4.0 + e.depth.min(12) as f32 * INDENT;
                let arrow_zone = left..left + INDENT;
                let text_color = if e.target.is_some() {
                    chrome.text
                } else {
                    chrome.text2
                };
                if e.has_children(i) {
                    let icon = if self.is_open(i) {
                        Icon::Down
                    } else {
                        Icon::Right
                    };
                    let center = pos2(left + INDENT / 2.0, rect.center().y);
                    chrome::paint_icon(ui.painter(), icon, center, 12.0, chrome.text2);
                }
                // The page number on the right, the title truncated before it.
                let font = egui::TextStyle::Body.resolve(ui.style());
                let mut right = rect.right() - 8.0;
                if let Some(t) = e.target {
                    let color = if is_lit { chrome.text } else { chrome.text2 };
                    let galley = ui.painter().layout_no_wrap(
                        (t.page + 1).to_string(),
                        chrome::small(),
                        color,
                    );
                    right -= galley.size().x;
                    let y = rect.center().y - galley.size().y / 2.0;
                    ui.painter()
                        .galley(pos2(right, y), galley, Color32::PLACEHOLDER);
                    right -= 8.0;
                }
                let text_left = left + INDENT + 4.0;
                let mut job =
                    egui::text::LayoutJob::simple_singleline(e.title.clone(), font, text_color);
                job.wrap =
                    egui::text::TextWrapping::truncate_at_width((right - text_left).max(0.0));
                let galley = ui.painter().layout_job(job);
                let truncated = galley.elided;
                let y = rect.center().y - galley.size().y / 2.0;
                ui.painter()
                    .galley(pos2(text_left, y), galley, Color32::PLACEHOLDER);

                let on_arrow = e.has_children(i)
                    && resp
                        .interact_pointer_pos()
                        .is_some_and(|p| arrow_zone.contains(&p.x));
                // egui counts to three and stays there.
                let again = resp.double_clicked() || resp.triple_clicked();
                let second = again && !self.second;
                if resp.clicked() {
                    self.second = second;
                }
                if on_arrow && resp.clicked() || e.has_children(i) && second {
                    toggle = Some(i);
                } else if resp.clicked() && !on_arrow {
                    clicked = e.target.map(|t| (i, t));
                    // The row stays under the pointer, for the next click.
                    if clicked.is_some() {
                        self.shown = self.lit(entries, &rows, Some(i));
                    }
                }
                if truncated {
                    resp.on_hover_text(&e.title);
                }
            }
        });
        ui.data_mut(|d| {
            d.insert_temp(
                state_id,
                (output.state.clamped_offset().y, output.inner_rect.height()),
            )
        });
        if let Some(i) = toggle {
            self.toggle(i);
            // Another row may stand for the same place now. The list stays
            // where it is, at the entry the user is looking at.
            let rows = visible(entries, |i| self.is_open(i));
            self.shown = self.lit(entries, &rows, current);
        }
        clicked
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Depth, title and where it leads (page and y).
    type Item<'a> = (usize, &'a str, Option<(usize, f32)>);

    /// Entries from items, with `end` filled in.
    fn tree(items: &[Item]) -> Vec<Entry> {
        let mut entries: Vec<Entry> = items
            .iter()
            .map(|&(depth, title, at)| Entry {
                title: title.into(),
                depth,
                end: 0,
                target: at.map(|(page, y)| Target {
                    page,
                    x: None,
                    y: Some(y),
                }),
                right: false,
            })
            .collect();
        for i in 0..entries.len() {
            let d = entries[i].depth;
            let end = (i + 1..entries.len())
                .find(|&j| entries[j].depth <= d)
                .unwrap_or(entries.len());
            entries[i].end = end;
        }
        entries
    }

    fn sample() -> Vec<Entry> {
        tree(&[
            (0, "Intro", Some((0, 100.0))),
            (0, "Method", Some((1, 50.0))),
            (1, "Setup", Some((1, 400.0))),
            (2, "Detail", Some((2, 10.0))),
            (1, "Data", Some((3, 0.0))),
            (0, "Website", None),
            (0, "End", Some((5, 300.0))),
        ])
    }

    #[test]
    fn closed_entries_hide_what_is_under_them() {
        let e = sample();
        assert_eq!(visible(&e, |_| true), vec![0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(visible(&e, |_| false), vec![0, 1, 5, 6]);
        assert_eq!(visible(&e, |i| i == 1), vec![0, 1, 2, 4, 5, 6]);
        // Opening an entry under a closed one shows nothing more.
        assert_eq!(visible(&e, |i| i == 2), vec![0, 1, 5, 6]);
    }

    #[test]
    fn the_current_entry_is_the_last_that_starts_before() {
        let e = sample();
        assert_eq!(current(&e, 0, 50.0, false), None);
        assert_eq!(current(&e, 0, 100.0, false), Some(0));
        assert_eq!(current(&e, 1, 0.0, false), Some(0));
        assert_eq!(current(&e, 1, 60.0, false), Some(1));
        assert_eq!(current(&e, 2, 5.0, false), Some(2));
        assert_eq!(current(&e, 2, 500.0, false), Some(3));
        assert_eq!(current(&e, 4, 0.0, false), Some(4));
        assert_eq!(current(&e, 9, 0.0, false), Some(6));
        // A section and its first subsection at the same place: the
        // subsection.
        let same = tree(&[(0, "A", Some((0, 10.0))), (1, "A.1", Some((0, 10.0)))]);
        assert_eq!(current(&same, 0, 20.0, false), Some(1));
        // Three sections somewhere on a page: the first, until the next page.
        let mut pages = tree(&[
            (0, "A", Some((0, 0.0))),
            (0, "B", Some((1, 0.0))),
            (0, "C", Some((1, 0.0))),
            (0, "D", Some((1, 0.0))),
        ]);
        for target in pages.iter_mut().filter_map(|e| e.target.as_mut()) {
            target.y = None;
        }
        assert_eq!(current(&pages, 1, 0.0, false), Some(1));
        assert_eq!(current(&pages, 1, 700.0, false), Some(1));
        assert_eq!(current(&pages, 2, 0.0, false), Some(3));
        // Entries out of order still give the furthest one passed.
        let odd = tree(&[(0, "Late", Some((3, 0.0))), (0, "Early", Some((1, 0.0)))]);
        assert_eq!(current(&odd, 2, 0.0, false), Some(1));
    }

    #[test]
    fn a_hidden_current_entry_lights_the_closed_one_above_it() {
        let e = sample();
        let rows = visible(&e, |_| false);
        assert_eq!(row_of(&e, &rows, 3), Some(1));
        assert_eq!(row_of(&e, &rows, 6), Some(3));
        assert_eq!(row_of(&e, &rows, 0), Some(0));
        let rows = visible(&e, |_| true);
        assert_eq!(row_of(&e, &rows, 3), Some(3));
    }

    #[test]
    fn being_open_follows_the_titles_through_a_rebuild() {
        let e = sample();
        let mut s = Sidebar::default();
        s.set_entries(&e, false);
        assert!(s.is_open(1), "small outlines start open");
        s.toggle(1);
        assert!(!s.is_open(1));
        // A section is added before it: "Method" is still closed.
        let mut items: Vec<Item> = vec![(0, "New", None)];
        items.extend(e.iter().map(|x| (x.depth, x.title.as_str(), None)));
        let rebuilt = tree(&items);
        s.set_entries(&rebuilt, true);
        assert!(s.is_open(0) && !s.is_open(2) && s.is_open(3));
        // Another document starts afresh.
        s.set_entries(&rebuilt, false);
        assert!(s.is_open(2));
    }

    #[test]
    fn being_open_does_not_depend_on_the_numbers() {
        for numbers in [
            ["1", "2", "3"],
            ["A.1", "A.2", "A.3"],
            ["第一章", "第二章", "第三章"],
        ] {
            let title = |n: usize, t: &str| format!("{} {t}", numbers[n]);
            let (one, two) = (title(0, "One"), title(1, "Two"));
            let old = [(0, one.as_str(), None), (0, &two, None), (1, "A", None)];
            let mut s = Sidebar::default();
            s.set_entries(&tree(&old), false);
            s.toggle(1);
            let (new, one, two) = (title(0, "New"), title(1, "One"), title(2, "Two"));
            let new = [
                (0, new.as_str(), None),
                (0, &one, None),
                (0, &two, None),
                (1, "A", None),
            ];
            s.set_entries(&tree(&new), true);
            assert!(s.is_open(1) && !s.is_open(2), "{numbers:?}");
        }
    }

    #[test]
    fn years_are_no_numbers_of_sections() {
        for (title, is) in [
            ("2.1 Method", "Method"),
            ("12. Method", "Method"),
            ("B.10.3 Method", "Method"),
            ("第三章 方法", "方法"),
            ("2023 Exam", "2023 Exam"),
            ("3D Case", "3D Case"),
            ("2024-05-01 Notes", "2024-05-01 Notes"),
            ("A Method", "A Method"),
            ("Method", "Method"),
            ("... and more", "... and more"),
        ] {
            assert_eq!(without_number(title), is);
        }
        let mut s = Sidebar::default();
        let old = [
            (0, "2023 Exam", None),
            (1, "A", None),
            (0, "2022 Exam", None),
            (1, "A", None),
        ];
        s.set_entries(&tree(&old), false);
        s.toggle(0);
        let new = [(0, "2024 Exam", None), (1, "A", None)];
        let new: Vec<_> = new.into_iter().chain(old).collect();
        s.set_entries(&tree(&new), true);
        assert!(s.is_open(0) != s.is_open(2) && s.is_open(0) == s.is_open(4));
    }

    #[test]
    fn titles_are_cleaned() {
        assert_eq!(
            clean_title("  A\n  title\twith\r\nbreaks "),
            "A title with breaks"
        );
        assert_eq!(clean_title("\u{0}x\u{7}"), "x");
        let long = "长".repeat(300);
        let t = clean_title(&long);
        assert!(t.len() <= MAX_TITLE + '…'.len_utf8() && t.ends_with('…'));
    }

    /// A PDF of three pages, 300 high, and of outline entries: what each has
    /// besides /Parent, /Prev and /Next, all on one level. Object 10 + i is
    /// entry i; the pages are objects 3 to 5, and 6 is a page cut out.
    fn pdf(entries: &[&str], more: &str) -> Document {
        Document::from_bytes(pdf_bytes(entries, more).as_bytes(), "application/pdf").unwrap()
    }

    pub fn pdf_bytes(entries: &[&str], more: &str) -> String {
        let mut objects = vec![
            (
                1,
                format!("<</Type/Catalog/Pages 2 0 R/Outlines 7 0 R{more}>>"),
            ),
            (
                2,
                "<</Type/Pages/Count 3/Kids[3 0 R 4 0 R 5 0 R]/MediaBox[0 0 200 300]>>".into(),
            ),
            (
                7,
                format!("<</First 10 0 R/Last {} 0 R>>", 9 + entries.len()),
            ),
        ];
        objects.extend((3..7).map(|n| (n, "<</Type/Page/Parent 2 0 R>>".to_string())));
        for (i, entry) in entries.iter().enumerate() {
            let mut e = format!("<</Parent 7 0 R {entry}");
            if i > 0 {
                e += &format!("/Prev {} 0 R", 9 + i);
            }
            if i + 1 < entries.len() {
                e += &format!("/Next {} 0 R", 11 + i);
            }
            objects.push((10 + i, e + ">>"));
        }
        file_of(objects)
    }

    fn document(objects: Vec<(usize, String)>) -> Document {
        Document::from_bytes(file_of(objects).as_bytes(), "application/pdf").unwrap()
    }

    pub fn file_of(mut objects: Vec<(usize, String)>) -> String {
        objects.sort();
        let mut out = String::from("%PDF-1.7\n");
        let mut table = String::new();
        for (n, object) in &objects {
            table += &format!("{n} 1\n{:010} 00000 n \n", out.len());
            out += &format!("{n} 0 obj\n{object}\nendobj\n");
        }
        let (start, size) = (out.len(), objects.last().unwrap().0 + 1);
        out += &format!("xref\n0 1\n0000000000 65535 f \n{table}");
        out += &format!("trailer\n<</Root 1 0 R/Size {size}>>\nstartxref\n{start}\n%%EOF\n");
        out
    }

    fn read_all(doc: &Document) -> Vec<(String, Option<usize>)> {
        let pages = vec![Rect::new(0.0, 0.0, 200.0, 300.0); 3];
        let entries = read(doc, &pages);
        let page = |e: Entry| (e.title, e.target.map(|t| t.page));
        entries.into_iter().map(page).collect()
    }

    #[test]
    fn an_entry_without_a_title_is_read() {
        let doc = pdf(
            &[
                "/Title(One)/Dest[3 0 R/Fit]",
                "/Dest[4 0 R/Fit]",
                "/Title(Three)",
            ],
            "",
        );
        let all = [("One", Some(0)), ("", Some(1)), ("Three", None)];
        assert_eq!(read_all(&doc), all.map(|(t, p)| (t.to_string(), p)));
    }

    /// With a zero character at the end, or half of an emoji, as some
    /// programs write them.
    #[test]
    fn titles_are_read_in_all_encodings() {
        let titles = [
            (r"/Title(Gr\366\337e \204 1)", "Größe — 1"),
            (r"/Title(Gr\366\337e \204 2\000)", "Größe — 2"),
            ("/Title<FEFF00530065>", "Se"),
            ("/Title<FEFF005300650000>", "Se"),
            ("/Title<FFFE530065000000>", "Se"),
            ("/Title<FEFF7B2C4E007AE000205F158A000000>", "第一章 引言"),
            ("/Title<FEFF0041D83DDE000000>", "A😀"),
            ("/Title<FEFF0041D83D>", "A"),
            ("/Title<FEFF001B0065006E001B00530065007400000000>", "Set"),
            ("/Title<EFBBBFC3A900>", "é"),
            ("/Title 5", ""),
        ];
        let got = read_all(&pdf(&titles.map(|t| t.0), ""));
        let got: Vec<&str> = got.iter().map(|e| e.0.as_str()).collect();
        assert_eq!(got, titles.map(|t| t.1));
    }

    /// One bad entry does not lose the others, nor lead to the first page.
    #[test]
    fn entries_of_pages_there_are_not_lead_nowhere() {
        let entries = [
            "/Title(a)/Dest[5 0 R/Fit]",
            "/Title(b)/Dest[99/Fit]",
            "/Title(c)/Dest[-1/Fit]",
            "/Title(d)/Dest[1/Fit]",
            "/Title(e)/Dest[6 0 R/Fit]",
            "/Title(f)/Dest[null/Fit]",
            "/Title(g)/A<</S/GoTo/D(there)>>",
            "/Title(h)/A<</S/GoTo/D(gone)>>",
            "/Title(i)/A<</S/GoTo/D(plain)>>",
            "/Title(j)/A<</S/URI/URI(https://example.org)>>",
            "/Title(k)/Dest(nowhere)",
            "/Title(l)/A<</S/Named/N/LastPage>>",
            "/Title(m)/A<</S/Named/N/FirstPage>>",
            "/Title(n)/A<</S/Named/N/GoBack>>",
        ];
        let names = "/Names<</Dests<</Names[(gone)<</D[6 0 R/Fit]>>(plain)[5 0 R/Fit]\
                     (there)<</D[4 0 R/Fit]>>]>>>>";
        let pages = [2, 9, 9, 1, 9, 9, 1, 9, 2, 9, 9, 2, 0, 9].map(|p| (p != 9).then_some(p));
        let got = read_all(&pdf(&entries, names));
        assert_eq!(got.iter().map(|e| e.1).collect::<Vec<_>>(), pages);
        // The names of PDF 1.1.
        let entries = ["/Title(a)/Dest/there", "/Title(b)/Dest/gone"];
        let names = "/Dests<</there[4 0 R/Fit]/gone[6 0 R/Fit]>>";
        let got = read_all(&pdf(&entries, names));
        assert_eq!(got, [("a".to_string(), Some(1)), ("b".to_string(), None)]);
    }

    #[test]
    fn a_very_deep_or_circular_outline_does_no_harm() {
        let level = |i: usize, down: usize| {
            (
                i,
                format!(
                    "<</Title(t)/Parent {} 0 R/First {down} 0 R/Last {down} 0 R>>",
                    i - 1
                ),
            )
        };
        let head = |first: usize| {
            vec![
                (
                    1,
                    "<</Type/Catalog/Pages 2 0 R/Outlines 9 0 R>>".to_string(),
                ),
                (
                    2,
                    "<</Type/Pages/Count 1/Kids[3 0 R]/MediaBox[0 0 200 300]>>".to_string(),
                ),
                (3, "<</Type/Page/Parent 2 0 R>>".to_string()),
                (9, format!("<</First {first} 0 R/Last {first} 0 R>>")),
            ]
        };
        let mut deep = head(10);
        deep.extend((10..20_000).map(|i| level(i, i + 1)));
        deep.push((20_000, "<</Title(end)/Parent 19999 0 R>>".to_string()));
        assert_eq!(read_all(&document(deep)).len(), MAX_DEPTH);
        let mut circle = head(10);
        circle.extend([level(10, 11), level(11, 10)]);
        assert_eq!(read_all(&document(circle)).len(), 2);
    }

    /// Links to entries there are not, or that are something else.
    #[test]
    fn an_outline_ends_where_an_entry_is_missing() {
        for gone in ["90 0 R", "[1]", "null", "42"] {
            let mut last = format!("/Title(b)/First {gone}/Last {gone}");
            let doc = pdf(&["/Title(a)", &last], "");
            assert_eq!(read_all(&doc).len(), 2, "{gone}");
            last = format!("/Title(b)/Next {gone}");
            let doc = pdf(&["/Title(a)", &last], "");
            assert_eq!(read_all(&doc).len(), 2, "{gone}");
        }
        let root = "/Outlines<</First 90 0 R/Last 90 0 R/Count 0>>";
        assert!(read_all(&pdf(&["/Title(a)"], root)).len() <= 1);
    }

    /// MuPDF rebuilds its table of objects when an offset is wrong, and
    /// forgets what was changed until then.
    #[test]
    fn a_wrong_offset_loses_nothing() {
        let entries = [
            "/Title(a)/Dest[3 0 R/Fit]",
            "/Dest[99/Fit]",
            "/Title(c)/Dest(x)",
        ];
        let names = "/Names<</Dests<</Names[(x)[5 0 R/Fit]]>>>>";
        let all = [("a", Some(0)), ("", None), ("c", Some(2))].map(|(t, p)| (t.to_string(), p));
        let whole = pdf_bytes(&entries, names);
        for object in ["11 0 obj", "12 0 obj"] {
            let at = whole.find(&format!("\n{object}")).unwrap() + 1;
            let (right, wrong) = (format!("{at:010} "), format!("{:010} ", at + 3));
            assert_eq!(whole.matches(&right).count(), 1);
            let doc = whole.replace(&right, &wrong);
            let doc = Document::from_bytes(doc.as_bytes(), "application/pdf").unwrap();
            assert_eq!(read_all(&doc), all, "{object}");
        }
    }

    /// Where on the page an entry leads, for each way to say so.
    #[test]
    fn places_are_in_points_from_the_top_left() {
        let page = "/MediaBox[0 0 200 300]/CropBox[20 30 180 280]";
        let views = [
            ("/XYZ 50 200 0", Some(30.0), Some(80.0)),
            ("/XYZ null 200 null", None, Some(80.0)),
            ("/XYZ 50 null null", Some(30.0), None),
            ("/XYZ", None, None),
            ("/Fit", None, None),
            ("/FitH 200", None, Some(80.0)),
            ("/FitH null", None, None),
            ("/FitBH 200", None, Some(80.0)),
            ("/FitV 50", Some(30.0), None),
            ("/FitR 50 100 90 200", Some(30.0), Some(80.0)),
            ("/Other 50 200", Some(30.0), Some(80.0)),
        ];
        let entries = views.map(|v| format!("/Title(t)/Dest[4 0 R{}]", v.0));
        let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
        let whole = pdf_bytes(&entries, "").replacen("/MediaBox[0 0 200 300]", page, 1);
        let doc = Document::from_bytes(whole.as_bytes(), "application/pdf").unwrap();
        let bounds: Vec<Rect> = (0..3)
            .map(|p| doc.load_page(p).unwrap().bounds().unwrap())
            .collect();
        for (e, (view, x, y)) in read(&doc, &bounds).iter().zip(views) {
            let t = e.target.as_ref().unwrap();
            assert_eq!((t.page, t.x, t.y), (1, x, y), "{view}");
        }
    }

    #[test]
    fn in_two_columns_the_last_section_of_a_page_goes_on() {
        let e = tree(&[
            (0, "Left, low", Some((0, 620.0))),
            (0, "Right, high", Some((0, 520.0))),
            (0, "Later", Some((4, 80.0))),
        ]);
        assert_eq!(current(&e, 0, 550.0, false), Some(1));
        assert_eq!(current(&e, 1, 0.0, false), Some(1));
        assert_eq!(current(&e, 3, 700.0, false), Some(1));
        assert_eq!(current(&e, 4, 100.0, false), Some(2));
    }

    #[test]
    fn two_columns_are_read_one_after_the_other() {
        let mut e = tree(&[
            (0, "Before", Some((0, 500.0))),
            (0, "Left", Some((1, 100.0))),
            (0, "Left, low", Some((1, 400.0))),
            (0, "Right", Some((1, 60.0))),
            (1, "Right, below", Some((1, 300.0))),
            (0, "After", Some((2, 90.0))),
        ]);
        e[3].right = true;
        e[4].right = true;
        assert_eq!(current(&e, 1, 80.0, false), Some(0));
        assert_eq!(current(&e, 1, 120.0, false), Some(1));
        assert_eq!(current(&e, 1, 700.0, false), Some(2));
        assert_eq!(current(&e, 1, 20.0, true), Some(2));
        assert_eq!(current(&e, 1, 80.0, true), Some(3));
        assert_eq!(current(&e, 1, 700.0, true), Some(4));
        assert_eq!(current(&e, 2, 0.0, false), Some(4));
        // A page of one column, of which only the right half is seen.
        assert_eq!(current(&e, 2, 50.0, true), Some(4));
        assert_eq!(current(&e, 2, 95.0, true), Some(5));
    }

    #[test]
    fn the_right_column_is_known_by_where_an_entry_leads() {
        let at = |place: &str| format!("/Title(A)/Dest[3 0 R {place}]");
        let entries = [
            "/XYZ 20 200 0",
            "/XYZ 99 200 0",
            "/XYZ 95 200 0",
            "/XYZ null 200 0",
            "/Fit",
        ];
        let doc = pdf(&entries.map(at).each_ref().map(|e| &**e), "");
        let pages = vec![Rect::new(0.0, 0.0, 200.0, 300.0); 3];
        let right: Vec<bool> = read(&doc, &pages).iter().map(|e| e.right).collect();
        assert_eq!(right, [false, true, false, false, false]);
    }

    /// Chapters with three sections each.
    fn chapters(n: usize) -> Vec<Entry> {
        let mut items: Vec<Item> = Vec::new();
        for c in 0..n {
            items.push((0, "Experiment", Some((c, 10.0))));
            items.extend(["A", "B", "C"].map(|t| (1, t, Some((c, 100.0)))));
        }
        tree(&items)
    }

    #[test]
    fn entries_of_the_same_title_are_opened_one_by_one() {
        let e = chapters(3);
        let mut s = Sidebar::default();
        s.set_entries(&e, false);
        s.toggle(4);
        assert!(s.is_open(0) && !s.is_open(4) && s.is_open(8));
    }

    /// One entry more or less does not turn open into closed.
    #[test]
    fn a_growing_outline_stays_as_it_was_opened() {
        let (small, large) = (chapters(10), chapters(11));
        assert!(small.len() <= OPEN_UP_TO && large.len() > OPEN_UP_TO);
        let mut s = Sidebar::default();
        s.set_entries(&small, false);
        s.toggle(0);
        s.set_entries(&large, true);
        assert!(!s.is_open(0) && s.is_open(4) && s.is_open(40));
        s.set_entries(&small, true);
        assert!(!s.is_open(0) && s.is_open(4));
        // The first build may have none yet.
        s.set_entries(&[], false);
        s.set_entries(&large, true);
        assert!(!s.is_open(0) && !s.is_open(4));
        // Nor has the first one after LaTeX's files were deleted.
        s.toggle(4);
        s.set_entries(&[], true);
        s.set_entries(&large, true);
        assert!(!s.is_open(0) && s.is_open(4));
        s.set_entries(&large, false);
        assert!(!s.is_open(4));
    }

    #[test]
    fn the_list_follows_an_entry_that_moves_down() {
        let mut p = Panel::new(chapters(3));
        p.frame(6, Vec::new());
        assert_eq!(p.frame(6, Vec::new()).0, 0.0);
        // Five more sections in the first chapter.
        let mut longer = p.entries.clone();
        longer.splice(1..1, tree(&[(1, "new", None); 5]));
        set_ends(&mut longer);
        p.sidebar.set_entries(&longer, true);
        p.entries = longer;
        p.frame(11, Vec::new());
        assert!(p.frame(11, Vec::new()).0 > 0.0);
    }

    /// The sidebar in a window 300 high, and what is done with it.
    struct Panel {
        ctx: egui::Context,
        sidebar: Sidebar,
        entries: Vec<Entry>,
        time: f64,
    }

    impl Panel {
        fn new(entries: Vec<Entry>) -> Panel {
            let mut sidebar = Sidebar::default();
            sidebar.set_entries(&entries, false);
            let ctx = egui::Context::default();
            chrome::install(&ctx);
            Panel {
                ctx,
                sidebar,
                entries,
                time: 0.0,
            }
        }

        /// A frame. How far down the list is, and the entry clicked.
        fn frame(&mut self, current: usize, events: Vec<egui::Event>) -> (f32, Option<usize>) {
            self.time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(250.0, 300.0),
                )),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut got = (0.0, None);
            let mut out = self.ctx.clone().run_ui(input, |ui| {
                let chrome = Chrome::of(false);
                let clicked =
                    self.sidebar
                        .show(ui, chrome, &Words::ENGLISH, &self.entries, Some(current));
                let id = ui.make_persistent_id("outline-view");
                let view: Option<(f32, f32)> = ui.data(|d| d.get_temp(id));
                got = (view.unwrap().0, clicked.map(|(i, _)| i));
            });
            out.textures_delta.clear();
            got
        }

        fn wheel(&mut self, current: usize, by: f32) {
            let wheel = egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, by),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(current, Vec::new());
            self.frame(
                current,
                vec![egui::Event::PointerMoved(pos2(100.0, 100.0)), wheel],
            );
            for _ in 0..30 {
                self.frame(current, Vec::new());
            }
        }

        fn click(&mut self, current: usize, x: f32, y: f32) -> (f32, Option<usize>) {
            let button = |pressed| egui::Event::PointerButton {
                pos: pos2(x, y),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.frame(current, vec![egui::Event::PointerMoved(pos2(x, y))]);
            self.frame(current, vec![button(true)]);
            let (_, clicked) = self.frame(current, vec![button(false)]);
            let current = clicked.unwrap_or(current);
            (self.frame(current, Vec::new()).0, clicked)
        }
    }

    #[test]
    fn the_list_shows_the_current_entry_and_stays_when_one_is_closed() {
        let mut p = Panel::new(chapters(10));
        // Shown for the first time at the end of the document.
        p.frame(39, Vec::new());
        let (end, _) = p.frame(39, Vec::new());
        assert!(end > 700.0, "{end}");
        // Back up with the wheel, and the first chapter closed.
        p.wheel(39, 5000.0);
        assert_eq!(p.frame(39, Vec::new()).0, 0.0);
        let first = CAPTION + ROW / 2.0 + 4.0;
        assert_eq!(p.click(39, 15.0, first), (0.0, None));
        assert!(!p.sidebar.is_open(0) && p.sidebar.is_open(4));
        // Another section comes up: the list goes there.
        p.frame(38, Vec::new());
        assert!(p.frame(38, Vec::new()).0 > 500.0);
    }

    /// The row at the lower edge, partly hidden: the list does not go away
    /// under the pointer.
    #[test]
    fn a_double_click_counts_for_the_entry_clicked() {
        let mut p = Panel::new(chapters(30));
        p.wheel(0, -13.0);
        let entry = visible(&p.entries, |i| p.sidebar.is_open(i))[10];
        assert_eq!(p.click(0, 100.0, 292.0), (13.0, Some(entry)));
        assert_eq!(p.click(entry, 100.0, 292.0), (13.0, None));
        assert!(p.sidebar.is_open(entry));
        // Two more, still within the time that egui counts on: closed again.
        assert_eq!(p.click(entry, 100.0, 292.0), (13.0, Some(entry)));
        assert_eq!(p.click(entry, 100.0, 292.0), (13.0, None));
        assert!(!p.sidebar.is_open(entry));
    }

    #[test]
    fn a_click_beside_the_title_counts_where_there_is_no_arrow() {
        let mut p = Panel::new(sample());
        let row = |r: usize| CAPTION + 4.0 + (r as f32 + 0.5) * ROW;
        p.frame(0, Vec::new());
        assert_eq!(p.click(0, 15.0, row(0)).1, Some(0));
        assert_eq!(p.click(0, 15.0, row(1)).1, None);
        assert!(!p.sidebar.is_open(1));
    }
}
