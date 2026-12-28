//! SyncTeX: links places in the LaTeX sources with places in the PDF.
//!
//! The reference SyncTeX parser (third_party/synctex, in C) does the parsing
//! and the queries. texpeek reads the `.synctex.gz` file itself and hands the
//! parser the decompressed bytes through the `gz*` functions at the end of
//! this file, so the parser never opens a file: names in any language work,
//! whatever the system code page.
//!
//! Queries run on their own thread ([`spawn`]), which also does the file
//! reading, so a large file never holds up the window.

use crate::names;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_long, c_uint, c_void};
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::ptr::{self, NonNull};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::SystemTime;

mod ffi {
    use std::ffi::{c_char, c_float, c_int, c_long};

    #[repr(C)]
    pub struct Scanner {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct Node {
        _private: [u8; 0],
    }

    unsafe extern "C" {
        pub fn synctex_scanner_new_with_output_file(
            output: *const c_char,
            build_directory: *const c_char,
            parse: c_int,
        ) -> *mut Scanner;
        pub fn synctex_scanner_free(scanner: *mut Scanner) -> c_int;
        pub fn synctex_scanner_input(scanner: *mut Scanner) -> *mut Node;
        pub fn synctex_scanner_get_name(scanner: *mut Scanner, tag: c_int) -> *const c_char;
        pub fn synctex_display_query_tag(
            scanner: *mut Scanner,
            tag: c_int,
            line: c_int,
            column: c_int,
            page_hint: c_int,
        ) -> c_long;
        pub fn synctex_edit_query(
            scanner: *mut Scanner,
            page: c_int,
            h: c_float,
            v: c_float,
        ) -> c_long;
        pub fn synctex_scanner_next_result(scanner: *mut Scanner) -> *mut Node;
        /// The box that holds a page (1-based), as TeX shipped it out.
        pub fn synctex_sheet_content(scanner: *mut Scanner, page: c_int) -> *mut Node;
        pub fn synctex_node_sibling(node: *mut Node) -> *mut Node;
        pub fn synctex_node_parent(node: *mut Node) -> *mut Node;
        pub fn synctex_node_child(node: *mut Node) -> *mut Node;
        /// The type of the node, or of the node it stands for.
        pub fn synctex_node_target_type(node: *mut Node) -> c_int;
        pub fn synctex_node_mean_line(node: *mut Node) -> c_int;
        /// The node a query result stands for.
        pub fn synctex_node_target(node: *mut Node) -> *mut Node;
        pub fn synctex_node_type(node: *mut Node) -> c_int;
        pub fn synctex_node_tag(node: *mut Node) -> c_int;
        pub fn synctex_node_line(node: *mut Node) -> c_int;
        pub fn synctex_node_column(node: *mut Node) -> c_int;
        pub fn synctex_node_page(node: *mut Node) -> c_int;
        pub fn synctex_node_visible_h(node: *mut Node) -> c_float;
        pub fn synctex_node_visible_v(node: *mut Node) -> c_float;
        pub fn synctex_node_visible_width(node: *mut Node) -> c_float;
        pub fn synctex_node_visible_height(node: *mut Node) -> c_float;
        pub fn synctex_node_visible_depth(node: *mut Node) -> c_float;
        pub fn synctex_node_box_visible_h(node: *mut Node) -> c_float;
        pub fn synctex_node_box_visible_v(node: *mut Node) -> c_float;
        pub fn synctex_node_box_visible_width(node: *mut Node) -> c_float;
        pub fn synctex_node_box_visible_height(node: *mut Node) -> c_float;
        pub fn synctex_node_box_visible_depth(node: *mut Node) -> c_float;
    }

    /// Some values of `synctex_node_type`.
    pub const VBOX: c_int = 5;
    pub const VOID_VBOX: c_int = 6;
    pub const HBOX: c_int = 7;
    pub const VOID_HBOX: c_int = 8;
    pub const RULE: c_int = 11;
    /// A place between two characters, `x` in the file.
    pub const BOUNDARY: c_int = 13;
}

/// A rectangle on a page, in points from the top left corner of the page as
/// TeX laid it out. [`PageTransform`] maps it onto the page as displayed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SyncRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl SyncRect {
    fn is_empty(&self) -> bool {
        !(self.w > 0.0 && self.h > 0.0)
    }

    /// The smallest rectangle around both.
    fn union(&self, other: &SyncRect) -> SyncRect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        SyncRect {
            x,
            y,
            w: (self.x + self.w).max(other.x + other.w) - x,
            h: (self.y + self.h).max(other.y + other.h) - y,
        }
    }

    fn area(&self) -> f32 {
        self.w * self.h
    }

    fn has_area(&self) -> bool {
        self.w >= 0.5 && self.h >= 0.5
    }

    /// Whether `other` lies within this rectangle, give or take `tol`.
    fn contains(&self, other: &SyncRect, tol: f32) -> bool {
        other.x >= self.x - tol
            && other.y >= self.y - tol
            && other.x + other.w <= self.x + self.w + tol
            && other.y + other.h <= self.y + self.h + tol
    }
}

/// A quarter turn that graphicx gave a box (`\rotatebox{90}`, lscape's
/// landscape pages, sidewaystable). SyncTeX records the box's contents
/// where TeX placed them before the turn; this says where they ended up.
#[derive(Clone, Copy, Debug, PartialEq)]
struct QuarterTurn {
    /// The box's reference point, which graphicx turns it around.
    pivot: (f32, f32),
    /// Counterclockwise as seen on the page, or clockwise.
    counterclockwise: bool,
}

impl QuarterTurn {
    fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        let (dx, dy) = (x - self.pivot.0, y - self.pivot.1);
        // y grows downwards.
        let (dx, dy) = if self.counterclockwise {
            (dy, -dx)
        } else {
            (-dy, dx)
        };
        (self.pivot.0 + dx, self.pivot.1 + dy)
    }

    /// Where a point shown at (`x`, `y`) was before the turn.
    fn unapply(&self, x: f32, y: f32) -> (f32, f32) {
        QuarterTurn {
            counterclockwise: !self.counterclockwise,
            ..*self
        }
        .apply(x, y)
    }

    fn rect(&self, r: SyncRect) -> SyncRect {
        let (x0, y0) = self.apply(r.x, r.y);
        let (x1, y1) = self.apply(r.x + r.w, r.y + r.h);
        SyncRect {
            x: x0.min(x1),
            y: y0.min(y1),
            w: (x1 - x0).abs(),
            h: (y1 - y0).abs(),
        }
    }
}

/// The extent of a box node, in page coordinates.
unsafe fn box_rect(node: *mut ffi::Node) -> SyncRect {
    unsafe {
        let (h, v) = (
            ffi::synctex_node_visible_h(node),
            ffi::synctex_node_visible_v(node),
        );
        let w = ffi::synctex_node_visible_width(node);
        let height = ffi::synctex_node_visible_height(node);
        let depth = ffi::synctex_node_visible_depth(node);
        SyncRect {
            x: h.min(h + w),
            y: v - height,
            w: w.abs(),
            h: height + depth,
        }
    }
}

/// Two turns the same, give or take a rounding error.
fn same_turn(a: &QuarterTurn, b: &QuarterTurn) -> bool {
    a.counterclockwise == b.counterclockwise
        && (a.pivot.0 - b.pivot.0).abs() < 0.5
        && (a.pivot.1 - b.pivot.1).abs() < 0.5
}

/// A turned box: the turn graphicx gave it, and the box that holds its place.
type Turned = (QuarterTurn, *mut ffi::Node);

/// The turns of the turned boxes a node is in, innermost first.
#[derive(Clone, Default)]
struct Turns(Vec<Turned>);

impl Turns {
    /// Whether `t` is one of these turns already: a box inside a turned box
    /// can pass for turned too (it is as big, or it sits at the same point),
    /// but only one of them was turned.
    fn has(&self, (t, a): &Turned) -> bool {
        self.0.iter().any(|(u, b)| b == a || same_turn(t, u))
    }

    fn apply(&self, r: SyncRect) -> SyncRect {
        self.0.iter().fold(r, |r, (t, _)| t.rect(r))
    }
}

fn is_box(t: c_int) -> bool {
    matches!(t, ffi::VBOX | ffi::VOID_VBOX | ffi::HBOX | ffi::VOID_HBOX)
}

fn is_hbox(t: c_int) -> bool {
    t == ffi::HBOX || t == ffi::VOID_HBOX
}

/// The tag, line and column of a node.
unsafe fn source_of(node: *mut ffi::Node) -> (c_int, c_int, c_int) {
    unsafe {
        (
            ffi::synctex_node_tag(node),
            ffi::synctex_node_line(node),
            ffi::synctex_node_column(node),
        )
    }
}

/// The tag and the line of a node.
unsafe fn line_of(node: *mut ffi::Node) -> (c_int, c_int) {
    unsafe { (ffi::synctex_node_tag(node), ffi::synctex_node_line(node)) }
}

/// The node in the box of a line that starts nearest before `x`, or else the
/// nearest after it, of those that `count`; the box itself if there is none.
unsafe fn nearest_in(
    line_box: *mut ffi::Node,
    x: f32,
    count: impl Fn(*mut ffi::Node) -> bool,
) -> *mut ffi::Node {
    unsafe {
        let mut node = line_box;
        let mut nearest: Option<(bool, f32)> = None;
        let mut c = ffi::synctex_node_child(line_box);
        while !c.is_null() {
            if count(c) {
                let h = ffi::synctex_node_visible_h(c);
                // Of nodes as near, the later one: the one before is
                // often where the previous line's material ends.
                let key = (h > x, (h - x).abs());
                if nearest.is_none_or(|k| key <= k) {
                    nearest = Some(key);
                    node = c;
                }
            }
            c = ffi::synctex_node_sibling(c);
        }
        node
    }
}

/// The node a query result stands for.
unsafe fn resolve(node: *mut ffi::Node) -> *mut ffi::Node {
    let target = unsafe { ffi::synctex_node_target(node) };
    if target.is_null() { node } else { target }
}

/// Where boxes are shown on the page. SyncTeX records boxes where TeX put
/// them, but graphicx can turn a box afterwards (`\rotatebox{90}`, the
/// landscape pages of lscape, the sideways floats of rotating): its
/// contents are recorded where they were before the turn.
///
/// The nodes must belong to one scanner that outlives this.
#[derive(Default)]
struct Geometry {
    turns: HashMap<*mut ffi::Node, Option<Turned>>,
}

impl Geometry {
    /// The quarter turn box `b` was given, if it is a turned box.
    ///
    /// graphicx puts a turned box B into a box A the size of B turned
    /// around: A's width is B's height and the other way round, and B
    /// turned around its reference point lands on A, while B as recorded
    /// does not.
    ///
    /// rotating's sideways floats turn a box without size, holding the
    /// float laid out across the height of the page: it only fits on the
    /// page turned around the box's reference point.
    unsafe fn turn_of(&mut self, b: *mut ffi::Node) -> Option<Turned> {
        if let Some(&known) = self.turns.get(&b) {
            return known;
        }
        let found = unsafe { self.find_turn(b) };
        self.turns.insert(b, found);
        found
    }

    unsafe fn find_turn(&mut self, b: *mut ffi::Node) -> Option<Turned> {
        const TOL: f32 = 1.0;
        // How far above a turned box its placeholder may be.
        const LEVELS: usize = 6;
        unsafe {
            let t = ffi::synctex_node_type(b);
            if t != ffi::VBOX && t != ffi::HBOX {
                return None;
            }
            let rb = box_rect(b);
            let pivot = (
                ffi::synctex_node_visible_h(b),
                ffi::synctex_node_visible_v(b),
            );
            let turns = |r: SyncRect| {
                [true, false].map(|counterclockwise| {
                    let turn = QuarterTurn {
                        pivot,
                        counterclockwise,
                    };
                    (turn, turn.rect(r))
                })
            };
            if rb.w < TOL && rb.h < TOL {
                let content = Self::content(b)?;
                let page = Self::page(b);
                if content.w <= page.w + TOL {
                    return None;
                }
                let fits: Vec<_> = turns(content)
                    .into_iter()
                    .filter(|(_, r)| page.contains(r, 2.0))
                    .collect();
                return match fits[..] {
                    [(turn, _)] => Some((turn, b)),
                    _ => None,
                };
            }
            if rb.w < TOL || rb.h < TOL {
                return None;
            }
            let mut a = ffi::synctex_node_parent(b);
            for _ in 0..LEVELS {
                let t = ffi::synctex_node_type(a);
                if a.is_null() || (t != ffi::VBOX && t != ffi::HBOX) {
                    break;
                }
                let ra = box_rect(a);
                if (ra.w - rb.h).abs() <= TOL
                    && (ra.h - rb.w).abs() <= TOL
                    && !ra.contains(&rb, TOL)
                    && let Some((turn, _)) =
                        turns(rb).into_iter().find(|(_, r)| ra.contains(r, TOL))
                {
                    return Some((turn, a));
                }
                a = ffi::synctex_node_parent(a);
            }
            None
        }
    }

    /// The smallest rectangle around the boxes with an area inside `b`, as
    /// recorded, or `None` if there are none.
    unsafe fn content(b: *mut ffi::Node) -> Option<SyncRect> {
        const MAX_NODES: usize = 20_000;
        let mut acc: Option<SyncRect> = None;
        let mut stack = vec![unsafe { ffi::synctex_node_child(b) }];
        let mut seen = 0;
        while let Some(mut c) = stack.pop() {
            while !c.is_null() && seen < MAX_NODES {
                seen += 1;
                unsafe {
                    if is_box(ffi::synctex_node_target_type(c)) {
                        let r = box_rect(c);
                        if r.has_area() {
                            acc = Some(acc.map_or(r, |a| a.union(&r)));
                        }
                        stack.push(ffi::synctex_node_child(c));
                    }
                    c = ffi::synctex_node_sibling(c);
                }
            }
        }
        acc
    }

    /// The outermost box around `n`: the page as TeX shipped it out.
    unsafe fn page(n: *mut ffi::Node) -> SyncRect {
        let mut outer = n;
        unsafe {
            let mut p = ffi::synctex_node_parent(n);
            for _ in 0..256 {
                if p.is_null() || !is_box(ffi::synctex_node_target_type(p)) {
                    break;
                }
                outer = p;
                p = ffi::synctex_node_parent(p);
            }
            box_rect(outer)
        }
    }

    /// The turns around `n` and of `n` itself.
    unsafe fn around(&mut self, n: *mut ffi::Node) -> Turns {
        let mut chain = Vec::new();
        let mut p = n;
        for _ in 0..256 {
            if p.is_null() {
                break;
            }
            chain.push(p);
            p = unsafe { ffi::synctex_node_parent(p) };
        }
        // From the outside in, so that of the boxes that pass for turned
        // by the same placeholder, the outermost is taken.
        let mut turns = Turns::default();
        for &b in chain.iter().rev() {
            if let Some(t) = unsafe { self.turn_of(b) }
                && !turns.has(&t)
            {
                turns.0.insert(0, t);
            }
        }
        turns
    }

    /// `turns`, and the turn of box `b` inside them.
    unsafe fn within(&mut self, turns: &Turns, b: *mut ffi::Node) -> Turns {
        let mut turns = turns.clone();
        if let Some(t) = unsafe { self.turn_of(b) }
            && !turns.has(&t)
        {
            turns.0.insert(0, t);
        }
        turns
    }

    /// The box that stands for `node` on the page, chosen as SyncTeX
    /// chooses it for its own rectangles (`_synctex_node_box_visible`): the
    /// box around the node, or the outermost box around that one that holds
    /// the same line of the source and is not much bigger. Unlike SyncTeX,
    /// never a box outside a turned box the node is in, which would mix up
    /// the places before and after the turn, and never a horizontal box
    /// outside a vertical one: that one holds lines of its own, and the box
    /// around it what is beside it too (minipages side by side, beamer's
    /// columns), though their lines can average to about the same.
    unsafe fn measured_box(&mut self, node: *mut ffi::Node) -> *mut ffi::Node {
        // SyncTeX's bound: 1500000 sp, in big points.
        const BOUND: f32 = 1_500_000.0 / 65536.0 * 72.0 / 72.27;
        unsafe {
            let mut n = resolve(node);
            if !is_box(ffi::synctex_node_target_type(n)) {
                let parent = ffi::synctex_node_parent(n);
                if parent.is_null() {
                    return n;
                }
                n = parent;
            }
            let mean = ffi::synctex_node_mean_line(n);
            let mut best = n;
            let mut p = n;
            for _ in 0..256 {
                if self.turn_of(p).is_some() {
                    break;
                }
                p = ffi::synctex_node_parent(p);
                if p.is_null() {
                    break;
                }
                let t = ffi::synctex_node_target_type(p);
                if t == ffi::VBOX || t == ffi::VOID_VBOX {
                    break;
                }
                if is_hbox(t) {
                    if (mean - ffi::synctex_node_mean_line(p)).abs() > 1 {
                        break;
                    }
                    best = p;
                    let r = box_rect(p);
                    if r.w > BOUND || r.h > BOUND {
                        break;
                    }
                }
            }
            best
        }
    }

    /// Where the contents of box `m` are shown on the page: the smallest
    /// rectangle around the boxes in it that have an area, each turned as
    /// graphicx turned it; and whether turned boxes are among them.
    unsafe fn shown_rect(&mut self, m: *mut ffi::Node) -> (SyncRect, bool) {
        // Enough for any line or float; a whole page may be cut short.
        const MAX_NODES: usize = 20_000;
        unsafe {
            let outer = self.around(m);
            let own = outer.apply(box_rect(m));
            let mut acc: Option<SyncRect> = own.has_area().then_some(own);
            let depth = outer.0.len();
            let mut holds_turned = false;
            let mut stack = vec![(ffi::synctex_node_child(m), outer)];
            let mut seen = 0;
            while let Some((first, turns)) = stack.pop() {
                let mut c = first;
                while !c.is_null() && seen < MAX_NODES {
                    seen += 1;
                    if is_box(ffi::synctex_node_target_type(c)) {
                        let inner = self.within(&turns, c);
                        holds_turned |= inner.0.len() > depth;
                        let r = inner.apply(box_rect(c));
                        if r.has_area() {
                            acc = Some(acc.map_or(r, |a| a.union(&r)));
                        }
                        stack.push((ffi::synctex_node_child(c), inner));
                    }
                    c = ffi::synctex_node_sibling(c);
                }
            }
            (acc.unwrap_or(own), holds_turned)
        }
    }
}

/// Where a source line was typeset.
#[derive(Clone, Debug, PartialEq)]
pub struct Forward {
    /// 0-based page number.
    pub page: usize,
    /// The boxes typeset from the line, all on `page`.
    pub rects: Vec<SyncRect>,
}

/// A place in the sources.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub file: PathBuf,
    /// 1-based line number.
    pub line: u32,
    /// 0-based column, if TeX recorded one.
    pub column: Option<u32>,
}

/// Maps points of a page as TeX laid it out (origin at the top left of the
/// media box, y down, unrotated) to points of the page as displayed (origin
/// at the top left of the crop box, rotation applied):
/// `x' = a x + c y + e`, `y' = b x + d y + f`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageTransform {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl PageTransform {
    pub const IDENTITY: PageTransform = PageTransform {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    /// The transform for a PDF page, from its media box (in PDF user space),
    /// MuPDF's page matrix (PDF user space to MuPDF's page space) and the
    /// page bounds in MuPDF's page space, whose top left corner is shown at
    /// the top left of the page.
    pub fn for_pdf_page(
        media: [f32; 4],
        ctm: [f32; 6],
        bounds_origin: (f32, f32),
    ) -> PageTransform {
        let [mx0, _, _, my1] = media;
        let [a, b, c, d, e, f] = ctm;
        // TeX's (h, v) is the PDF user space point (mx0 + h, my1 - v).
        PageTransform {
            a,
            b,
            c: -c,
            d: -d,
            e: a * mx0 + c * my1 + e - bounds_origin.0,
            f: b * mx0 + d * my1 + f - bounds_origin.1,
        }
    }

    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    /// The displayed rectangle covering `r`, as (x0, y0, x1, y1).
    pub fn rect(&self, r: SyncRect) -> (f32, f32, f32, f32) {
        let corners = [
            self.apply(r.x, r.y),
            self.apply(r.x + r.w, r.y),
            self.apply(r.x, r.y + r.h),
            self.apply(r.x + r.w, r.y + r.h),
        ];
        corners.iter().fold(
            (f32::MAX, f32::MAX, f32::MIN, f32::MIN),
            |(x0, y0, x1, y1), &(x, y)| (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
        )
    }

    /// The inverse transform, if there is one.
    pub fn invert(self) -> Option<PageTransform> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-9 || !det.is_finite() {
            return None;
        }
        let (a, b, c, d) = (self.d / det, -self.b / det, -self.c / det, self.a / det);
        Some(PageTransform {
            a,
            b,
            c,
            d,
            e: -(a * self.e + c * self.f),
            f: -(b * self.e + d * self.f),
        })
    }
}

const GZIP_MAGIC: &[u8] = &[0x1f, 0x8b];

/// The most a SyncTeX file may hold, uncompressed: many times what a book
/// of a thousand pages needs.
const MAX_SYNCTEX: u64 = 512 << 20;

/// Decompresses gzip data as zlib's `gzread` does: one member after the
/// other, ignoring anything after the last one (`synctex update` appends
/// plain text to a `.synctex.gz`), but no more than `limit` bytes.
fn gunzip(raw: &[u8], limit: u64) -> Result<Vec<u8>, String> {
    let mut data = Vec::with_capacity(raw.len().saturating_mul(8));
    let mut rest = raw;
    while rest.starts_with(GZIP_MAGIC) {
        let mut member = flate2::bufread::GzDecoder::new(rest);
        let room = limit - data.len() as u64;
        (&mut member)
            .take(room + 1)
            .read_to_end(&mut data)
            .map_err(|e| e.to_string())?;
        if data.len() as u64 > limit {
            return Err(format!("it is larger than {} MB", limit >> 20));
        }
        let before = rest.len();
        rest = member.into_inner();
        if rest.len() == before {
            break;
        }
    }
    Ok(data)
}

/// The SyncTeX file of a PDF, if there is one: `name.synctex.gz` or
/// `name.synctex` next to it (with the name in quotes, as old TeX engines
/// wrote it for names with spaces). The most recently written one wins.
pub fn file_for(pdf: &Path) -> Option<PathBuf> {
    let stem = pdf.file_stem()?.to_string_lossy();
    let dir = pdf.parent().unwrap_or(Path::new(""));
    [
        format!("{stem}.synctex.gz"),
        format!("{stem}.synctex"),
        format!("\"{stem}\".synctex.gz"),
        format!("\"{stem}\".synctex"),
    ]
    .into_iter()
    .map(|name| dir.join(name))
    .filter_map(|path| {
        let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
        Some((modified, path))
    })
    .max_by_key(|(modified, _)| *modified)
    .map(|(_, path)| path)
}

/// A parsed SyncTeX file.
pub struct Synctex {
    scanner: NonNull<ffi::Scanner>,
    /// The directory of the SyncTeX file. Relative source names are taken
    /// to be relative to it.
    dir: PathBuf,
    /// Every source file, the main one first.
    inputs: Vec<Input>,
    /// Whether the names are of files on this system: the document was
    /// built here, not in a container or another system.
    local: bool,
}

/// A source file of a document.
struct Input {
    tag: c_int,
    /// The name as text.
    name: String,
}

// The scanner is only ever used by the thread that owns the Synctex.
unsafe impl Send for Synctex {}

impl Drop for Synctex {
    fn drop(&mut self) {
        unsafe { ffi::synctex_scanner_free(self.scanner.as_ptr()) };
    }
}

/// What is around the text of a page: the header, the footer and the boxes
/// all of it is in. TeX makes them when the page is full. It is reading some
/// line by then, often of a paragraph that is on the next page, and records
/// them as if they were typeset from that one.
struct Frame {
    /// The tag and the number of that line.
    source: (c_int, c_int),
    /// The box of the whole page, and the one in it with the text.
    root: *mut ffi::Node,
    body: *mut ffi::Node,
}

impl Frame {
    /// That of a page (1-based), if it is made as LaTeX and plain TeX do.
    ///
    /// # Safety
    /// `scanner` is a scanner, and outlives this.
    unsafe fn of(scanner: *mut ffi::Scanner, page: c_int) -> Option<Frame> {
        unsafe {
            let boxes = |first: *mut ffi::Node| {
                let next = |n: &*mut ffi::Node| Some(ffi::synctex_node_sibling(*n));
                std::iter::successors(Some(first), next)
                    .take_while(|n| !n.is_null())
                    .filter(|n| is_box(ffi::synctex_node_type(*n)) && box_rect(*n).has_area())
                    .collect::<Vec<_>>()
            };
            let root = *boxes(ffi::synctex_sheet_content(scanner, page)).first()?;
            let source = line_of(root);
            // The innermost box with all of the page in it holds the text
            // beside the header and the footer.
            let mut whole = root;
            loop {
                let parts = boxes(ffi::synctex_node_child(whole));
                let height = |n: &*mut ffi::Node| box_rect(*n).h;
                let body = parts
                    .iter()
                    .copied()
                    .max_by(|a, b| height(a).total_cmp(&height(b)))?;
                if line_of(body) != source || height(&body) < 0.5 * height(&whole) {
                    return None;
                }
                if parts.len() > 1 {
                    return Some(Frame { source, root, body });
                }
                whole = body;
            }
        }
    }

    /// Whether `node`, a result with the box `rect` for the line `source`, is
    /// a part of the frame and nothing in the text.
    unsafe fn has(&self, node: *mut ffi::Node, rect: &SyncRect, source: (c_int, c_int)) -> bool {
        unsafe {
            let node = resolve(node);
            if source == self.source {
                // All rules of a page are recorded for that line, with LuaTeX
                // places in all of its text as well. And neither a
                // column nor a box without a size is a line.
                let t = ffi::synctex_node_type(node);
                let is_large = rect.h > 0.5 * box_rect(self.body).h;
                if t == ffi::RULE || t == ffi::BOUNDARY || is_large || !rect.has_area() {
                    return true;
                }
            }
            let up = |n: &*mut ffi::Node| Some(ffi::synctex_node_parent(*n));
            std::iter::successors(Some(node), up)
                .take_while(|n| !n.is_null())
                .find(|n| *n == self.body || *n == self.root)
                .is_some_and(|n| n == self.root)
        }
    }
}

/// One result of a display query.
struct Hit {
    /// The source the result is for: the parser can answer with a nearby
    /// line if the asked one has no record.
    tag: c_int,
    line: c_int,
    page: c_int,
    /// The box as SyncTeX recorded it.
    rect: SyncRect,
    /// Where the box is shown on the page: `rect`, unless graphicx turned
    /// the box it is in or boxes in it.
    shown: SyncRect,
    /// Whether turned boxes are among those in `shown`.
    holds_turned: bool,
    /// Whether the box is known not to be in a header or a footer.
    is_in_text: bool,
    baseline: f32,
}

impl Synctex {
    /// Reads and parses a SyncTeX file, compressed or not.
    pub fn load(path: &Path) -> Result<Synctex, String> {
        let raw = std::fs::read(path).map_err(|e| e.to_string())?;
        let data = if raw.starts_with(GZIP_MAGIC) {
            gunzip(&raw, MAX_SYNCTEX).map_err(|e| format!("could not decompress it: {e}"))?
        } else {
            raw
        };
        let mut sync = Synctex::parse(data, path.parent().unwrap_or(Path::new("")))?;
        let mut names: Vec<&mut String> = sync.inputs.iter_mut().map(|i| &mut i.name).collect();
        names::restore(&mut names, path);
        sync.local = sync.is_local();
        Ok(sync)
    }

    /// Whether the main file is where it was compiled.
    fn is_local(&self) -> bool {
        Path::new(&self.resolve(&self.inputs[0].name)).exists()
    }

    /// Parses the contents of a SyncTeX file.
    pub fn parse(data: Vec<u8>, dir: &Path) -> Result<Synctex, String> {
        STAGED.with(|s| *s.borrow_mut() = Some(data));
        // The parser derives the SyncTeX file name from this name and opens
        // it with gzopen, which serves the staged data whatever the name.
        let scanner = unsafe {
            ffi::synctex_scanner_new_with_output_file(c"texpeek.pdf".as_ptr(), ptr::null(), 1)
        };
        STAGED.with(|s| s.borrow_mut().take());
        let scanner = NonNull::new(scanner).ok_or("it is not a SyncTeX file")?;
        let mut sync = Synctex {
            scanner,
            dir: dir.to_path_buf(),
            inputs: Vec::new(),
            local: false,
        };
        unsafe {
            let mut node = ffi::synctex_scanner_input(sync.scanner.as_ptr());
            while !node.is_null() {
                let tag = ffi::synctex_node_tag(node);
                let name = ffi::synctex_scanner_get_name(sync.scanner.as_ptr(), tag);
                if !name.is_null() {
                    let name = decode_name(CStr::from_ptr(name));
                    sync.inputs.push(Input { tag, name });
                }
                node = ffi::synctex_node_sibling(node);
            }
        }
        sync.inputs.sort_by_key(|input| input.tag);
        if sync.inputs.is_empty() {
            return Err("it is not a SyncTeX file".into());
        }
        sync.local = sync.is_local();
        Ok(sync)
    }

    /// The tags under which SyncTeX knows `file`, lowest first (a file
    /// read several times has several): the source whose path has the
    /// longest common ending with it, at least the file name. That finds
    /// sources recorded with relative paths, or on another system (WSL,
    /// Docker). Of sources with endings as long, the one whose path from
    /// the main file's folder `file` ends with wins: `intro.tex` rather than
    /// `appendix/intro.tex` for `intro.tex` in some other folder. A source
    /// that is known to be `file` here goes before all others, and one that
    /// only seems to be `file` before the rest. For one known to be another
    /// file, and when the document was built here, the file name alone is not
    /// enough, and nothing is if both are so and `file` is in the folder of the
    /// main file or below it. If none is known to be `file`, there is none if it
    /// can be one in a folder whose name TeX had no letters for.
    fn input_tags(&self, file: &Path) -> Vec<c_int> {
        let want = path_parts(&file.to_string_lossy());
        let ends_with = |have: &[String]| {
            want.iter()
                .rev()
                .zip(have.iter().rev())
                .take_while(|(a, b)| a == b)
                .count()
        };
        // Where the main file was: names are most likely relative to it.
        let mut root = path_parts(&self.inputs[0].name);
        root.pop();
        let mut scored: Vec<_> = self
            .inputs
            .iter()
            .filter_map(|input| {
                let full = path_parts(&self.resolve(&input.name));
                let common = ends_with(&full);
                let mut rel = path_parts(&input.name);
                if rel.starts_with(&root) {
                    rel.drain(..root.len());
                }
                let rel_matches = ends_with(&rel) == rel.len();
                let enough = common == full.len() || rel_matches;
                let score = (common, rel_matches, -input.tag);
                (common > 0 && (enough || !self.local)).then_some((score, enough, input, full))
            })
            .collect();
        scored.sort_by_key(|(score, ..)| Reverse(*score));
        let asked = std::fs::canonicalize(file).ok();
        let mut home = path_parts(&self.resolve(&self.inputs[0].name));
        home.pop();
        let is_in_project = self.local && want.starts_with(&home);
        let mut best = (0, None);
        for ((common, ..), enough, input, full) in &scored {
            let (here, known) = self.local_file(&self.clean(&input.name));
            let is_it = path_parts(&here.to_string_lossy()) == want
                || asked.is_some() && std::fs::canonicalize(&here).ok() == asked;
            let rank = match (is_it, known) {
                (true, true) => 3,
                (true, false) => 2,
                (false, true) => u8::from(*enough && !is_in_project),
                (false, false) => 1,
            };
            if rank > best.0 {
                best = (rank, Some((*common, full)));
            }
            if rank == 3 {
                break;
            }
        }
        let (rank, Some((common, best))) = best else {
            return Vec::new();
        };
        let unclear = self.inputs.iter().any(|input| {
            let parts = path_parts(&input.name);
            let rel = parts.strip_prefix(&root[..]).unwrap_or(&parts);
            let mut pairs = want.iter().rev().zip(rel.iter().rev());
            (common + 1..=want.len()).contains(&rel.len())
                && pairs.all(|(f, w)| names::is_written_as(f, w))
        });
        if unclear && rank < 3 {
            return Vec::new();
        }
        scored
            .iter()
            .filter(|(.., full)| full == best)
            .map(|(_, _, input, _)| input.tag)
            .collect()
    }

    /// A recorded name as a path: relative ones are taken to be relative to
    /// the SyncTeX file.
    fn resolve(&self, name: &str) -> String {
        if is_full_path(name) {
            name.to_owned()
        } else {
            self.dir.join(name).to_string_lossy().into_owned()
        }
    }

    /// The boxes typeset from a line, on all pages, or from one near it if
    /// there are none: the parser looks for that one in the order used here.
    /// Boxes of the pages themselves are left out if there are others.
    fn display_query(&mut self, tag: c_int, line: c_int) -> Vec<Hit> {
        const MAX_DISTANCE: c_int = 10;
        let (hits, of_pages, is_page_end) = self.boxes_of(tag, line);
        if !hits.is_empty() {
            return hits;
        }
        if is_page_end {
            // Mostly the empty line after a paragraph.
            for l in (1..=MAX_DISTANCE).flat_map(|d| [line.saturating_add(d), line - d]) {
                let near = if l > 0 {
                    self.boxes_of(tag, l).0
                } else {
                    continue;
                };
                if near.iter().any(|h| (h.tag, h.line) == (tag, l)) {
                    return near;
                }
            }
        }
        of_pages
    }

    /// The boxes the parser finds for a line: those in the text of a page,
    /// and those around it. And whether the latter are there only because a
    /// page was full at that line.
    fn boxes_of(&mut self, tag: c_int, line: c_int) -> (Vec<Hit>, Vec<Hit>, bool) {
        let s = self.scanner.as_ptr();
        let mut hits = Vec::new();
        let mut of_pages = Vec::new();
        let mut is_page_end = true;
        let mut frames: HashMap<c_int, Option<Frame>> = HashMap::new();
        let mut geometry = Geometry::default();
        unsafe {
            if ffi::synctex_display_query_tag(s, tag, line, 0, 0) <= 0 {
                return (hits, of_pages, false);
            }
            loop {
                let node = ffi::synctex_scanner_next_result(s);
                if node.is_null() {
                    break;
                }
                let v = ffi::synctex_node_box_visible_v(node);
                let height = ffi::synctex_node_box_visible_height(node);
                let rect = SyncRect {
                    x: ffi::synctex_node_box_visible_h(node),
                    y: v - height,
                    w: ffi::synctex_node_box_visible_width(node),
                    h: height + ffi::synctex_node_box_visible_depth(node),
                };
                let m = geometry.measured_box(node);
                let (shown, holds_turned) = geometry.shown_rect(m);
                let page = ffi::synctex_node_page(node);
                let source = line_of(node);
                let frame = frames.entry(page).or_insert_with(|| Frame::of(s, page));
                let is_of_page = frame.as_ref().is_some_and(|f| f.has(node, &rect, source));
                is_page_end &= frame.as_ref().is_some_and(|f| f.source == source);
                let hits = if is_of_page { &mut of_pages } else { &mut hits };
                hits.push(Hit {
                    tag: source.0,
                    line: source.1,
                    page,
                    rect,
                    shown,
                    holds_turned,
                    is_in_text: frame.is_some() && !is_of_page,
                    baseline: ffi::synctex_node_visible_v(node),
                });
            }
        }
        (hits, of_pages, is_page_end)
    }

    /// The (tag, line, column) of the source at a point of a page (1-based).
    fn edit_tag_line(&mut self, page: c_int, x: f32, y: f32) -> Option<(c_int, c_int, c_int)> {
        let mut geometry = Geometry::default();
        if let Some(found) = self.turned_source(&mut geometry, page, x, y) {
            return Some(found);
        }
        let s = self.scanner.as_ptr();
        unsafe {
            let node = self.recorded_node(page, x, y)?;
            // Something turned was recorded under the point, before its
            // turn: what is shown there is upright.
            if !geometry.around(resolve(node)).0.is_empty() {
                let root = ffi::synctex_sheet_content(s, page);
                return Self::source_in(&mut geometry, root, &Turns::default(), x, y);
            }
            Some(source_of(node))
        }
    }

    /// The source of the point (`x`, `y`) of page `page` (1-based) as
    /// SyncTeX records it, before graphicx turned anything: SyncTeX's own
    /// search.
    fn recorded_tag_line(&mut self, page: c_int, x: f32, y: f32) -> Option<(c_int, c_int, c_int)> {
        unsafe { self.recorded_node(page, x, y).map(|n| source_of(n)) }
    }

    /// The node SyncTeX's own search finds at a point as recorded, or the
    /// nearest one in the line if that one says nothing: LuaTeX records many
    /// places in the text of a page for the line it was reading when the page
    /// was full, and kerns for files that there are not.
    unsafe fn recorded_node(&mut self, page: c_int, x: f32, y: f32) -> Option<*mut ffi::Node> {
        let s = self.scanner.as_ptr();
        unsafe {
            if ffi::synctex_edit_query(s, page, x, y) <= 0 {
                return None;
            }
            let node = ffi::synctex_scanner_next_result(s);
            if node.is_null() {
                return None;
            }
            let target = resolve(node);
            let line_box = ffi::synctex_node_parent(target);
            let is_known = |n| {
                let (tag, line) = line_of(n);
                line > 0 && self.input(tag).is_some()
            };
            let is_mark = |n| matches!(ffi::synctex_node_type(n), ffi::BOUNDARY | ffi::RULE);
            if line_box.is_null() || (is_known(target) && !is_mark(target)) {
                return Some(node);
            }
            let full_at = Frame::of(s, page).map(|f| f.source);
            let counts = |n| is_known(n) && !(is_mark(n) && full_at == Some(line_of(n)));
            if counts(target) {
                return Some(node);
            }
            // A box used again is recorded where it was used first.
            let moved = ffi::synctex_node_visible_h(node) - ffi::synctex_node_visible_h(target);
            Some(nearest_in(line_box, x - moved, counts))
        }
    }

    /// The source of a point shown inside a box that graphicx turned. SyncTeX
    /// knows the contents of such a box only where they were before the
    /// turn, so its own search finds whatever was recorded there instead.
    /// `None` if the point is in no turned box.
    fn turned_source(
        &mut self,
        geometry: &mut Geometry,
        page: c_int,
        x: f32,
        y: f32,
    ) -> Option<(c_int, c_int, c_int)> {
        // Enough for any page.
        const MAX_NODES: usize = 200_000;
        const TOL: f32 = 1.0;
        unsafe {
            let root = ffi::synctex_sheet_content(self.scanner.as_ptr(), page);
            // The innermost turned box shown around the point, with its
            // turns and the area it is shown in.
            let mut found: Option<(*mut ffi::Node, Turns, f32)> = None;
            let mut stack = vec![(root, Turns::default())];
            let mut seen = 0;
            while let Some((first, turns)) = stack.pop() {
                let mut c = first;
                while !c.is_null() && seen < MAX_NODES {
                    seen += 1;
                    if is_box(ffi::synctex_node_target_type(c)) {
                        let inner = geometry.within(&turns, c);
                        if inner.0.len() > turns.0.len() {
                            let own = box_rect(c);
                            let recorded = if own.has_area() {
                                Some(own)
                            } else {
                                Geometry::content(c)
                            };
                            if let Some(shown) = recorded.map(|r| inner.apply(r)) {
                                let point = SyncRect {
                                    x,
                                    y,
                                    w: 0.0,
                                    h: 0.0,
                                };
                                let better = found.as_ref().is_none_or(|(_, t, area)| {
                                    inner.0.len() > t.0.len()
                                        || (inner.0.len() == t.0.len() && shown.area() < *area)
                                });
                                if shown.contains(&point, TOL) && better {
                                    found = Some((c, inner.clone(), shown.area()));
                                }
                            }
                        }
                        stack.push((ffi::synctex_node_child(c), inner));
                    }
                    c = ffi::synctex_node_sibling(c);
                }
            }
            let (turned, turns, _) = found?;
            // The point as recorded, before the turns.
            let (px, py) = turns
                .0
                .iter()
                .rev()
                .fold((x, y), |(x, y), (t, _)| t.unapply(x, y));
            Self::source_in(geometry, turned, &turns, px, py)
        }
    }

    /// The source of the point (`x`, `y`) of box `b`, as recorded: the line
    /// of the smallest horizontal box in `b` around the point (or else the
    /// nearest one), refined to the node in it nearest to the point. Boxes
    /// turned within `b` are left out: their coordinates are their own.
    unsafe fn source_in(
        geometry: &mut Geometry,
        b: *mut ffi::Node,
        turns: &Turns,
        x: f32,
        y: f32,
    ) -> Option<(c_int, c_int, c_int)> {
        const MAX_NODES: usize = 200_000;
        let distance = |r: &SyncRect| {
            let dx = (r.x - x).max(x - (r.x + r.w)).max(0.0);
            let dy = (r.y - y).max(y - (r.y + r.h)).max(0.0);
            dx.hypot(dy)
        };
        unsafe {
            // (distance, area, line box)
            let mut best: Option<(f32, f32, *mut ffi::Node)> = None;
            let mut stack = vec![b];
            let mut seen = 0;
            while let Some(n) = stack.pop() {
                seen += 1;
                if seen > MAX_NODES {
                    break;
                }
                if n != b && geometry.within(turns, n).0.len() > turns.0.len() {
                    continue;
                }
                let r = box_rect(n);
                let has_line = ffi::synctex_node_tag(n) > 0 && ffi::synctex_node_line(n) > 0;
                if is_hbox(ffi::synctex_node_target_type(n)) && has_line && r.has_area() {
                    let key = (distance(&r), r.area());
                    if best.is_none_or(|(d, a, _)| key < (d, a)) {
                        best = Some((key.0, key.1, n));
                    }
                }
                let mut c = ffi::synctex_node_child(n);
                while !c.is_null() {
                    if is_box(ffi::synctex_node_target_type(c)) {
                        stack.push(c);
                    }
                    c = ffi::synctex_node_sibling(c);
                }
            }
            let (_, _, line_box) = best?;
            let has_line = |n| {
                let (tag, line) = line_of(n);
                tag > 0 && line > 0
            };
            Some(source_of(nearest_in(line_box, x, has_line)))
        }
    }

    /// The line SyncTeX's own search finds, for tests.
    #[cfg(test)]
    fn raw_edit_line(&mut self, page: usize, x: f32, y: f32) -> Option<c_int> {
        let page = c_int::try_from(page + 1).ok()?;
        self.recorded_tag_line(page, x, y).map(|(_, line, _)| line)
    }

    fn input(&self, tag: c_int) -> Option<&Input> {
        self.inputs.iter().find(|input| input.tag == tag)
    }

    /// Where line `line` (1-based) of `file` was typeset.
    ///
    /// When the line was typeset on several pages (a running header can
    /// also come from it, or a glue node at the edge of a paragraph can
    /// point to the next one), the page is chosen as SumatraPDF does.
    pub fn forward(&mut self, file: &Path, line: u32) -> Result<Forward, String> {
        let file_name = file.file_name().map_or_else(
            || file.display().to_string(),
            |n| n.to_string_lossy().into(),
        );
        let tags = self.input_tags(file);
        if tags.is_empty() {
            // As the source names it, most likely.
            let recorded = self
                .inputs
                .iter()
                .filter_map(|i| i.name.rsplit("/./").next());
            let mut unclear = recorded.filter(|n| n.contains('?'));
            let last = |n: &str| n.rsplit('/').next().unwrap_or_default().to_owned();
            return Err(
                match unclear.find(|n| names::is_written_as(&file_name, &last(n))) {
                    Some(n) => {
                        format!("TeX recorded {file_name} as {n}, which could be another file")
                    }
                    None => format!("{file_name} is not part of this document"),
                },
            );
        }
        let line = c_int::try_from(line.max(1)).unwrap_or(c_int::MAX);
        // A file read several times: the first reading that has the line
        // itself, or else the first one with a line near it.
        let mut hits = Vec::new();
        for tag in tags {
            let found = self.display_query(tag, line);
            if found.iter().any(|h| h.line == line) {
                hits = found;
                break;
            }
            if hits.is_empty() {
                hits = found;
            }
        }
        let Some(first) = hits.first() else {
            return Err(format!("nothing on line {line} of {file_name} was typeset"));
        };
        let (tag, mapped_line, first_page) = (first.tag, first.line, first.page);
        let page = if hits.iter().any(|h| h.page != first_page) {
            self.select_page(&hits, tag, mapped_line)
        } else {
            first_page
        };
        if page < 1 {
            return Err(format!("nothing on line {line} of {file_name} was typeset"));
        }
        let hits: Vec<&Hit> = hits.iter().filter(|h| h.page == page).collect();
        // A box that holds turned boxes holds more than the line: graphicx
        // makes the line around a turned box as big as the turned box. Leave
        // it out when the line's other boxes show it much better.
        let others = hits
            .iter()
            .filter(|h| !h.holds_turned && h.shown.has_area())
            .map(|h| h.shown)
            .reduce(|a, b| a.union(&b));
        Ok(Forward {
            page: (page - 1) as usize,
            rects: hits
                .iter()
                .filter(|h| {
                    !h.holds_turned || others.is_none_or(|o| h.shown.area() <= 4.0 * o.area())
                })
                .map(|h| h.shown)
                .collect(),
        })
    }

    /// Picks the page of a line typeset on several pages: the page where the
    /// middle of the line's box leads back to the line, if only one does.
    fn select_page(&mut self, hits: &[Hit], tag: c_int, line: c_int) -> c_int {
        let mut matches: Vec<c_int> = Vec::new();
        for hit in hits {
            if hit.rect.is_empty() || matches.contains(&hit.page) {
                continue;
            }
            // Where SyncTeX recorded the box (before any turn, as the
            // point asked here is), or else what is shown there: an upright
            // line can be shown where a turned box was recorded.
            let x = hit.rect.x + hit.rect.w / 2.0;
            let leads_back = |found: Option<(c_int, c_int, c_int)>| {
                found.is_some_and(|(t, l, _)| (t, l) == (tag, line))
            };
            if leads_back(self.recorded_tag_line(hit.page, x, hit.baseline))
                || leads_back(self.edit_tag_line(hit.page, x, hit.baseline))
            {
                matches.push(hit.page);
            }
        }
        if matches.len() == 1 {
            return matches[0];
        }
        // A running header can also lead back to the line. Prefer the page
        // shared by the nearest typeset lines on both sides.
        if matches.len() > 1 && !hits.iter().all(|h| h.is_in_text) {
            let before = self.nearby_page(tag, line, -1);
            if matches.contains(&before) && before == self.nearby_page(tag, line, 1) {
                return before;
            }
        }
        hits[0].page
    }

    /// The page of the nearest typeset line before (`step` -1) or after
    /// (`step` 1) `line`, within a few lines; 0 if none, or if that line is on
    /// several pages itself.
    fn nearby_page(&mut self, tag: c_int, mut line: c_int, step: c_int) -> c_int {
        const MAX_DISTANCE: usize = 5;
        for _ in 0..MAX_DISTANCE {
            if (step < 0 && line <= 1) || (step > 0 && line == c_int::MAX) {
                break;
            }
            line += step;
            let mut page = 0;
            for hit in self.display_query(tag, line) {
                // The parser can answer with another line, even on the
                // other side.
                if hit.tag != tag || hit.line != line {
                    continue;
                }
                if page != 0 && hit.page != page {
                    return 0;
                }
                page = hit.page;
            }
            if page != 0 {
                return page;
            }
        }
        0
    }

    /// The source of the point (`x`, `y`) of page `page` (0-based), in the
    /// coordinates of [`SyncRect`].
    pub fn inverse(&mut self, page: usize, x: f32, y: f32) -> Option<Source> {
        let page = c_int::try_from(page + 1).ok()?;
        let (tag, line, column) = self.edit_tag_line(page, x, y)?;
        let name = self.clean(&self.input(tag)?.name);
        Some(Source {
            file: self.local_file(&name).0,
            line: u32::try_from(line).ok().filter(|&l| l > 0)?,
            column: u32::try_from(column).ok(),
        })
    }

    /// A recorded name without the quotes old TeX engines put around it, and
    /// with the spaces MiKTeX writes `*` for.
    fn clean(&self, name: &str) -> String {
        let name = name.replace('"', "");
        if name.contains('*') {
            let spaced = name.replace('*', " ");
            if cfg!(windows) || Path::new(&self.resolve(&spaced)).exists() {
                return spaced;
            }
        }
        name
    }

    /// The file a recorded name stands for here: the name itself, taken to
    /// be relative to the SyncTeX file if it is not a full path. If there is
    /// no such file, as when the document was compiled elsewhere (in WSL, in
    /// Docker, on another machine) or the PDF went to a folder of its own
    /// (LaTeX Workshop's `outDir`), the main file says where the document is
    /// here: a source is where its name says as seen from there, or it is
    /// gone. Only one of a folder that Docker can have been told to show there
    /// is looked for elsewhere, by the longest end of its name, with its
    /// folder at least, that names a file in the folder of the SyncTeX file or
    /// one above it. So is each source if there is no main file here; one that
    /// was next to the main file then needs no folder.
    ///
    /// For a document compiled here, its sources are where the names say, or
    /// were moved with the PDF. One that is gone was renamed or deleted, and
    /// a file of the same name in the folder the document was compiled in,
    /// or in one above that, belongs to another document.
    ///
    /// Also whether that is known: the file is where the name says, and not
    /// only one with the same end of the name.
    fn local_file(&self, name: &str) -> (PathBuf, bool) {
        let path = Path::new(name);
        let direct = if path.is_absolute() {
            normalize(path)
        } else {
            normalize(&self.dir.join(path))
        };
        if direct.is_file() {
            return (direct, true);
        }
        let parts = name_parts(name);
        let main = self.clean(&self.inputs[0].name);
        let mut bases: Vec<&Path> = self.dir.ancestors().take(SOURCE_LEVELS).collect();
        if path.is_absolute() && self.compiled_here(&main, &direct) {
            // As the system knows them: names can differ in case, or go by
            // way of links.
            let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_owned());
            let main = normalize(Path::new(&main));
            let folder = main.parent().unwrap_or(&main);
            let (here, compiled) = (real(&self.dir), real(folder));
            // The first that has the folder in it, and all above that one.
            let above = bases
                .iter()
                .position(|base| compiled.starts_with(real(base)) || folder.starts_with(base));
            bases.truncate(above.unwrap_or(bases.len()));
            // But if the main file is now next to the PDF, and not there any
            // more, the project was moved, to a folder above.
            let moved = || main.file_name().is_some_and(|f| self.dir.join(f).is_file());
            if bases.is_empty() && here != compiled && !main.is_file() && moved() {
                bases.push(&self.dir);
            }
        }
        let under =
            |base: &Path, end: &[String]| normalize(&base.join(end.iter().collect::<PathBuf>()));
        let mut ends = 0..parts.len();
        // A full name and a relative one do not tell where one is from the
        // other.
        if is_full_path(name) == is_full_path(&main) {
            // The folder the main file was compiled in, as recorded, and
            // where that is here. The nearest folder goes first: one beside
            // this one, named like the one it was compiled in, has another
            // copy.
            let main = name_parts(&main);
            let root = bases.iter().find_map(|base| {
                let skip = (0..main.len()).find(|&skip| under(base, &main[skip..]).is_file())?;
                Some((skip, *base))
            });
            let folders = root.map_or(main.len().saturating_sub(1), |(skip, _)| skip);
            let both = main[..folders].iter().zip(&parts);
            let common = both.take_while(|(a, b)| a == b).count();
            ends = 0..(common + 1).max(parts.len().saturating_sub(1));
            if let Some((_, here)) = root {
                // One above the folder of the main file is as far above it
                // here.
                let up = folders - common;
                if let Some(above) = here.ancestors().nth(up) {
                    let place = under(above, &parts[common..]);
                    if place.is_file() {
                        return (place, true);
                    }
                    // Gone, unless Docker was told to show a folder from
                    // elsewhere there. It leaves an empty one in its place,
                    // but no trace of one in the top folder, `/shared`.
                    let folder = place.parent().unwrap_or(&place);
                    let is_gone = match folder.read_dir() {
                        Ok(mut files) => files.next().is_some(),
                        Err(_) => (common > 0 || up == 0) && folder.symlink_metadata().is_err(),
                    };
                    if is_gone {
                        return (direct, false);
                    }
                }
                ends = common..parts.len().saturating_sub(1);
            }
        }
        let named = ends
            .flat_map(|skip| bases.iter().map(move |base| (skip, *base)))
            .map(|(skip, base)| under(base, &parts[skip..]))
            .find(|candidate| candidate.is_file());
        (named.unwrap_or(direct), false)
    }

    /// Whether the document was compiled on this computer, in folders that
    /// are still there: `file`, one of its sources, is recorded in a folder
    /// that exists, or below that of the file `main`, which does.
    fn compiled_here(&self, main: &str, file: &Path) -> bool {
        // The top folder exists everywhere, and says nothing.
        let exists = |dir: &Path| dir.parent().is_some() && dir.is_dir();
        if file.parent().is_some_and(exists) {
            return true;
        }
        let main = Path::new(main);
        main.is_absolute()
            && normalize(main)
                .parent()
                .is_some_and(|dir| exists(dir) && file.starts_with(dir))
    }
}

/// How many folders, from that of the SyncTeX file up, sources compiled
/// elsewhere are looked for in: the PDF may be in a folder of its own, such
/// as `build`, or one in that.
const SOURCE_LEVELS: usize = 3;

/// The parts of a recorded name, with `/` or `\` between them: `.` and
/// drive letters dropped, `..` applied where it can be.
fn name_parts(name: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => {}
            _ if part.ends_with(':') => {}
            ".." if parts.last().is_some_and(|p| p != "..") => {
                parts.pop();
            }
            // Above the folder it was compiled in, for a relative name.
            ".." if !is_full_path(name) => parts.push(part.to_owned()),
            ".." => {}
            _ => parts.push(part.to_owned()),
        }
    }
    parts
}

/// A source name as text. pdfTeX and XeTeX on Windows can write names in
/// the ANSI code page rather than in UTF-8.
fn decode_name(raw: &CStr) -> String {
    match raw.to_str() {
        Ok(name) => name.to_owned(),
        Err(_) => crate::platform::from_ansi(raw.to_bytes())
            .unwrap_or_else(|| raw.to_string_lossy().into_owned()),
    }
}

/// Whether a recorded name is a full path, on any system.
fn is_full_path(name: &str) -> bool {
    let name = name.trim_start_matches('"').as_bytes();
    matches!(name.first(), Some(b'/' | b'\\'))
        || (name.len() > 1 && name[0].is_ascii_alphabetic() && name[1] == b':')
}

/// The components of a path written with `/` or `\`, for comparing paths
/// from different systems: `.` dropped, `..` applied, quotes removed (old TeX
/// engines quoted names with spaces), `*` taken for a space (MiKTeX writes
/// one for each) and case ignored.
fn path_parts(path: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for part in path.split(['/', '\\']) {
        let part = part.replace('"', "").replace('*', " ");
        match part.as_str() {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part.to_lowercase()),
        }
    }
    parts
}

/// `path` without `.` components, and with `..` applied where possible.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// The search thread.

/// A question for the search thread.
pub enum Query {
    /// Where was line `line` of `tex` typeset in `pdf`?
    Forward {
        pdf: PathBuf,
        tex: PathBuf,
        line: u32,
    },
    /// Which source line produced point (`x`, `y`) of page `page` of `pdf`?
    Inverse {
        pdf: PathBuf,
        page: usize,
        x: f32,
        y: f32,
    },
}

/// An answer from the search thread.
pub enum Answer {
    Forward {
        pdf: PathBuf,
        result: Result<Forward, String>,
    },
    /// `None` if the PDF has no SyncTeX file.
    Inverse {
        pdf: PathBuf,
        result: Result<Option<Source>, String>,
    },
}

/// The search thread's end of the conversation.
pub struct Searcher {
    tx: Sender<Query>,
    rx: Receiver<Answer>,
}

impl Searcher {
    /// Starts the search thread. `wake` is called after each answer.
    pub fn spawn(wake: impl Fn() + Send + 'static) -> Searcher {
        let (tx, queries) = mpsc::channel::<Query>();
        let (answers, rx) = mpsc::channel();
        thread::Builder::new()
            .name("texpeek-synctex".into())
            .spawn(move || {
                let mut cache = Cache::default();
                for query in queries {
                    let answer = cache.answer(query);
                    if answers.send(answer).is_err() {
                        return;
                    }
                    wake();
                }
            })
            .expect("failed to start the SyncTeX thread");
        Searcher { tx, rx }
    }

    pub fn send(&self, query: Query) {
        let _ = self.tx.send(query);
    }

    pub fn try_recv(&self) -> Option<Answer> {
        self.rx.try_recv().ok()
    }
}

/// The last SyncTeX file read, kept until it changes.
#[derive(Default)]
struct Cache {
    loaded: Option<(PathBuf, Option<SystemTime>, u64, Synctex)>,
}

impl Cache {
    fn answer(&mut self, query: Query) -> Answer {
        match query {
            Query::Forward { pdf, tex, line } => {
                let result = self.get(&pdf).and_then(|s| s.forward(&tex, line));
                Answer::Forward { pdf, result }
            }
            Query::Inverse { pdf, .. } if file_for(&pdf).is_none() => {
                let result = Ok(None);
                Answer::Inverse { pdf, result }
            }
            Query::Inverse { pdf, page, x, y } => {
                let result = self.get(&pdf).and_then(|s| {
                    let source = s.inverse(page, x, y);
                    source.ok_or_else(|| "no source for that place".to_string())
                });
                let result = result.map(Some);
                Answer::Inverse { pdf, result }
            }
        }
    }

    /// The parsed SyncTeX file of `pdf`, read again if it has changed.
    fn get(&mut self, pdf: &Path) -> Result<&mut Synctex, String> {
        let pdf_name = pdf
            .file_name()
            .map_or_else(|| pdf.display().to_string(), |n| n.to_string_lossy().into());
        let path = file_for(pdf)
            .ok_or_else(|| format!("no SyncTeX file for {pdf_name}; compile with -synctex=1"))?;
        let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
        let (modified, len) = (meta.modified().ok(), meta.len());
        let fresh =
            matches!(&self.loaded, Some((p, m, l, _)) if *p == path && *m == modified && *l == len);
        if !fresh {
            self.loaded = None;
            let sync = Synctex::load(&path).map_err(|e| {
                format!(
                    "could not read {}: {e}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                )
            })?;
            self.loaded = Some((path, modified, len, sync));
        }
        Ok(&mut self.loaded.as_mut().expect("just loaded").3)
    }
}

// ---------------------------------------------------------------------------
// The gz* functions the SyncTeX parser reads its file with (see csrc/zlib.h).

thread_local! {
    /// The decompressed file for the next gzopen on this thread.
    static STAGED: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

type GzFile = Cursor<Vec<u8>>;

#[unsafe(no_mangle)]
extern "C" fn texpeek_gzopen(_path: *const c_char, _mode: *const c_char) -> *mut c_void {
    match STAGED.with(|s| s.borrow_mut().take()) {
        Some(data) => Box::into_raw(Box::new(GzFile::new(data))).cast(),
        None => ptr::null_mut(),
    }
}

/// # Safety
/// `file` comes from `texpeek_gzopen` and `buf` has room for `len` bytes.
#[unsafe(no_mangle)]
unsafe extern "C" fn texpeek_gzread(file: *mut c_void, buf: *mut c_void, len: c_uint) -> c_int {
    if file.is_null() || buf.is_null() {
        return -1;
    }
    let file = unsafe { &mut *file.cast::<GzFile>() };
    let len = (len as usize).min(c_int::MAX as usize);
    let buf = unsafe { std::slice::from_raw_parts_mut(buf.cast::<u8>(), len) };
    match file.read(buf) {
        Ok(n) => n as c_int,
        Err(_) => -1,
    }
}

/// # Safety
/// `file` comes from `texpeek_gzopen` and is not used afterwards.
#[unsafe(no_mangle)]
unsafe extern "C" fn texpeek_gzclose(file: *mut c_void) -> c_int {
    if !file.is_null() {
        drop(unsafe { Box::from_raw(file.cast::<GzFile>()) });
    }
    0
}

/// # Safety
/// `errnum` is null or points to an int.
#[unsafe(no_mangle)]
unsafe extern "C" fn texpeek_gzerror(_file: *mut c_void, errnum: *mut c_int) -> *const c_char {
    if !errnum.is_null() {
        unsafe { *errnum = 0 };
    }
    c"".as_ptr()
}

/// # Safety
/// `file` comes from `texpeek_gzopen`.
#[unsafe(no_mangle)]
unsafe extern "C" fn texpeek_gzseek(file: *mut c_void, offset: c_long, whence: c_int) -> c_long {
    if file.is_null() {
        return -1;
    }
    let file = unsafe { &mut *file.cast::<GzFile>() };
    let pos = match whence {
        0 if offset >= 0 => SeekFrom::Start(offset as u64),
        // c_long is 32 bits on Windows.
        #[allow(clippy::useless_conversion)]
        1 => SeekFrom::Current(i64::from(offset)),
        _ => return -1,
    };
    match file.seek(pos) {
        Ok(p) => c_long::try_from(p).unwrap_or(-1),
        Err(_) => -1,
    }
}

/// # Safety
/// `file` comes from `texpeek_gzopen`.
#[unsafe(no_mangle)]
unsafe extern "C" fn texpeek_gztell(file: *mut c_void) -> c_long {
    if file.is_null() {
        return -1;
    }
    let file = unsafe { &*file.cast::<GzFile>() };
    c_long::try_from(file.position()).unwrap_or(-1)
}

/// The parser only writes when asked to update a file, which texpeek never
/// does.
#[unsafe(no_mangle)]
extern "C" fn texpeek_gzwrite(_file: *mut c_void, _buf: *const c_void, _len: c_uint) -> c_int {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name)
    }

    #[test]
    fn path_parts_compare_paths_from_any_system() {
        assert_eq!(
            path_parts("/home/u/doc/./main.tex"),
            ["home", "u", "doc", "main.tex"]
        );
        assert_eq!(
            path_parts(r"C:\Users\Me\Doc\Main.tex"),
            ["c:", "users", "me", "doc", "main.tex"]
        );
        assert_eq!(path_parts("./parts/../intro.tex"), ["intro.tex"]);
        assert_eq!(path_parts("\"my file\".tex"), ["my file.tex"]);
    }

    #[test]
    fn transforms_map_tex_points_onto_the_displayed_page() {
        // An A4 page whose crop box starts 36 pt in from each edge: MuPDF's
        // page space starts at the crop box's top left corner.
        let media = [0.0, 0.0, 595.0, 842.0];
        let crop = [36.0, 36.0, 559.0, 806.0];
        let ctm = [1.0, 0.0, 0.0, -1.0, -crop[0], crop[3]];
        let t = PageTransform::for_pdf_page(media, ctm, (0.0, 0.0));
        // TeX's (100, 100) is 100 pt from the media box's top left corner.
        let (x, y) = t.apply(100.0, 100.0);
        assert!(
            (x - 64.0).abs() < 1e-3 && (y - 64.0).abs() < 1e-3,
            "{x} {y}"
        );

        // The same page rotated by 90 degrees clockwise, as pdflscape does:
        // MuPDF shows it 842 wide and 595 high.
        let ctm = [0.0, 1.0, 1.0, 0.0, 0.0, 0.0];
        let t = PageTransform::for_pdf_page(media, ctm, (0.0, 0.0));
        // The top left corner of the unrotated page ends up top right.
        let (x, y) = t.apply(0.0, 0.0);
        assert!((x - 842.0).abs() < 1e-3 && y.abs() < 1e-3, "{x} {y}");
        let back = t.invert().unwrap().apply(x, y);
        assert!(back.0.abs() < 1e-3 && back.1.abs() < 1e-3);
    }

    #[test]
    fn missing_or_bad_files_are_errors() {
        assert!(file_for(&fixture("slides.pdf")).is_none());
        assert_eq!(
            file_for(&fixture("sample.pdf")),
            Some(fixture("sample.synctex.gz"))
        );
        assert!(Synctex::parse(b"not synctex".to_vec(), Path::new(".")).is_err());
        assert!(Synctex::parse(Vec::new(), Path::new(".")).is_err());
    }

    #[test]
    fn forward_and_inverse_search_on_the_sample() {
        let mut sync = Synctex::load(&fixture("sample.synctex.gz")).unwrap();
        // The fixture was compiled elsewhere: the source is found by the end
        // of its path, wherever this checkout is.
        let tex = Path::new(r"D:\a\texpeek\texpeek\tests\fixtures\sample.tex");
        // Line 17 is \maketitle, at the top of page 1.
        let f = sync.forward(tex, 17).unwrap();
        assert_eq!(f.page, 0);
        assert!(!f.rects.is_empty());
        let r = f.rects[0];
        assert!(r.y > 50.0 && r.y < 300.0, "{r:?}");
        // \section{Conclusion} is on a later page.
        let f = sync.forward(tex, 29).unwrap();
        assert!(f.page > 0, "{f:?}");

        let r = f.rects[0];
        let src = sync
            .inverse(f.page, r.x + r.w / 2.0, r.y + r.h / 2.0)
            .unwrap();
        assert!(src.file.ends_with("sample.tex"), "{src:?}");
        assert_eq!(src.line, 29);

        assert!(sync.forward(Path::new("other.tex"), 1).is_err());
    }

    /// Lowercase words, with words hyphenated across lines joined again.
    fn words(text: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut carry = String::new();
        for w in text.split_whitespace() {
            let joined = carry.clone() + w;
            if let Some(stem) = joined.strip_suffix('-') {
                carry = stem.to_string();
                continue;
            }
            carry.clear();
            let w: String = joined
                .chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect();
            if !w.is_empty() {
                out.push(w);
            }
        }
        out
    }

    /// The longest run of words that `a` and `b` have in common.
    fn common_run(a: &[String], b: &[String]) -> usize {
        let mut best = 0;
        let mut prev = vec![0; b.len() + 1];
        for x in a {
            let mut cur = vec![0; b.len() + 1];
            for (j, y) in b.iter().enumerate() {
                if x == y {
                    cur[j + 1] = prev[j] + 1;
                    best = best.max(cur[j + 1]);
                }
            }
            prev = cur;
        }
        best
    }

    /// The text MuPDF finds inside the given displayed rectangles of a page.
    /// The text of a page, its lines one after another.
    fn page_text(doc: &mupdf::Document, page: usize) -> String {
        text_in(doc, page, &[(f32::MIN, f32::MIN, f32::MAX, f32::MAX)])
    }

    fn text_in(doc: &mupdf::Document, page: usize, rects: &[(f32, f32, f32, f32)]) -> String {
        let page = doc.load_page(page as i32).unwrap();
        let text = page.to_text_page(mupdf::TextPageFlags::empty()).unwrap();
        let mut out = String::new();
        for block in text.blocks() {
            for line in block.lines() {
                for c in line.chars() {
                    let q = c.quad();
                    let (x, y) = ((q.ul.x + q.lr.x) / 2.0, (q.ul.y + q.lr.y) / 2.0);
                    if rects
                        .iter()
                        .any(|&(x0, y0, x1, y1)| x >= x0 && x <= x1 && y >= y0 && y <= y1)
                    {
                        out.push(c.char().unwrap_or(' '));
                    }
                }
                out.push(' ');
            }
        }
        out
    }

    /// Forward search on every paragraph of the fixtures, one paragraph per
    /// source line, and in an included file: the boxes found, mapped onto
    /// the page as MuPDF shows it, hold that paragraph's text. That checks
    /// the mapping on a rotated (landscape) page and on a page whose crop
    /// box is smaller than its media box, where TeX's coordinates and the
    /// displayed ones differ.
    #[test]
    fn forward_search_lands_on_the_typeset_text() {
        use crate::render::Renderer;
        let cases = [
            (
                "sync/main.pdf",
                &["sync/main.tex", "sync/parts/chapter.tex"][..],
            ),
            ("sync/crop.pdf", &["sync/crop.tex"][..]),
            ("sync/turned.pdf", &["sync/turned.tex"][..]),
        ];
        let mut checked = 0;
        let mut rotated = 0;
        let mut cropped = 0;
        let mut naive_hits = 0;
        let mut naive_total = 0;
        let mut turned = 0;
        for (pdf, sources) in cases {
            let pdf = fixture(pdf);
            let info = Renderer::open_file(&pdf).unwrap().info();
            let doc = mupdf::Document::open(pdf.to_str().unwrap()).unwrap();
            let mut sync = Synctex::load(&file_for(&pdf).unwrap()).unwrap();
            for src in sources {
                let path = fixture(src);
                let text = std::fs::read_to_string(&path).unwrap();
                for (i, line) in text.lines().enumerate() {
                    let is_paragraph = line.len() > 200 && line.starts_with(char::is_uppercase);
                    if !is_paragraph {
                        continue;
                    }
                    let f = sync.forward(&path, i as u32 + 1).unwrap();
                    let t = info.sync[f.page];
                    let rects: Vec<_> = f.rects.iter().map(|r| t.rect(*r)).collect();
                    let want = words(line);
                    let got = words(&text_in(&doc, f.page, &rects));
                    let run = common_run(&want, &got);
                    assert!(
                        run >= 20,
                        "{src}:{}: page {} rects {rects:?}: only {run} words in common: {got:?}",
                        i + 1,
                        f.page + 1
                    );
                    // Nothing but the paragraph, and nothing off the page
                    // (unless the crop box cuts the text).
                    let foreign = got.iter().filter(|w| !want.contains(w)).count();
                    assert!(
                        foreign * 10 <= got.len(),
                        "{src}:{}: {foreign} of {} words from elsewhere: {got:?}",
                        i + 1,
                        got.len()
                    );
                    if !pdf.ends_with("crop.pdf") {
                        assert_on_page(
                            &rects,
                            info.page_sizes[f.page],
                            &format!("{src}:{}", i + 1),
                        );
                    }
                    checked += 1;
                    turned += usize::from(src.ends_with("turned.tex"));
                    let straight = t.b == 0.0 && t.c == 0.0;
                    rotated += usize::from(!straight);
                    cropped += usize::from(straight && (t.e != 0.0 || t.f != 0.0));
                    if t != PageTransform::IDENTITY {
                        // Without the mapping, the boxes would be elsewhere.
                        let naive: Vec<_> = f
                            .rects
                            .iter()
                            .map(|r| PageTransform::IDENTITY.rect(*r))
                            .collect();
                        let got = words(&text_in(&doc, f.page, &naive));
                        naive_total += 1;
                        naive_hits += usize::from(common_run(&want, &got) >= 20);
                    }
                }
            }
        }
        assert!(checked >= 30, "{checked}");
        assert!(rotated >= 3, "{rotated}");
        assert!(cropped >= 5, "{cropped}");
        // Both directions of \rotatebox on an upright page.
        assert_eq!(turned, 2);
        assert!(
            naive_hits * 4 < naive_total,
            "{naive_hits} of {naive_total}"
        );
    }

    /// A document of one page with a box for line 1 of each source.
    fn with_inputs(dir: &str, names: &[&[u8]]) -> Synctex {
        let mut data = b"SyncTeX Version:1\n".to_vec();
        for (i, name) in names.iter().enumerate() {
            data.extend(format!("Input:{}:", i + 1).as_bytes());
            data.extend(*name);
            data.push(b'\n');
        }
        data.extend(
            b"Output:pdf\nMagnification:1000\nUnit:1\nX Offset:0\nY Offset:0\nContent:\n!1\n{1\n",
        );
        data.extend(b"[1,1:0,0:40000000,50000000,0\n");
        for i in 1..=names.len() {
            let v = 1000000 * i;
            data.extend(
                format!("({i},1:4000000,{v}:30000000,500000,0\nx{i},1:4000000,{v}\n)\n").as_bytes(),
            );
        }
        data.extend(b"]\n}1\nPostamble:\nCount:1\n!1\nPost scriptum:\n");
        Synctex::parse(data, Path::new(dir)).unwrap()
    }

    fn found(sync: &Synctex, file: &str) -> Option<String> {
        let tag = *sync.input_tags(Path::new(file)).first()?;
        sync.input(tag).map(|i| i.name.clone())
    }

    #[test]
    fn sources_are_found_by_the_end_of_their_path() {
        // Built in Docker, either way round.
        for names in [
            [
                &b"/workdir/./main.tex"[..],
                b"/workdir/./intro.tex",
                b"/workdir/./appendix/intro.tex",
            ],
            [
                &b"/workdir/./main.tex"[..],
                b"/workdir/./appendix/intro.tex",
                b"/workdir/./intro.tex",
            ],
        ] {
            let sync = with_inputs(r"C:\Users\me\proj", &names);
            let intro = found(&sync, r"C:\Users\me\proj\intro.tex");
            assert_eq!(intro.as_deref(), Some("/workdir/./intro.tex"));
            let appendix = found(&sync, r"C:\Users\me\proj\appendix\intro.tex");
            assert_eq!(appendix.as_deref(), Some("/workdir/./appendix/intro.tex"));
            assert_eq!(found(&sync, r"C:\Users\me\proj\other.tex"), None);
        }
        // Relative names, with the PDF built into a folder of its own.
        let sync = with_inputs(
            "/home/me/proj/out",
            &[b"main.tex", b"./appendix/intro.tex", b"./intro.tex"],
        );
        let intro = found(&sync, "/home/me/proj/intro.tex");
        assert_eq!(intro.as_deref(), Some("./intro.tex"));
        // The same name twice, from different folders: the main file's wins.
        let sync = with_inputs(
            "/home/me/proj",
            &[
                b"/home/me/proj/./main.tex",
                b"/usr/share/texmf/tex/intro.tex",
                b"/home/me/proj/./intro.tex",
            ],
        );
        let intro = found(&sync, "/elsewhere/intro.tex");
        assert_eq!(intro.as_deref(), Some("/home/me/proj/./intro.tex"));
        // MiKTeX writes `*` for spaces.
        let sync = with_inputs(
            r"C:\My Thesis",
            &[b"C:/My*Thesis/main.tex", b"C:/My*Thesis/chapter*one.tex"],
        );
        let chapter = found(&sync, r"C:\My Thesis\Chapter One.tex");
        assert_eq!(chapter.as_deref(), Some("C:/My*Thesis/chapter*one.tex"));
        let source = sync_inverse_line1(&sync, 2);
        if cfg!(windows) {
            assert_eq!(source, Path::new(r"C:\My Thesis\chapter one.tex"));
        } else {
            // A name with a `*` that is a file of its own is left alone.
            assert!(source.ends_with("chapter*one.tex"), "{source:?}");
        }
    }

    /// The source of line 1 of input `tag`, found back from the page.
    fn sync_inverse_line1(sync: &Synctex, tag: usize) -> PathBuf {
        let mut sync = with_inputs(
            &sync.dir.to_string_lossy(),
            &sync
                .inputs
                .iter()
                .map(|i| i.name.as_bytes())
                .collect::<Vec<_>>(),
        );
        let y = tag as f32 * 1000000.0 / 65781.76;
        sync.inverse(0, 100.0, y - 1.0).unwrap().file
    }

    #[test]
    fn a_file_read_twice_is_searched_in_each_reading() {
        // intro.tex is read twice (tags 2 and 3): line 1 is typeset in both,
        // line 5 only the second time, on page 2.
        let box_at = |tag: u32, line: u32, v: u32| {
            format!("({tag},{line}:4000000,{v}:30000000,500000,0\nx{tag},{line}:4000000,{v}\n)\n")
        };
        let mut data = String::from(
            "SyncTeX Version:1\nInput:1:/w/./main.tex\nInput:2:/w/./intro.tex\n\
             Input:3:/w/./intro.tex\nOutput:pdf\nMagnification:1000\nUnit:1\n\
             X Offset:0\nY Offset:0\nContent:\n",
        );
        for (page, boxes) in [(1, [(2, 1), (1, 3)]), (2, [(3, 1), (3, 5)])] {
            data += &format!("!1\n{{{page}\n[1,1:0,0:40000000,50000000,0\n");
            for (i, (tag, line)) in boxes.into_iter().enumerate() {
                data += &box_at(tag, line, 2000000 * (i as u32 + 1));
            }
            data += &format!("]\n}}{page}\n");
        }
        data += "Postamble:\nCount:1\n!1\nPost scriptum:\n";
        let mut sync = Synctex::parse(data.into_bytes(), Path::new("/w")).unwrap();
        let intro = Path::new("/elsewhere/intro.tex");
        assert_eq!(sync.forward(intro, 1).unwrap().page, 0);
        assert_eq!(sync.forward(intro, 5).unwrap().page, 1);
    }

    #[test]
    fn a_local_build_needs_more_than_the_file_name() {
        let dir = std::env::temp_dir().join(format!("texpeek-local-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.tex"), "").unwrap();
        let d = dir.to_string_lossy().into_owned();
        let main = format!("{d}/./main.tex");
        let notes = format!("{d}/./chapters/notes.tex");
        let sync = with_inputs(&d, &[main.as_bytes(), notes.as_bytes()]);
        assert!(sync.local);
        // A scratch file of the same name is not the chapter.
        assert_eq!(found(&sync, &format!("{d}/notes.tex")), None);
        assert_eq!(
            found(&sync, &format!("{d}/chapters/notes.tex")),
            Some(notes.clone())
        );
        // The project seen through another path (a link to it).
        assert_eq!(
            found(&sync, "/link/to/proj/chapters/notes.tex"),
            Some(notes)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sources_compiled_elsewhere_are_opened_here() {
        let dir = std::env::temp_dir().join(format!("texpeek-elsewhere-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("chapters")).unwrap();
        std::fs::write(dir.join("main.tex"), "").unwrap();
        std::fs::write(dir.join("chapters/intro.tex"), "").unwrap();
        // Built in Docker, in /workdir.
        let sync = with_inputs(
            &dir.to_string_lossy(),
            &[
                b"/workdir/./main.tex",
                b"/workdir/./chapters/intro.tex",
                b"/workdir/./gone.tex",
            ],
        );
        assert_eq!(sync_inverse_line1(&sync, 1), dir.join("main.tex"));
        assert_eq!(
            sync_inverse_line1(&sync, 2),
            dir.join("chapters").join("intro.tex")
        );
        // Nothing here: the name as it is.
        let gone = sync_inverse_line1(&sync, 3);
        assert!(gone.ends_with("workdir/gone.tex"), "{}", gone.display());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two copies of a document compiled elsewhere, one of them in a folder
    /// named like the one it was compiled in: each has its own sources.
    #[test]
    fn sources_are_those_of_the_copy_the_pdf_is_in() {
        let root = std::env::temp_dir().join(format!("texpeek-copies-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for copy in ["paper", "paper v2"] {
            std::fs::create_dir_all(root.join(copy).join("parts")).unwrap();
            std::fs::write(root.join(copy).join("main.tex"), "").unwrap();
        }
        std::fs::create_dir_all(root.join("shared")).unwrap();
        for f in ["paper/parts/ch.tex", "shared/macros.tex"] {
            std::fs::write(root.join(f), "").unwrap();
        }
        let names: [&[u8]; 3] = [
            b"/work/paper/./main.tex",
            b"/work/paper/./parts/ch.tex",
            b"/work/paper/../shared/macros.tex",
        ];
        for copy in ["paper", "paper v2"] {
            let sync = with_inputs(&root.join(copy).to_string_lossy(), &names);
            assert_eq!(
                sync_inverse_line1(&sync, 1),
                root.join(copy).join("main.tex")
            );
            let shared = root.join("shared").join("macros.tex");
            assert_eq!(sync_inverse_line1(&sync, 3), shared);
        }
        // One that is gone here is not taken from the other copy.
        let sync = with_inputs(&root.join("paper v2").to_string_lossy(), &names);
        let gone = sync_inverse_line1(&sync, 2);
        assert!(!gone.is_file(), "{}", gone.display());
        // The main file in a folder below the PDF.
        std::fs::create_dir_all(root.join("paper v2/src")).unwrap();
        std::fs::write(root.join("paper v2/src/main.tex"), "").unwrap();
        let names: [&[u8]; 1] = [b"/work/paper v2/src/main.tex"];
        let sync = with_inputs(&root.join("paper v2").to_string_lossy(), &names);
        let main = root.join("paper v2").join("src").join("main.tex");
        assert_eq!(sync_inverse_line1(&sync, 1), main);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A file shared by documents, with one of the same name next to the main
    /// file, compiled elsewhere: both ways lead to the right one.
    #[test]
    fn sources_above_the_main_file_are_told_from_those_beside_it() {
        let root = std::env::temp_dir().join(format!("texpeek-above-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let course = root.join("course");
        // Docker leaves an empty folder where it shows another one.
        for folder in ["course/hw1/shared", "course/shared"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        let files = ["hw1/main.tex", "macros.tex", "hw1/macros.tex"];
        for f in files.iter().chain(&["shared/style.tex"]) {
            std::fs::write(course.join(f), "").unwrap();
        }
        let hw1 = course.join("hw1").to_string_lossy().into_owned();
        let names: [&[u8]; 4] = [
            b"/work/hw1/./main.tex",
            b"/work/hw1/../macros.tex",
            b"/work/hw1/./macros.tex",
            // Docker showed the folder there: `-v ../shared:/work/hw1/shared`.
            b"/work/hw1/./shared/style.tex",
        ];
        let sync = with_inputs(&hw1, &names);
        for (i, f) in files.iter().enumerate() {
            let file = f.split('/').fold(course.clone(), |p, part| p.join(part));
            assert_eq!(sync_inverse_line1(&sync, i + 1), file);
            assert_eq!(sync.input_tags(&file), [i as c_int + 1], "{f}");
        }
        let style = course.join("shared").join("style.tex");
        assert_eq!(sync_inverse_line1(&sync, 4), style);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Chapters in folders whose names TeX had no letters for, each with a
    /// file of the same name.
    #[test]
    fn a_file_in_a_folder_without_a_name_is_not_taken_for_another() {
        let names: [&[u8]; 4] = [
            b"C:/x/./main.tex",
            b"C:/x/./text.tex",
            b"C:/x/./???/text.tex",
            b"C:/x/./???/text.tex",
        ];
        let mut sync = with_inputs("/elsewhere", &names);
        assert_eq!(sync.input_tags(Path::new("/elsewhere/text.tex")), [2]);
        let chapter = Path::new("/elsewhere/第二章/text.tex");
        let error = sync.forward(chapter, 1).err().unwrap();
        assert!(error.contains("???/text.tex"), "{error}");
    }

    /// The project was moved to a folder named like one of its own, which has
    /// a file of the same name: the source that is the file here is that one.
    #[test]
    fn a_source_that_is_there_is_not_taken_for_one_below() {
        let root = std::env::temp_dir().join(format!("texpeek-moved-{}", std::process::id()));
        let dir = root.join("thesis");
        std::fs::create_dir_all(dir.join("thesis")).unwrap();
        for f in ["main.tex", "intro.tex", "thesis/intro.tex"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        let names: [&[u8]; 3] = [
            b"/gone/x/./main.tex",
            b"/gone/x/./intro.tex",
            b"/gone/x/./thesis/intro.tex",
        ];
        let sync = with_inputs(&dir.to_string_lossy(), &names);
        assert_eq!(sync.input_tags(&dir.join("intro.tex")), [2]);
        assert_eq!(sync.input_tags(&dir.join("thesis/intro.tex")), [3]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A folder for a test, with empty files.
    fn folder_with(name: &str, files: &[&str]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("texpeek-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for f in files {
            let file = in_folder(&root, f);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        root
    }

    fn in_folder(root: &Path, file: &str) -> PathBuf {
        file.split('/')
            .fold(root.to_owned(), |p, part| p.join(part))
    }

    /// A SyncTeX file in a folder, with these sources.
    fn sync_in(dir: &Path, names: &[&str]) -> Synctex {
        let names: Vec<_> = names.iter().map(|n| n.as_bytes()).collect();
        with_inputs(&dir.to_string_lossy(), &names)
    }

    /// Compiled elsewhere, with the PDF in a folder of its own: sources any
    /// number of folders above the main file are told from those beside it.
    #[test]
    fn sources_far_above_a_pdf_in_its_own_folder_are_found() {
        let files = [
            "repo-main/papers/a/main.tex",
            "repo-main/notation.tex",
            "repo-main/papers/a/notation.tex",
            "repo-main/shared/intro.tex",
            "repo-main/papers/a/intro.tex",
        ];
        let root = folder_with("far-above", &files);
        for out in ["build", "build/x"] {
            let dir = in_folder(&root, "repo-main/papers/a").join(out);
            let sync = sync_in(
                &dir,
                &[
                    "/builds/me/repo/papers/a/./main.tex",
                    "/builds/me/repo/papers/a/../../notation.tex",
                    "/builds/me/repo/papers/a/./notation.tex",
                    "/builds/me/repo/papers/a/../../shared/intro.tex",
                    "/builds/me/repo/papers/a/./intro.tex",
                ],
            );
            for (i, f) in files.iter().enumerate() {
                let file = in_folder(&root, f);
                assert_eq!(sync_inverse_line1(&sync, i + 1), file);
                assert_eq!(sync.input_tags(&file), [i as c_int + 1], "{f}");
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Two copies of a document compiled elsewhere, with the PDF in a folder
    /// of its own: a double click opens the files of the copy it is in.
    #[test]
    fn a_pdf_in_its_own_folder_has_the_sources_of_its_copy() {
        let files = [
            "paper/main.tex",
            "paper/ch.tex",
            "paper (1)/main.tex",
            "paper (1)/ch.tex",
        ];
        let root = folder_with("copies-build", &files);
        let names = [
            "/home/alice/paper/./main.tex",
            "/home/alice/paper/./ch.tex",
            // Not here.
            "/home/alice/paper/../ch.tex",
        ];
        for copy in ["paper", "paper (1)"] {
            let sync = sync_in(&root.join(copy).join("build"), &names);
            for (i, f) in ["main.tex", "ch.tex"].iter().enumerate() {
                let file = root.join(copy).join(f);
                assert_eq!(sync_inverse_line1(&sync, i + 1), file);
                assert_eq!(sync.input_tags(&file), [i as c_int + 1]);
            }
            assert!(!sync_inverse_line1(&sync, 3).is_file());
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Compiled elsewhere: for a source that is gone, no other file of its
    /// name opens, be it beside the main file or in the project above.
    #[test]
    fn a_source_that_is_gone_is_not_taken_from_beside_the_main_file() {
        let root = folder_with(
            "gone",
            &[
                "main.tex",
                "sections/intro.tex",
                "front/title.tex",
                "arxiv/main.tex",
                "arxiv/intro.tex",
                "arxiv/title.tex",
                "arxiv/sections/01-intro.tex",
                "arxiv/back/end.tex",
            ],
        );
        let arxiv = root.join("arxiv");
        let names = [
            "/work/arxiv/./main.tex",
            "/work/arxiv/./intro.tex",
            "/work/arxiv/./sections/intro.tex",
            // Their folders are gone too.
            "/work/arxiv/./front/title.tex",
            "/work/arxiv/../back/end.tex",
        ];
        let sync = sync_in(&arxiv, &names);
        assert_eq!(sync_inverse_line1(&sync, 2), arxiv.join("intro.tex"));
        for tag in [3, 4, 5] {
            let gone = sync_inverse_line1(&sync, tag);
            assert!(!gone.is_file(), "{}", gone.display());
        }
        // Nor when the main file was renamed.
        std::fs::remove_dir_all(root.join("sections")).unwrap();
        std::fs::remove_dir_all(root.join("front")).unwrap();
        std::fs::remove_file(root.join("main.tex")).unwrap();
        std::fs::rename(arxiv.join("main.tex"), arxiv.join("paper.tex")).unwrap();
        assert_eq!(sync_inverse_line1(&sync, 2), arxiv.join("intro.tex"));
        for tag in [3, 4] {
            let gone = sync_inverse_line1(&sync, tag);
            assert!(!gone.is_file(), "{}", gone.display());
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Compiled here, and a folder beside that of the document renamed since.
    #[test]
    fn a_source_of_a_renamed_folder_is_gone() {
        let root = folder_with(
            "renamed-folder",
            &["thesis/main.tex", "thesis/notation.tex", "tex/notation.tex"],
        );
        let thesis = root.join("thesis");
        let d = thesis.to_string_lossy();
        let names = [
            format!("{d}/./main.tex"),
            format!("{d}/../common/notation.tex"),
        ];
        let sync = sync_in(&thesis, &names.each_ref().map(|n| n.as_str()));
        let gone = in_folder(&root, "common/notation.tex");
        assert_eq!(sync_inverse_line1(&sync, 2), gone);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// `docker run -v $PWD:/work -v $PWD/../shared:/work/tex/shared`
    #[test]
    fn sources_of_a_folder_that_docker_showed_are_found() {
        let root = folder_with(
            "mounted",
            &[
                "paper/main.tex",
                "paper/notation.tex",
                "shared/notation.tex",
            ],
        );
        std::fs::create_dir_all(root.join("paper/tex/shared")).unwrap();
        let names = [
            "/work/./main.tex",
            "/work/./notation.tex",
            "/work/./tex/shared/notation.tex",
        ];
        let sync = sync_in(&root.join("paper"), &names);
        for (tag, f) in [(2, "paper/notation.tex"), (3, "shared/notation.tex")] {
            let file = in_folder(&root, f);
            assert_eq!(sync_inverse_line1(&sync, tag), file);
            assert_eq!(sync.input_tags(&file), [tag as c_int], "{f}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Compiled elsewhere, with chapters of one name: one that is not in the
    /// PDF is not taken for another.
    #[test]
    fn a_chapter_that_is_not_in_the_document_is_not_found() {
        let files = ["main.tex", "ch1/text.tex", "ch2/text.tex", "ch3/text.tex"];
        let root = folder_with("left-out", &files);
        let names = [
            "/work/./main.tex",
            "/work/ch1/text.tex",
            "/work/ch2/text.tex",
        ];
        let sync = sync_in(&root, &names);
        for (i, f) in files[..3].iter().enumerate() {
            assert_eq!(sync.input_tags(&in_folder(&root, f)), [i as c_int + 1]);
        }
        let left_out = in_folder(&root, "ch3/text.tex");
        assert_eq!(sync.input_tags(&left_out), [] as [c_int; 0]);
        // Of another copy of the document, by the path from its main file.
        let copy = Path::new("/elsewhere/ch2/text.tex");
        assert_eq!(sync.input_tags(copy), [3]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The main file was renamed, and the project above has one of its old
    /// name: forward search still tells the sources of one name apart.
    #[test]
    fn a_misjudged_main_file_does_not_mislead_forward_search() {
        let files = [
            "main.tex",
            "intro.tex",
            "hw1/homework1.tex",
            "hw1/intro.tex",
        ];
        let root = folder_with("misjudged", &files);
        let names = [
            "/work/hw1/./main.tex",
            "/work/hw1/../intro.tex",
            "/work/hw1/./intro.tex",
        ];
        let sync = sync_in(&root.join("hw1"), &names);
        assert_eq!(sync.input_tags(&in_folder(&root, "hw1/intro.tex")), [3]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The project was moved and its main file renamed: forward search leads to
    /// the source that a double click opens the file of, and not to the first
    /// one of its name.
    #[test]
    fn a_source_found_by_its_name_alone_goes_before_others_of_that_name() {
        let files = ["paper/thesis.tex", "paper/ch/text.tex", "text.tex"];
        let root = folder_with("main-renamed", &files);
        let names = [
            "/gone/A/paper/main.tex",
            "/gone/A/paper/./ch/text.tex",
            "/gone/A/paper/../text.tex",
        ];
        let sync = sync_in(&root.join("paper"), &names);
        for (i, f) in files.iter().enumerate().skip(1) {
            let file = in_folder(&root, f);
            assert_eq!(sync_inverse_line1(&sync, i + 1), file);
            assert_eq!(sync.input_tags(&file), [i as c_int + 1], "{f}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Compiled here: a file in a folder of the project that has the name of a
    /// source beside the main file is not that source, if both are there.
    #[test]
    fn an_old_copy_of_a_source_is_not_part_of_the_document() {
        let root = folder_with("old-copy", &["main.tex", "intro.tex", "old/intro.tex"]);
        let d = root.to_string_lossy().into_owned();
        let names = [format!("{d}/./main.tex"), format!("{d}/./intro.tex")];
        let sync = sync_in(&root, &names.each_ref().map(|n| n.as_str()));
        let old = in_folder(&root, "old/intro.tex");
        assert_eq!(sync.input_tags(&old), [] as [c_int; 0]);
        assert_eq!(sync.input_tags(&root.join("intro.tex")), [2]);
        // The project seen through another path.
        assert_eq!(sync.input_tags(Path::new("/link/to/intro.tex")), [2]);
        // Moved there since: it is that source.
        std::fs::remove_file(root.join("intro.tex")).unwrap();
        assert_eq!(sync.input_tags(&old), [2]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// TeX records the header and the footer of a page, all its rules, and
    /// LuaTeX places in its text for the line it was reading when the page was
    /// full. That line can be on the next page.
    #[test]
    fn what_is_recorded_for_a_full_page_is_not_of_a_line() {
        let source = include_str!("../tests/fixtures/pages/pages.tex");
        // The page and the height of the first line of each paragraph.
        let first_lines = [
            (0, 72.7),
            (0, 96.6),
            (0, 186.9),
            (1, 72.7),
            (1, 108.5),
            (1, 195.6),
            (2, 84.6),
            (2, 120.5),
            (2, 180.3),
            (2, 204.2),
            (3, 127.1),
            (3, 151.0),
            (3, 174.9),
            (3, 210.8),
            (4, 127.1),
            (4, 163.0),
            (4, 198.8),
            (5, 84.6),
            (5, 151.4),
            (5, 199.2),
            (6, 72.7),
            (6, 96.6),
            (6, 156.4),
            (7, 72.7),
            (7, 120.5),
            (7, 168.3),
        ];
        for name in ["pdf", "lua"] {
            let mut sync = Synctex::load(&fixture(&format!("pages/{name}.synctex.gz"))).unwrap();
            for (i, &(page, y)) in first_lines.iter().enumerate() {
                let start = format!("Par{i} ");
                let line = source.lines().position(|l| l.starts_with(&start)).unwrap() + 1;
                let line = line as u32;
                let found = sync.forward(&fixture("pages/pages.tex"), line).unwrap();
                assert_eq!(found.page, page, "{name} {start}");
                // Nothing above it, nor the footer.
                let is_line = |r: &SyncRect| r.h < 15.0 && r.y + r.h > y && r.y < 240.0;
                assert!(found.rects.iter().all(is_line), "{name} {start}{found:?}");
                let has = |r: &SyncRect| (r.y..r.y + r.h).contains(&y);
                assert!(found.rects.iter().any(has), "{name} {start}{found:?}");
                for x in (60..200).step_by(5) {
                    let back = sync.inverse(page, x as f32, y).unwrap();
                    assert_eq!(back.line, line, "{name} {start}at {x}");
                }
            }
            // Nor is it where the cursor on an empty line leads.
            for (i, l) in source.lines().enumerate().filter(|(i, _)| *i > 6) {
                if l.is_empty() {
                    let line = i as u32 + 1;
                    let found = sync.forward(&fixture("pages/pages.tex"), line).unwrap();
                    let is_line = |r: &SyncRect| r.h < 15.0 && (60.0..240.0).contains(&r.y);
                    assert!(found.rects.iter().any(is_line), "{name} {line}: {found:?}");
                }
            }
        }
    }

    /// A source of a document compiled here that is gone is not looked for
    /// in the folders above: a file of that name there is another one's.
    #[test]
    fn a_source_that_was_renamed_is_not_taken_from_another_project() {
        let root = std::env::temp_dir().join(format!("texpeek-renamed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        std::fs::create_dir_all(proj.join("parts")).unwrap();
        for f in ["main.tex", "chapter.tex", "intro.tex", "proj/main2.tex"] {
            std::fs::write(root.join(f), "").unwrap();
        }
        let d = proj.to_string_lossy().into_owned();
        let main = format!("{d}/./main.tex");
        let chapter = format!("{d}/./parts/chapter.tex");
        // Its folder was renamed too.
        let intro = format!("{d}/front/intro.tex");
        let names = [main.as_bytes(), chapter.as_bytes(), intro.as_bytes()];
        let sync = with_inputs(&d, &names);
        assert_eq!(sync_inverse_line1(&sync, 1), proj.join("main.tex"));
        let gone = proj.join("parts").join("chapter.tex");
        assert_eq!(sync_inverse_line1(&sync, 2), gone);
        let gone = proj.join("front").join("intro.tex");
        assert_eq!(sync_inverse_line1(&sync, 3), gone);
        // Moved into a folder of its own, the one it was compiled in still
        // being there: found with the PDF, or above it if that is in a
        // folder such as `build`.
        let thesis = proj.join("thesis");
        std::fs::create_dir_all(thesis.join("parts")).unwrap();
        std::fs::create_dir_all(thesis.join("build")).unwrap();
        for f in ["main.tex", "parts/chapter.tex"] {
            std::fs::write(thesis.join(f), "").unwrap();
        }
        for dir in [thesis.clone(), thesis.join("build")] {
            let moved = with_inputs(&dir.to_string_lossy(), &names);
            assert_eq!(sync_inverse_line1(&moved, 1), thesis.join("main.tex"));
            assert_eq!(
                sync_inverse_line1(&moved, 2),
                thesis.join("parts").join("chapter.tex")
            );
            let gone = proj.join("front").join("intro.tex");
            assert_eq!(sync_inverse_line1(&moved, 3), gone);
        }
        std::fs::remove_dir_all(&thesis).unwrap();

        // Renamed back: found again.
        std::fs::rename(proj.join("main2.tex"), proj.join("main.tex")).unwrap();
        assert!(sync_inverse_line1(&sync, 1).is_file());

        // The whole project moved since it was compiled: found where it is
        // now, next to the SyncTeX file.
        let moved = root.join("moved");
        std::fs::rename(&proj, &moved).unwrap();
        std::fs::write(moved.join("parts/chapter.tex"), "").unwrap();
        let sync = with_inputs(&moved.to_string_lossy(), &names);
        assert_eq!(sync_inverse_line1(&sync, 1), moved.join("main.tex"));
        assert_eq!(
            sync_inverse_line1(&sync, 2),
            moved.join("parts").join("chapter.tex")
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `tests/fixtures/codepage` is from TeX Live 2026 on an English Windows:
    /// in the SyncTeX file, the first two chapters are both `???.tex`.
    #[test]
    fn chapters_without_a_code_page_are_told_apart() {
        let dir = std::env::temp_dir().join(format!("texpeek-codepage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let now = SystemTime::now();
        for f in ["main.synctex.gz", "main.fls"] {
            let from = fixture("codepage").join(f);
            std::fs::write(dir.join(f), std::fs::read(from).unwrap()).unwrap();
            let copy = std::fs::File::options().write(true).open(dir.join(f));
            copy.unwrap().set_modified(now).unwrap();
        }
        let mut sync = Synctex::load(&dir.join("main.synctex.gz")).unwrap();
        let parts = Path::new("C:/names/pdflatex/parts");
        let mut tops = Vec::new();
        for (file, line, page) in [("第一章", 1, 0), ("第二章", 3, 0), ("绪论", 1, 1)] {
            let file = parts.join(format!("{file}.tex"));
            let there = sync.forward(&file, line).unwrap();
            assert_eq!(there.page, page, "{}", file.display());
            let r = there.rects[0];
            tops.push((page, r.y as i32));
            let back = sync
                .inverse(there.page, r.x + 2.0, r.y + r.h / 2.0)
                .unwrap();
            assert_eq!(back.line, line);
            assert_eq!(back.file.file_name(), file.file_name());
        }
        assert!(tops.is_sorted(), "{tops:?}");
        // Without the list of files they are not taken for one another.
        std::fs::remove_file(dir.join("main.fls")).unwrap();
        let mut sync = Synctex::load(&dir.join("main.synctex.gz")).unwrap();
        let error = sync.forward(&parts.join("第二章.tex"), 3).err().unwrap();
        assert!(error.contains("???.tex"), "{error}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The project moved to the folder above, while the one it was compiled
    /// in is still there.
    #[test]
    fn sources_moved_up_with_the_pdf_are_found() {
        let root = std::env::temp_dir().join(format!("texpeek-up-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let old = root.join("thesis").join("v1");
        std::fs::create_dir_all(old.join("figures")).unwrap();
        std::fs::create_dir_all(root.join("thesis/parts")).unwrap();
        for f in ["thesis/main.tex", "thesis/parts/ch.tex", "gone.tex"] {
            std::fs::write(root.join(f), "").unwrap();
        }
        let d = old.to_string_lossy();
        let names = ["main.tex", "parts/ch.tex", "gone.tex"].map(|f| format!("{d}/./{f}"));
        let names = names.each_ref().map(|n| n.as_bytes());
        let thesis = root.join("thesis");
        let sync = with_inputs(&thesis.to_string_lossy(), &names);
        assert_eq!(sync_inverse_line1(&sync, 1), thesis.join("main.tex"));
        let chapter = thesis.join("parts").join("ch.tex");
        assert_eq!(sync_inverse_line1(&sync, 2), chapter);
        // Not from the folder above that.
        assert_eq!(sync_inverse_line1(&sync, 3), old.join("gone.tex"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Names as other engines write them, and folders reached by way of a
    /// link, do not lead to another project's file either.
    #[test]
    fn a_renamed_source_is_gone_however_its_folder_is_written() {
        let root = std::env::temp_dir().join(format!("texpeek-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("My Thesis");
        std::fs::create_dir_all(&proj).unwrap();
        for f in ["My Thesis/main.tex", "ch.tex"] {
            std::fs::write(root.join(f), "").unwrap();
        }
        let d = proj.to_string_lossy().into_owned();
        let gone = proj.join("ch.tex");
        let quoted = [format!("\"{d}/main.tex\""), format!("\"{d}/ch.tex\"")];
        // As MiKTeX writes them.
        let starred = [format!("{d}/main.tex"), format!("{d}/ch.tex")];
        let starred = starred.map(|n| {
            if cfg!(windows) {
                n.replace(' ', "*")
            } else {
                n
            }
        });
        for names in [quoted, starred] {
            let names = names.each_ref().map(|n| n.as_bytes());
            let sync = with_inputs(&d, &names);
            assert_eq!(sync_inverse_line1(&sync, 1), proj.join("main.tex"));
            assert_eq!(sync_inverse_line1(&sync, 2), gone);
        }
        #[cfg(unix)]
        {
            // The folder next to the link has a file of that name.
            let home = root.join("home");
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(home.join("ch.tex"), "").unwrap();
            std::os::unix::fs::symlink(&proj, home.join("thesis")).unwrap();
            let link = home.join("thesis").to_string_lossy().into_owned();
            for d in [&d, &link] {
                let names = [format!("{d}/main.tex"), format!("{d}/ch.tex")];
                let names = names.each_ref().map(|n| n.as_bytes());
                let sync = with_inputs(&link, &names);
                assert_eq!(sync_inverse_line1(&sync, 2), Path::new(d).join("ch.tex"));
            }
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// The PDF in a folder of its own (`latexmk -outdir=build`), from a
    /// build here or in Docker: sources are found from where the main file
    /// is, before a file of the same name next to the PDF.
    #[test]
    fn sources_of_a_pdf_in_its_own_folder_are_found() {
        let root = std::env::temp_dir().join(format!("texpeek-outdir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let proj = root.join("proj");
        std::fs::create_dir_all(proj.join("parts")).unwrap();
        std::fs::create_dir_all(proj.join("build")).unwrap();
        std::fs::create_dir_all(root.join("shared")).unwrap();
        for f in ["main.tex", "parts/chapter.tex", "build/chapter.tex"] {
            std::fs::write(proj.join(f), "").unwrap();
        }
        std::fs::write(root.join("shared/macros.tex"), "").unwrap();
        let build = proj.join("build");
        let build = build.to_string_lossy();
        let in_docker = with_inputs(
            &build,
            &[
                b"/workdir/./main.tex",
                b"/workdir/./parts/chapter.tex",
                b"/workdir/../shared/macros.tex",
            ],
        );
        let here = with_inputs(
            &build,
            &[b"./main.tex", b"parts/chapter.tex", b"../shared/macros.tex"],
        );
        // LuaTeX, told to compile `/workdir/main.tex`.
        let mixed = with_inputs(
            &build,
            &[
                b"/workdir/main.tex",
                b"./parts/chapter.tex",
                b"../shared/macros.tex",
            ],
        );
        for sync in [&in_docker, &here, &mixed] {
            assert_eq!(sync_inverse_line1(sync, 1), proj.join("main.tex"));
            assert_eq!(
                sync_inverse_line1(sync, 2),
                proj.join("parts").join("chapter.tex")
            );
            assert_eq!(
                sync_inverse_line1(sync, 3),
                root.join("shared").join("macros.tex")
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A double click on text that graphicx turned (a landscape page, a
    /// sideways table, a turned box) leads to the line it came from,
    /// although SyncTeX records it where it was before the turn.
    #[test]
    fn inverse_search_sees_through_turns() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sync");
        for (name, lines) in [
            ("main", &[42, 44, 46, 48, 50][..]),
            ("rotated", &[9, 10, 11, 12, 14, 17, 26, 35, 39][..]),
        ] {
            let mut sync = Synctex::load(&dir.join(format!("{name}.synctex.gz"))).unwrap();
            for &line in lines {
                let f = sync
                    .forward(&dir.join(format!("{name}.tex")), line)
                    .unwrap();
                for r in &f.rects {
                    let back = sync.inverse(f.page, r.x + r.w / 2.0, r.y + r.h / 2.0);
                    assert_eq!(back.map(|s| s.line), Some(line), "{name}.tex:{line} {r:?}");
                }
            }
        }
    }

    /// Words of a turned paragraph, and of a landscape page, written a few
    /// to a source line: a double click on one leads to its line, as
    /// SyncTeX's own search does for upright text. Each word ends with a
    /// record at the same place as the space after it, which belongs to the
    /// next line.
    #[test]
    fn inverse_search_finds_the_line_of_each_turned_word() {
        use crate::render::Renderer;
        let pdf = fixture("sync/words.pdf");
        let info = Renderer::open_file(&pdf).unwrap().info();
        let doc = mupdf::Document::open(pdf.to_str().unwrap()).unwrap();
        let mut sync = Synctex::load(&file_for(&pdf).unwrap()).unwrap();
        let (mut right, mut all, mut first_words) = (0, 0, 0);
        assert_eq!(info.sync.len(), 2);
        for (page, t) in info.sync.iter().enumerate() {
            let to_tex = t.invert().unwrap();
            for (word, (x, y)) in words_at(&doc, page) {
                // `w12c`: a word of line 12.
                let Some(line) = word
                    .strip_prefix('w')
                    .and_then(|w| w[..w.len() - 1].parse::<u32>().ok())
                else {
                    continue;
                };
                let (tx, ty) = to_tex.apply(x, y);
                let found = sync.inverse(page, tx, ty).map(|s| s.line);
                all += 1;
                if found == Some(line) {
                    right += 1;
                } else {
                    // The first word of a line can go to the line before,
                    // as with upright text: the space before it is that
                    // line's.
                    assert!(
                        word.ends_with('a'),
                        "{word} on page {}: {found:?}",
                        page + 1
                    );
                    first_words += 1;
                }
            }
        }
        assert_eq!(all, 28 * 4);
        assert!(first_words <= 28, "{right} of {all}");
    }

    /// The words on a page as MuPDF reads them, with their middles.
    fn words_at(doc: &mupdf::Document, page: usize) -> Vec<(String, (f32, f32))> {
        let page = doc.load_page(page as i32).unwrap();
        let text = page.to_text_page(mupdf::TextPageFlags::empty()).unwrap();
        let mut out = Vec::new();
        for block in text.blocks() {
            for line in block.lines() {
                let mut word = String::new();
                let mut middles = Vec::new();
                let mut flush = |word: &mut String, middles: &mut Vec<(f32, f32)>| {
                    if !word.is_empty() {
                        let n = middles.len() as f32;
                        let x = middles.iter().map(|m| m.0).sum::<f32>() / n;
                        let y = middles.iter().map(|m| m.1).sum::<f32>() / n;
                        out.push((std::mem::take(word), (x, y)));
                    }
                    middles.clear();
                };
                for c in line.chars() {
                    match c.char() {
                        Some(ch) if !ch.is_whitespace() => {
                            let q = c.quad();
                            word.push(ch);
                            middles.push(((q.ul.x + q.lr.x) / 2.0, (q.ul.y + q.lr.y) / 2.0));
                        }
                        _ => flush(&mut word, &mut middles),
                    }
                }
                flush(&mut word, &mut middles);
            }
        }
        out
    }

    /// The rows of a table that runs over landscape pages, each shown on
    /// its own page: the end of the row before a page break reads the first
    /// row of the next page, so SyncTeX finds that row on both pages.
    #[test]
    fn rows_of_a_long_turned_table_are_found_on_their_page() {
        assert_eq!(rows_found_on_their_page("sync/longtable"), 80);
    }

    /// The same in a portrait table with turned cells, which SyncTeX
    /// records before their turn, over rows shown below them.
    #[test]
    fn rows_beside_turned_cells_are_found_on_their_page() {
        assert_eq!(rows_found_on_their_page("sync/celltable"), 120);
    }

    /// Checks that a forward search for each line `row N a & ...` of
    /// fixture `name` shows that row, and returns how many there are.
    fn rows_found_on_their_page(name: &str) -> usize {
        use crate::render::Renderer;
        let pdf = fixture(&format!("{name}.pdf"));
        let info = Renderer::open_file(&pdf).unwrap().info();
        let doc = mupdf::Document::open(pdf.to_str().unwrap()).unwrap();
        let mut sync = Synctex::load(&file_for(&pdf).unwrap()).unwrap();
        let tex = fixture(&format!("{name}.tex"));
        let text = std::fs::read_to_string(&tex).unwrap();
        let mut rows = 0;
        for (i, line) in text.lines().enumerate() {
            let Some(row) = line.strip_prefix("row ").and_then(|r| r.split(' ').next()) else {
                continue;
            };
            let f = sync.forward(&tex, i as u32 + 1).unwrap();
            let shows = |page: usize| page_text(&doc, page).contains(&format!("row {row} a"));
            assert!(
                shows(f.page),
                "row {row} is not on page {} but on {:?}",
                f.page + 1,
                (0..info.sync.len()).find(|&p| shows(p)).map(|p| p + 1)
            );
            let t = info.sync[f.page];
            let rects: Vec<_> = f.rects.iter().map(|r| t.rect(*r)).collect();
            let got = text_in(&doc, f.page, &rects);
            // The row before can be highlighted too: its end reads this
            // row's line, as SyncTeX records. And the last row's own box
            // is recorded with the line that ends the table.
            assert!(
                got.contains(&format!("row {row} a")) || got.contains(&format!("rot {row} x")),
                "row {row}: page {}: {got:?}",
                f.page + 1
            );
            rows += 1;
        }
        rows
    }

    /// Lines beside other lines: a forward search shows the line alone,
    /// not the box around everything beside it, and a double click on it
    /// leads back to it, even where SyncTeX recorded turned text before the
    /// turn.
    #[test]
    fn lines_beside_others_are_found_both_ways() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sync");
        let mut sync = Synctex::load(&dir.join("beside.synctex.gz")).unwrap();
        let tex = dir.join("beside.tex");
        let mut misled = 0;
        for line in (12..=19).chain(23..=26).chain(29..=32) {
            let f = sync.forward(&tex, line).unwrap();
            assert_eq!(f.page, usize::from(line > 20), "line {line}");
            let [r] = f.rects[..] else {
                panic!("line {line}: {:?}", f.rects);
            };
            assert!(r.h < 12.0 && r.w < 380.0, "line {line}: {r:?}");
            for i in 1..10 {
                let x = r.x + r.w * i as f32 / 10.0;
                let y = r.y + r.h / 2.0;
                if sync.raw_edit_line(f.page, x, y) != Some(line as c_int) {
                    misled += 1;
                }
                let back = sync.inverse(f.page, x, y);
                assert_eq!(back.map(|s| s.line), Some(line), "line {line} at {x},{y}");
            }
        }
        // SyncTeX's own search goes wrong here.
        assert!(misled > 5, "{misled}");
    }

    #[test]
    fn names_that_are_not_utf8_are_read_in_the_ansi_code_page() {
        let sync = with_inputs("/doc", &[b"/doc/main.tex", b"/doc/caf\xe9.tex"]);
        // Windows-1252 on the Windows CI machines.
        if cfg!(windows) && sync.inputs[1].name == "/doc/café.tex" {
            assert!(found(&sync, r"C:\doc\café.tex").is_some());
        }
        // The other names are read all the same.
        assert!(found(&sync, "/doc/main.tex").is_some());
    }

    #[test]
    fn gzip_reads_like_zlib() {
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;
        let gz = |data: &[u8]| {
            let mut e = GzEncoder::new(Vec::new(), Compression::default());
            e.write_all(data).unwrap();
            e.finish().unwrap()
        };
        let mut two = gz(b"one ");
        two.extend(gz(b"two"));
        assert_eq!(gunzip(&two, 100).unwrap(), b"one two");
        // What `synctex update` leaves: plain text after the member.
        let mut updated = gz(b"Content");
        updated.extend(b"Magnification:1000\nX Offset:0\n");
        assert_eq!(gunzip(&updated, 100).unwrap(), b"Content");
        let mut padded = gz(b"Content");
        padded.extend([0; 16]);
        assert_eq!(gunzip(&padded, 100).unwrap(), b"Content");
        // Cut short while LaTeX writes it, or too big.
        let whole = gz(&[b'x'; 1000]);
        assert!(gunzip(&whole[..whole.len() - 4], 2000).is_err());
        assert_eq!(gunzip(&whole, 1000).unwrap().len(), 1000);
        assert!(gunzip(&whole, 999).is_err());
    }

    fn assert_on_page(rects: &[(f32, f32, f32, f32)], page: crate::layout::PageSize, what: &str) {
        for &(x0, y0, x1, y1) in rects {
            assert!(
                x0 >= -2.0 && y0 >= -2.0 && x1 <= page.w + 2.0 && y1 <= page.h + 2.0,
                "{what}: {:?} is off the {}x{} page",
                (x0, y0, x1, y1),
                page.w,
                page.h
            );
        }
    }

    /// The words of a line of LaTeX, without commands and their short
    /// arguments (`\rotatebox{90}`, `\parbox{6cm}`).
    fn plain_words(line: &str) -> Vec<String> {
        let mut out = String::new();
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    while chars.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
                        chars.next();
                    }
                    let rest: String = chars.clone().take(8).collect();
                    if let Some(arg) = rest.strip_prefix('{')
                        && let Some(end) = arg.find('}')
                        && arg[..end]
                            .chars()
                            .all(|c| c.is_ascii_digit() || "-cm".contains(c))
                    {
                        for _ in 0..end + 2 {
                            chars.next();
                        }
                    }
                    out.push(' ');
                }
                '{' | '}' | '&' | '%' => out.push(' '),
                c => out.push(c),
            }
        }
        words(&out)
    }

    /// Turned boxes of graphicx and the sideways floats of rotating are
    /// found where they are shown, not where SyncTeX recorded them.
    #[test]
    fn turned_content_is_found_where_it_is_shown() {
        use crate::render::Renderer;
        let pdf = fixture("sync/rotated.pdf");
        let tex = fixture("sync/rotated.tex");
        let info = Renderer::open_file(&pdf).unwrap().info();
        let doc = mupdf::Document::open(pdf.to_str().unwrap()).unwrap();
        let mut sync = Synctex::load(&file_for(&pdf).unwrap()).unwrap();
        let text = std::fs::read_to_string(&tex).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let line_of = |needle: &str| lines.iter().position(|l| l.contains(needle)).unwrap() + 1;
        // (line, page, whether only one box is just the line): the last row
        // of a table also stands for the table, and a caption for its float.
        let cases = [
            // A one-line parbox turned left, a two-line one, one turned right.
            (line_of(r"\parbox{6cm}"), 0, false),
            (line_of(r"\parbox{5cm}{method"), 0, false),
            (line_of(r"\rotatebox{-90}"), 0, false),
            // Column heads turned in a table.
            (line_of(r"\rotatebox{90}{theorem"), 0, true),
            // The rows and caption of a sidewaystable, the text of a
            // sidewaysfigure.
            (line_of("matrix field tree"), 1, true),
            (line_of("point curve group"), 1, true),
            (line_of("lemma lemma group"), 1, true),
            (line_of(r"\caption{series"), 1, true),
            (line_of(r"\fbox{\parbox{12cm}"), 2, false),
        ];
        for (line, page, one_box) in cases {
            let what = format!("rotated.tex:{line}");
            let f = sync.forward(&tex, line as u32).unwrap();
            assert_eq!(f.page, page, "{what}");
            let t = info.sync[f.page];
            let rects: Vec<_> = f.rects.iter().map(|r| t.rect(*r)).collect();
            assert_on_page(&rects, info.page_sizes[f.page], &what);
            let want = plain_words(lines[line - 1]);
            let got = words(&text_in(&doc, f.page, &rects));
            let run = common_run(&want, &got);
            assert!(
                run + 1 >= want.len(),
                "{what}: {run} of {want:?} in {rects:?}: {got:?}"
            );
            let foreign = |got: &[String]| got.iter().filter(|w| !want.contains(w)).count();
            if one_box {
                let exact = rects.iter().any(|r| {
                    let got = words(&text_in(&doc, f.page, &[*r]));
                    // ("Table 1:" comes with the caption.)
                    common_run(&want, &got) + 1 >= want.len() && foreign(&got) * 3 <= got.len()
                });
                assert!(exact, "{what}: no box is just {want:?}: {rects:?}");
            } else {
                assert!(
                    foreign(&got) * 10 <= got.len(),
                    "{what}: {got:?} for {want:?}"
                );
            }
        }
    }

    /// References to form XObjects first or last in a vertical list made
    /// the parser free them twice: it crashed on the next query, or when
    /// the scanner was freed.
    #[test]
    fn form_references_are_harmless() {
        let pdf = fixture("sync/forms.pdf");
        let tex = fixture("sync/forms.tex");
        for _ in 0..3 {
            let mut sync = Synctex::load(&file_for(&pdf).unwrap()).unwrap();
            for needle in [
                "Some text",
                "Text after",
                "Text before",
                "two refs",
                "Last text",
            ] {
                let text = std::fs::read_to_string(&tex).unwrap();
                let line = text.lines().position(|l| l.contains(needle)).unwrap() + 1;
                let f = sync.forward(&tex, line as u32).unwrap();
                assert_eq!(f.page, 0);
                assert!(!f.rects.is_empty());
            }
            let mut found = 0;
            for y in (0..842).step_by(20) {
                for x in (0..595).step_by(40) {
                    found += usize::from(sync.inverse(0, x as f32, y as f32).is_some());
                }
            }
            assert!(found > 0);
        }
    }
}
