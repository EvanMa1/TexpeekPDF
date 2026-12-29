//! PDF rendering with MuPDF.
//!
//! [`Renderer`] wraps one open document and renders tiles from per-page display
//! lists. It has no threads or GUI types, so it can be tested directly.
//!
//! [`Worker`] runs a `Renderer` on a background thread. All MuPDF calls happen on
//! that thread; the GUI thread only exchanges plain messages and textures with it.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

use mupdf::device::NativeDevice;
use mupdf::pdf::{AnnotationFlags, PdfDocument, PdfObject, PdfPage};
use mupdf::text_page::{TextBlockType, TextCharFlags};
use mupdf::{
    ColorParams, Colorspace, Device, DisplayList, Document, IRect, LineCap, LineJoin, Matrix,
    MetadataName, Page, Pixmap, Quad, Rect, StrokeState, TextPageFlags,
};

use crate::home::Home;
use crate::layout::PageSize;
use crate::mention::{self, Index, Marks, Mention, Place};
use crate::outline;
use crate::paper::{LIGHT_INK, Look};
use crate::platform;
use crate::refer;
use crate::synctex::PageTransform;
use crate::text::{self, Glyph, Line, Link, LinkTo, PageContent};
use crate::tiles::{self, TileKey};
use crate::watch::{self, Command, Loaded, Purpose, Stamp};
use crate::words::Trouble;

/// How many page display lists to keep. A display list records a page's
/// drawing commands so that re-rendering it at another zoom or for another
/// tile skips parsing the page again.
const DISPLAY_LIST_CACHE: usize = 32;

/// How long there is nothing to draw until memory is given back: see [`rest`].
const REST: Duration = Duration::from_secs(3);
/// At most this many glyphs and links of a page are read: a broken PDF can
/// have any number.
const MAX_GLYPHS: usize = 200_000;
const MAX_LINKS: usize = 5_000;
/// How the address of a link begins that leads to a place with a name.
const PLACE: &str = "#nameddest=";
/// How many pixels a picture of a part of a page has at most, and how many
/// from one side to the other: a graphics card takes no wider one.
const MAX_PICTURE: f32 = 10_000_000.0;
const MAX_SIDE: f32 = 8_000.0;
/// A search stops after this many matches.
pub const MAX_HITS: usize = 20_000;
#[derive(Clone, Debug)]
pub struct DocInfo {
    pub page_sizes: Vec<PageSize>,
    /// For each page, how SyncTeX positions map onto it.
    pub sync: Vec<PageTransform>,
    /// And where these begin: the top left corner of its media box, in the
    /// coordinates of the PDF.
    pub corners: Vec<(f32, f32)>,
    pub title: Option<String>,
    pub outline: Vec<outline::Entry>,
}

/// Redraws RGB pixels light on dark: lightness is turned upside down and
/// hues are kept (the colors are inverted, then turned half way round the
/// color wheel), and white to black becomes `paper` to [`LIGHT_INK`].
/// Greys stay grey on grey paper; blue links stay blue, only lighter.
pub fn darken(pixels: &mut [u8], paper: [u8; 3]) {
    // CSS's invert(1) hue-rotate(180deg), in 1024ths. Each row adds up to
    // 1024, so greys map to greys.
    const M: [[i32; 3]; 3] = [[-588, 1464, 148], [436, 440, 148], [436, 1464, -876]];
    let ramp = |c: usize| -> [u8; 256] {
        let (paper, ink) = (paper[c] as i32, LIGHT_INK[c] as i32);
        std::array::from_fn(|v| (paper + (ink - paper) * v as i32 / 255) as u8)
    };
    let ramps = [ramp(0), ramp(1), ramp(2)];
    for px in pixels.as_chunks_mut::<3>().0 {
        let inv = [255 - px[0] as i32, 255 - px[1] as i32, 255 - px[2] as i32];
        for (c, row) in M.iter().enumerate() {
            let v = (row[0] * inv[0] + row[1] * inv[1] + row[2] * inv[2] + 512) >> 10;
            px[c] = ramps[c][v.clamp(0, 255) as usize];
        }
    }
}

/// The box around `q`, on a page with bounds `b`: in points from the top
/// left corner of the page.
fn quad_box(q: &Quad, b: Rect) -> egui::Rect {
    let xs = [q.ul.x, q.ur.x, q.ll.x, q.lr.x];
    let ys = [q.ul.y, q.ur.y, q.ll.y, q.lr.y];
    let min = |v: [f32; 4]| v.into_iter().fold(f32::INFINITY, f32::min);
    let max = |v: [f32; 4]| v.into_iter().fold(f32::NEG_INFINITY, f32::max);
    egui::Rect::from_min_max(
        egui::pos2(min(xs) - b.x0, min(ys) - b.y0),
        egui::pos2(max(xs) - b.x0, max(ys) - b.y0),
    )
}

/// Collects the boxes of what a page draws with lines and filled shapes.
/// MuPDF's text page leaves out those that are not closed or not level: the
/// branches of a tree, the curve in a plot.
struct Paths {
    found: Rc<RefCell<Vec<Rect>>>,
    /// The clips in force, the innermost, cut to those around it, last.
    clips: Vec<Rect>,
    /// What the boxes are measured with: the corners of a thick line would
    /// count for more than one sees.
    thin: StrokeState,
}

impl Paths {
    fn add(&mut self, path: &mupdf::Path, m: &Matrix) {
        if let (Ok(r), Some(clip)) = (path.bounds(&self.thin, m), self.clips.last()) {
            let r = r.intersect(clip);
            if r.is_valid() {
                self.found.borrow_mut().push(r);
            }
        }
    }

    fn clip(&mut self, r: Rect) {
        let r = self.clips.last().map_or(r, |clip| clip.intersect(&r));
        self.clips.push(r);
    }
}

#[allow(unused_variables)]
impl NativeDevice for Paths {
    fn fill_path(
        &mut self,
        path: &mupdf::Path,
        even_odd: bool,
        m: Matrix,
        cs: &Colorspace,
        color: &[f32],
        alpha: f32,
        cp: ColorParams,
    ) {
        self.add(path, &m);
    }

    fn stroke_path(
        &mut self,
        path: &mupdf::Path,
        stroke: &StrokeState,
        m: Matrix,
        cs: &Colorspace,
        color: &[f32],
        alpha: f32,
        cp: ColorParams,
    ) {
        self.add(path, &m);
    }

    fn clip_path(&mut self, path: &mupdf::Path, even_odd: bool, m: Matrix, scissor: Rect) {
        let r = path.bounds(&self.thin, &m).unwrap_or(scissor);
        self.clip(r);
    }

    fn clip_stroke_path(
        &mut self,
        path: &mupdf::Path,
        stroke: &StrokeState,
        m: Matrix,
        scissor: Rect,
    ) {
        self.clip(scissor);
    }

    fn clip_text(&mut self, text: &mupdf::Text, m: Matrix, scissor: Rect) {
        self.clip(scissor);
    }

    fn clip_stroke_text(
        &mut self,
        text: &mupdf::Text,
        stroke: &StrokeState,
        m: Matrix,
        scissor: Rect,
    ) {
        self.clip(scissor);
    }

    fn clip_image_mask(&mut self, image: &mupdf::Image, m: Matrix, scissor: Rect) {
        self.clip(scissor);
    }

    fn begin_mask(
        &mut self,
        area: Rect,
        luminosity: bool,
        cs: &Colorspace,
        color: &[f32],
        cp: ColorParams,
    ) {
        self.clip(area);
    }

    fn pop_clip(&mut self) {
        if self.clips.len() > 1 {
            self.clips.pop();
        }
    }
}

fn rect_box(r: Rect, b: Rect) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(r.x0.min(r.x1) - b.x0, r.y0.min(r.y1) - b.y0),
        egui::pos2(r.x0.max(r.x1) - b.x0, r.y0.max(r.y1) - b.y0),
    )
}

/// An RGB image, 3 bytes per pixel, rows packed without padding.
#[derive(Clone, Debug)]
pub struct RgbImage {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// An annotation of a PDF, for a program that has to know its own.
pub struct Annotation(PdfObject);

impl Annotation {
    /// Whether the PDF says anything of it under a key such as `Contents`.
    pub fn has(&self, key: &str) -> bool {
        matches!(self.0.get_dict(key), Ok(Some(_)))
    }

    /// What it says there, if that is a text, as under `NM`, or a name, as
    /// under `Subtype`.
    pub fn text(&self, key: &str) -> Option<String> {
        let value = self.0.get_dict(key).ok()??;
        if value.is_string().ok()? {
            return value.as_string().ok();
        }
        let name = value.is_name().ok()?.then(|| value.as_name().ok())??;
        Some(String::from_utf8_lossy(&name).into_owned())
    }
}

/// Says whether an annotation is one that is not to be drawn.
pub type IsHidden = fn(&Annotation) -> bool;

/// Marks those annotations of a page as hidden, in memory and not in the file.
/// Where that fails, the page is drawn as it is.
fn hide(page: &Page, is_hidden: IsHidden) {
    let Ok(page) = PdfPage::try_from(page.clone()) else {
        return;
    };
    for mut annotation in page.annotations() {
        if is_hidden(&Annotation(annotation.object()))
            && let Ok(flags) = annotation.flags()
        {
            let _ = annotation.set_flags(flags | AnnotationFlags::IS_HIDDEN);
        }
    }
}

pub struct Renderer {
    doc: Document,
    /// Which annotations are left out of the pages, if any are.
    hidden: Option<IsHidden>,
    /// Page bounds in points; `x0`/`y0` is usually 0 but not always.
    bounds: Vec<Rect>,
    sync: Vec<PageTransform>,
    corners: Vec<(f32, f32)>,
    lists: HashMap<u32, DisplayList>,
    /// Pages in `lists`, least recently used first.
    lru: VecDeque<u32>,
}

/// How SyncTeX positions map onto a page with bounds `b`. TeX places things
/// relative to the top left corner of the media box, unrotated; the page is
/// shown from the top left corner of its crop box, rotated as the PDF says.
/// That corner of the media box comes with it.
pub fn sync_transform(page: Page, b: Rect) -> (PageTransform, (f32, f32)) {
    let shift = PageTransform {
        e: -b.x0,
        f: -b.y0,
        ..PageTransform::IDENTITY
    };
    let shift = (shift, (0.0, b.y1));
    let Ok(page) = PdfPage::try_from(page) else {
        return shift;
    };
    let (Ok(m), Ok(ctm)) = (page.media_box(), page.ctm()) else {
        return shift;
    };
    let valid =
        [m.x0, m.y0, m.x1, m.y1].iter().all(|v| v.is_finite()) && m.x1 > m.x0 && m.y1 > m.y0;
    if !valid {
        return shift;
    }
    let (x0, x1) = (m.x0.min(m.x1), m.x0.max(m.x1));
    let (y0, y1) = (m.y0.min(m.y1), m.y0.max(m.y1));
    let transform = PageTransform::for_pdf_page(
        [x0, y0, x1, y1],
        [ctm.a, ctm.b, ctm.c, ctm.d, ctm.e, ctm.f],
        (b.x0, b.y0),
    );
    (transform, (x0, y1))
}

impl Renderer {
    /// Opens a PDF from memory. Reading the file into memory first (instead of
    /// letting MuPDF open it) means we never hold the file open, so LaTeX can
    /// always overwrite it. That matters on Windows, where an open file can't
    /// be replaced.
    pub fn open_bytes(bytes: &[u8]) -> Result<Renderer, Trouble> {
        if bytes.is_empty() {
            return Err(Trouble::EmptyFile);
        }
        let doc = Document::from_bytes(bytes, "application/pdf").map_err(|e| e.to_string())?;
        if doc.needs_password().map_err(|e| e.to_string())? {
            return Err(Trouble::Password);
        }
        let count = doc.page_count().map_err(|e| e.to_string())?;
        if count <= 0 {
            return Err(Trouble::NoPages);
        }
        let mut bounds = Vec::with_capacity(count as usize);
        let mut sync = Vec::with_capacity(count as usize);
        let mut corners = Vec::with_capacity(count as usize);
        for i in 0..count {
            let page = doc
                .load_page(i)
                .map_err(|e| format!("page {}: {e}", i + 1))?;
            let b = page.bounds().map_err(|e| format!("page {}: {e}", i + 1))?;
            // A broken page box would make every later calculation meaningless.
            let w = b.x1 - b.x0;
            let h = b.y1 - b.y0;
            if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
                return Err(Trouble::PageSize(i as usize));
            }
            let (transform, corner) = sync_transform(page, b);
            sync.push(transform);
            corners.push(corner);
            bounds.push(b);
        }
        Ok(Renderer {
            doc,
            hidden: None,
            bounds,
            sync,
            corners,
            lists: HashMap::new(),
            lru: VecDeque::new(),
        })
    }

    #[cfg(test)]
    pub fn open_file(path: &std::path::Path) -> Result<Renderer, Trouble> {
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        Renderer::open_bytes(&bytes)
    }

    #[cfg(test)]
    pub fn page_count(&self) -> usize {
        self.bounds.len()
    }

    pub fn info(&self) -> DocInfo {
        let page_sizes = self
            .bounds
            .iter()
            .map(|b| PageSize {
                w: b.x1 - b.x0,
                h: b.y1 - b.y0,
            })
            .collect();
        let title = self
            .doc
            .metadata(MetadataName::Title)
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        DocInfo {
            page_sizes,
            sync: self.sync.clone(),
            corners: self.corners.clone(),
            title,
            outline: outline::read(&self.doc, &self.bounds),
        }
    }

    /// What the pages are called in the PDF, as `iv` or `S-3`: their numbers
    /// if it says nothing.
    fn labels(&self) -> Vec<String> {
        let pdf = PdfDocument::try_from(self.doc.clone());
        let label = |page: usize| {
            let label = pdf.as_ref().ok()?.page_label(page).ok()?;
            (!label.is_empty()).then_some(label)
        };
        (0..self.bounds.len())
            .map(|page| label(page).unwrap_or_else(|| (page + 1).to_string()))
            .collect()
    }

    fn display_list(&mut self, page: u32) -> Result<&DisplayList, String> {
        if self.lists.contains_key(&page) {
            if let Some(pos) = self.lru.iter().position(|&p| p == page) {
                self.lru.remove(pos);
            }
        } else {
            let p = self.doc.load_page(page as i32).map_err(|e| e.to_string())?;
            if let Some(is_hidden) = self.hidden {
                hide(&p, is_hidden);
            }
            let list = p.to_display_list(true).map_err(|e| e.to_string())?;
            self.lists.insert(page, list);
            while self.lru.len() >= DISPLAY_LIST_CACHE {
                if let Some(old) = self.lru.pop_front() {
                    self.lists.remove(&old);
                }
            }
        }
        self.lru.push_back(page);
        Ok(&self.lists[&page])
    }

    /// Renders the tile (or thumbnail) described by `key`. `key.doc` is ignored.
    pub fn render(&mut self, key: TileKey) -> Result<RgbImage, String> {
        let b = *self
            .bounds
            .get(key.page as usize)
            .ok_or_else(|| format!("no page {}", key.page + 1))?;
        let (w_pt, h_pt) = (b.x1 - b.x0, b.y1 - b.y0);
        let scale = if key.is_thumb() {
            tiles::thumb_scale(w_pt, h_pt)
        } else {
            tiles::scale_from_key(key.scale)
        };
        let (page_w, page_h) = tiles::page_px(w_pt, h_pt, scale);
        let r = if key.is_thumb() {
            tiles::PxRect {
                x0: 0,
                y0: 0,
                x1: page_w,
                y1: page_h,
            }
        } else {
            tiles::tile_rect(key.tx, key.ty, page_w, page_h)
        };
        if r.is_empty() {
            return Err(format!("tile {:?} is outside the page", (key.tx, key.ty)));
        }
        self.draw(key.page, b, scale, r, key.dark)
    }

    /// Draws a part of a page, in points from its top left corner, with
    /// `scale` pixels a point, or fewer if it would be too large.
    pub fn picture(
        &mut self,
        page: u32,
        part: egui::Rect,
        scale: f32,
        look: Look,
    ) -> Result<RgbImage, String> {
        let b = *self
            .bounds
            .get(page as usize)
            .ok_or_else(|| format!("no page {}", page + 1))?;
        let whole = egui::vec2(b.x1 - b.x0, b.y1 - b.y0);
        let on_page = part.intersect(egui::Rect::from_min_size(egui::Pos2::ZERO, whole));
        let is_scale = scale.is_finite() && scale > 0.0;
        if !is_scale || part.any_nan() || !on_page.is_positive() {
            return Err("there is nothing to draw".into());
        }
        let most = (MAX_PICTURE / on_page.area()).sqrt();
        let scale = scale.min(most).min(MAX_SIDE / on_page.size().max_elem());
        let (w, h) = tiles::page_px(whole.x, whole.y, scale);
        let r = tiles::PxRect {
            x0: (on_page.min.x * scale).floor() as i32,
            y0: (on_page.min.y * scale).floor() as i32,
            x1: ((on_page.max.x * scale).ceil() as i32).min(w),
            y1: ((on_page.max.y * scale).ceil() as i32).min(h),
        };
        let mut picture = self.draw(page, b, scale, r, look.rendered_dark())?;
        if look.tint() != Look::WHITE.paper {
            // Tiles get this only on screen.
            let pixels = picture.pixels.as_chunks_mut::<3>().0;
            pixels.iter_mut().for_each(|p| *p = look.tinted(*p));
        }
        Ok(picture)
    }

    /// Renders pixels `r` of page `page`, whose bounds are `b`, at `scale`.
    fn draw(
        &mut self,
        page: u32,
        b: Rect,
        scale: f32,
        r: tiles::PxRect,
        dark: Option<[u8; 3]>,
    ) -> Result<RgbImage, String> {
        // Page space -> device pixels: move the page's top-left corner to the
        // origin, then scale. The pixmap covers only these pixels, so the
        // draw device clips everything else.
        let mut ctm = Matrix::new_scale(scale, scale);
        ctm.pre_translate(-b.x0, -b.y0);

        let list = self.display_list(page)?;
        let mut pixmap = Pixmap::new_with_rect(
            &Colorspace::device_rgb(),
            IRect::new(r.x0, r.y0, r.x1, r.y1),
            false,
        )
        .map_err(|e| e.to_string())?;
        pixmap.clear_with(255).map_err(|e| e.to_string())?;
        {
            let device = Device::from_pixmap(&pixmap).map_err(|e| e.to_string())?;
            let area = Rect::new(r.x0 as f32, r.y0 as f32, r.x1 as f32, r.y1 as f32);
            list.run(&device, &ctm, area).map_err(|e| e.to_string())?;
            // Dropping the device closes it, which flushes pending drawing.
        }

        let width = r.width() as usize;
        let height = r.height() as usize;
        let n = pixmap.n() as usize;
        if n != 3 {
            return Err(format!("unexpected pixmap with {n} components"));
        }
        let stride = pixmap.stride() as usize;
        let samples = pixmap.samples();
        let row = width * 3;
        if stride < row || samples.len() < stride * (height - 1) + row {
            return Err("pixmap is smaller than expected".into());
        }
        let mut pixels = Vec::with_capacity(row * height);
        for y in 0..height {
            pixels.extend_from_slice(&samples[y * stride..y * stride + row]);
        }
        if let Some(paper) = dark {
            darken(&mut pixels, paper);
        }
        Ok(RgbImage {
            width,
            height,
            pixels,
        })
    }

    /// The text of a page, in reading order.
    pub fn content(&self, page: u32) -> Result<PageContent, String> {
        let b = *self
            .bounds
            .get(page as usize)
            .ok_or_else(|| format!("no page {}", page + 1))?;
        let p = self.doc.load_page(page as i32).map_err(|e| e.to_string())?;
        page_content(&p, b)
    }

    /// The boxes of the lines and shapes on a page, `b` being that of the
    /// page.
    fn paths(&self, page: u32, b: Rect) -> Result<Vec<egui::Rect>, mupdf::Error> {
        let found = Rc::new(RefCell::new(Vec::new()));
        let butt = LineCap::Butt;
        let thin = StrokeState::new(butt, butt, butt, LineJoin::Bevel, 0.01, 1.0, 0.0, &[])?;
        let device = Device::from_native(Paths {
            found: found.clone(),
            clips: vec![b],
            thin,
        })?;
        let page = self.doc.load_page(page as i32)?;
        page.run_contents(&device, &Matrix::IDENTITY)?;
        let found = found.borrow();
        Ok(found.iter().map(|r| rect_box(*r, b)).collect())
    }

    /// The boxes of the pictures and of what is drawn on a page.
    pub fn drawn(&self, page: u32) -> Vec<egui::Rect> {
        let Some(&b) = self.bounds.get(page as usize) else {
            return Vec::new();
        };
        let flags =
            TextPageFlags::CLIP | TextPageFlags::PRESERVE_IMAGES | TextPageFlags::COLLECT_VECTORS;
        let text = self
            .doc
            .load_page(page as i32)
            .and_then(|p| p.to_text_page(flags));
        let Ok(text) = text else { return Vec::new() };
        text.blocks()
            .filter(|b| b.r#type() != TextBlockType::Text)
            .map(|block| rect_box(block.bounds(), b))
            .chain(self.paths(page, b).unwrap_or_default())
            .collect()
    }

    /// What a link with the words `text` in it to the place `to`, which is
    /// called `name`, refers to.
    pub fn refer(&self, to: outline::Target, name: &str, text: &str) -> Option<refer::Found> {
        let b = self.bounds.get(to.page)?;
        let page = to.page as u32;
        let content = self.content(page).ok()?;
        let scene = refer::Scene {
            size: egui::vec2(b.x1 - b.x0, b.y1 - b.y0),
            lines: &content.lines,
            drawn: &self.drawn(page),
        };
        refer::find(&scene, to.x, to.y, name, text)
    }

    /// What is on a page that can be mentioned elsewhere.
    pub fn marks(&self, page: u32) -> Marks {
        let bounds = self.bounds.get(page as usize);
        let (Some(b), Ok(content)) = (bounds, self.content(page)) else {
            return Marks::default();
        };
        Marks::of(&refer::Scene {
            size: egui::vec2(b.x1 - b.x0, b.y1 - b.y0),
            lines: &content.lines,
            drawn: &[],
        })
    }

    /// What is at the place of something mentioned in the text: None if it is
    /// not what it was taken for.
    pub fn mentioned(
        &self,
        place: Place,
        mention: &Mention,
    ) -> Option<(outline::Target, refer::Found)> {
        let number = place.number;
        // Where LaTeX would put the place, and what it would call it.
        let (at, name) = match mention.kind {
            mention::Kind::Entry => (number.left_top(), "cite."),
            mention::Kind::Equation => (number.center_top() - egui::vec2(0.0, 0.5), "equation."),
        };
        let to = outline::Target {
            page: place.page,
            x: Some(at.x),
            y: Some(at.y),
        };
        let found = self.refer(to, &format!("{name}{}", mention.label), &mention.label)?;
        // There is more to an equation than its number.
        let is_whole = found.whole.width() > 1.5 * number.width();
        (found.mark.is_some() && is_whole).then_some((to, found))
    }

    /// Where the place is that is called `name`.
    fn place(&self, name: &str) -> Option<outline::Target> {
        // See `links`.
        let read = std::panic::AssertUnwindSafe(|| {
            let to = self.doc.resolve_link(&format!("{PLACE}{name}"));
            outline::target_of(to.ok()??, &self.bounds)
        });
        std::panic::catch_unwind(read).ok()?
    }

    /// The links on a page. They are there at once, while its text and its
    /// picture can take seconds.
    pub fn links(&self, page: u32) -> Vec<Link> {
        let mut links = Vec::new();
        let Some(&b) = self.bounds.get(page as usize) else {
            return links;
        };
        let page = self.doc.load_page(page as i32);
        let Ok(found) = page.and_then(|p| p.links()) else {
            return links;
        };
        // MuPDF's bindings panic on a link whose destination cannot be
        // worked out: the links before it are kept.
        let read = std::panic::AssertUnwindSafe(|| {
            for l in found.take(MAX_LINKS) {
                let rect = rect_box(l.bounds, b);
                let to = match l.dest {
                    Some(d) => outline::target_of(d, &self.bounds).map(LinkTo::Place),
                    None => Some(LinkTo::Uri(l.uri.clone())),
                };
                if let (Some(to), true) = (to, rect.is_finite() && rect.is_positive()) {
                    let name = l.uri.strip_prefix(PLACE).unwrap_or("").to_owned();
                    links.push(Link { rect, to, name });
                }
            }
        });
        let _ = std::panic::catch_unwind(read);
        links
    }

    /// Where `needle` is on a page: for each match its boxes, one per line
    /// it is on (see [`text::find`]).
    pub fn search(&self, page: u32, needle: &str) -> Result<Vec<Vec<egui::Rect>>, String> {
        let b = *self
            .bounds
            .get(page as usize)
            .ok_or_else(|| format!("no page {}", page + 1))?;
        let p = self.doc.load_page(page as i32).map_err(|e| e.to_string())?;
        Ok(text::find(&text_lines(&p, b)?, needle, MAX_HITS))
    }
}

/// The text of a page with bounds `b`.
pub fn page_content(p: &Page, b: Rect) -> Result<PageContent, String> {
    let lines = text_lines(p, b)?;
    Ok(PageContent { lines })
}

/// The text of page `p`, whose bounds are `b`, in reading order. Not what
/// is cut off, by the edge of the page or around an included figure.
fn text_lines(p: &Page, b: Rect) -> Result<Vec<Line>, String> {
    let text = p
        .to_text_page(TextPageFlags::CLIP)
        .map_err(|e| e.to_string())?;
    let mut lines: Vec<Line> = Vec::new();
    // The places of spaces that MuPDF put into gaps, for each line.
    let mut gaps: Vec<Vec<usize>> = Vec::new();
    let mut count = 0;
    for block in text.blocks() {
        let first = lines.len();
        for line in block.lines() {
            let mut sizes: Vec<f32> = Vec::new();
            let mut glyphs: Vec<Glyph> = Vec::new();
            let mut spaces: Vec<usize> = Vec::new();
            let mut ahead = egui::Vec2::ZERO;
            // Letters and digits: how many are in a typewriter font, and how
            // wide each one is.
            let mut typed = 0;
            let mut widths: Vec<(char, f32)> = Vec::new();
            // How many characters are bold before the first that is not.
            let mut label = None;
            for c in line.chars() {
                let quad = c.quad();
                let rect = quad_box(&quad, b);
                // The bullet of LaTeX's lists, if its font is a bitmap one,
                // which does not say what its characters are.
                let ch = c.char().map(|c| if c == '\u{88}' { '•' } else { c });
                let Some(ch) = ch.filter(|c| !c.is_control()) else {
                    continue;
                };
                if !rect.is_finite() {
                    continue;
                }
                let is_gap = ch == ' ' && c.flags().contains(TextCharFlags::SYNTHETIC);
                if is_gap {
                    spaces.push(glyphs.len());
                }
                let font = c.font();
                let along = egui::vec2(quad.ur.x - quad.ul.x, quad.ur.y - quad.ul.y);
                if ch.is_ascii_alphanumeric() {
                    widths.push((ch, along.length()));
                    if font.as_ref().is_some_and(|f| f.is_monospaced()) {
                        typed += 1;
                    }
                }
                if label.is_none() && ch != ' ' && !font.is_some_and(|f| f.is_bold()) {
                    label = Some(glyphs.len());
                }
                // A gap goes up or down to letters that are raised or lowered.
                if !is_gap {
                    ahead += along;
                }
                sizes.push(c.size());
                glyphs.push(Glyph { c: ch, rect });
            }
            sizes.sort_by(f32::total_cmp);
            let size = sizes.get(sizes.len() / 2).copied().unwrap_or(0.0);
            let rect = rect_box(line.bounds(), b);
            if glyphs.is_empty() || !rect.is_finite() || count + glyphs.len() > MAX_GLYPHS {
                continue;
            }
            count += glyphs.len();
            let shown = glyphs.iter().filter(|g| !g.c.is_whitespace()).count();
            // A bitmap font does not say that it is a typewriter one.
            if typed == 0 && text::is_even(&widths) {
                typed = widths.len();
            }
            lines.push(Line {
                rect,
                dir: text::direction(ahead, &glyphs, size),
                mono: 2 * typed > shown,
                cjk: false,
                glyphs,
                size,
                ends_block: false,
            });
            // The gap after the bold label of an item is one that is meant.
            spaces.retain(|&i| Some(i + 1) != label);
            gaps.push(spaces);
        }
        if lines.len() > first
            && let Some(last) = lines.last_mut()
        {
            last.ends_block = true;
        }
    }
    text::set_paragraphs(&mut lines, &gaps, b.x1 - b.x0);
    Ok(lines)
}

/// What it is that refers to something.
#[derive(Clone, Debug, PartialEq)]
pub enum Question {
    /// A link that leads to the place `to`, which is called `name`; `text`
    /// are the words of the link.
    Link {
        to: outline::Target,
        name: String,
        text: String,
    },
    /// A number in the text on page `page`. To answer this, all pages are
    /// looked through once.
    Mention { page: usize, mention: Mention },
}

/// Messages to the render thread, from the GUI thread and the file thread.
pub enum Request {
    /// Load `path` as document number `doc`. Replaces the current document.
    Open { doc: u64, path: PathBuf },
    /// Load document `doc` from its file again now, even if the file looks
    /// unchanged or incomplete.
    Reload { doc: u64 },
    /// Which annotations are left out of the pages, from now on and in any
    /// document. What was drawn already stays until the next `Reload`.
    Hide(Option<IsHidden>),
    /// A picture of a part of a page of the document there is, in points from
    /// the page's top left corner, with `scale` pixels a point.
    Picture {
        id: u64,
        page: u32,
        part: egui::Rect,
        scale: f32,
        look: Look,
    },
    /// The tiles the GUI wants, most important first. Replaces any earlier
    /// list. `received` lists tiles the GUI got since its last `Want`.
    Want {
        doc: u64,
        keys: Vec<TileKey>,
        received: Vec<TileKey>,
    },
    /// The links of a page of document `doc`, answered before anything else,
    /// and its text.
    Content { doc: u64, page: u32 },
    /// What the pages of document `doc` are called.
    Labels { doc: u64 },
    /// Look for `needle` on every page of document `doc`: from page `from`
    /// to the end, then from the start. Replaces any earlier search; an
    /// empty needle only ends it.
    Search {
        doc: u64,
        id: u64,
        needle: String,
        from: u32,
    },
    /// What something on the pages of document `doc` refers to, for the
    /// pointer that rests on it. Replaces the last one.
    Refer { doc: u64, id: u64, what: Question },
    /// The same for something that is shown already, of a version before
    /// `doc`: where it is now.
    ReferAgain { doc: u64, id: u64, what: Question },
    /// The file thread read a file.
    Loaded(Loaded),
    /// Nobody is there any more to show the document to: end.
    Quit,
}

/// Messages from the render thread to the GUI thread.
pub enum Reply {
    Opened {
        doc: u64,
        path: PathBuf,
        info: DocInfo,
    },
    OpenFailed {
        doc: u64,
        error: Trouble,
    },
    /// Document `old` was loaded again from its file, as document `doc`.
    Reloaded {
        old: u64,
        doc: u64,
        info: DocInfo,
    },
    /// A reload the GUI asked for failed; document `doc` stays.
    ReloadFailed {
        doc: u64,
        error: Trouble,
    },
    Tile {
        key: TileKey,
        texture: egui::TextureHandle,
    },
    /// This tile cannot be rendered: it will not come.
    Broken {
        key: TileKey,
    },
    Content {
        doc: u64,
        page: u32,
        content: Arc<PageContent>,
    },
    Labels {
        doc: u64,
        labels: Vec<String>,
    },
    Links {
        doc: u64,
        page: u32,
        links: Vec<Link>,
    },
    /// What search `id` found on a page: for each match its boxes, in
    /// points from the page's top left corner.
    Found {
        id: u64,
        page: u32,
        hits: Vec<Vec<egui::Rect>>,
    },
    /// Search `id` has been through every page, or found [`MAX_HITS`].
    SearchDone {
        id: u64,
    },
    /// The answer to a `Picture`, None if there is nothing to draw.
    Picture {
        id: u64,
        picture: Option<egui::ColorImage>,
    },
    /// The answer to the request `id` of what something refers to: the place,
    /// None if there is none or it is not certain which, and what is there,
    /// None if that is nothing in particular.
    Refer {
        id: u64,
        to: Option<outline::Target>,
        found: Option<refer::Found>,
    },
}

pub struct Worker {
    tx: Sender<Request>,
    rx: Receiver<Reply>,
    /// Source of document numbers, shared with the render thread, which
    /// numbers reloaded documents itself.
    ids: Arc<AtomicU64>,
}

impl Worker {
    /// Starts the render thread and the file thread. `home` is the window to
    /// wake when a result is ready; textures are uploaded through its context.
    /// `ids` is where the numbers of documents come from: all workers have
    /// to share it, as tiles are kept by the number of their document.
    pub fn spawn(home: Home, ids: Arc<AtomicU64>) -> Worker {
        let (req_tx, req_rx) = mpsc::channel();
        let (rep_tx, rep_rx) = mpsc::channel();
        let thread_ids = ids.clone();
        let to_render = req_tx.clone();
        let files = watch::spawn(move |loaded| to_render.send(Request::Loaded(loaded)).is_ok());
        thread::Builder::new()
            .name("texpeek-render".into())
            .spawn(move || worker_main(home, req_rx, rep_tx, files, thread_ids))
            .expect("failed to start the render thread");
        Worker {
            tx: req_tx,
            rx: rep_rx,
            ids,
        }
    }

    /// A number for a new document, never used before.
    pub fn new_doc_id(&self) -> u64 {
        self.ids.fetch_add(1, Ordering::Relaxed)
    }

    pub fn send(&self, req: Request) {
        // If the render thread is gone there is nothing useful to do; the GUI
        // keeps working and simply shows no new pages.
        let _ = self.tx.send(req);
    }

    pub fn try_recv(&self) -> Option<Reply> {
        self.rx.try_recv().ok()
    }
}

impl Drop for Worker {
    /// Ends both threads, without waiting for them: they may be in the
    /// middle of a slow page, or of a read from a drive that hangs, and end
    /// after that. Dropping `tx` would not do, as the file thread has a
    /// sender of the same channel, and waits for the render thread's.
    fn drop(&mut self) {
        let _ = self.tx.send(Request::Quit);
    }
}

struct WorkerState {
    /// The current document and its number.
    current: Option<(u64, Renderer)>,
    hidden: Option<IsHidden>,
    queue: VecDeque<TileKey>,
    /// Tiles sent to the GUI that it has not confirmed yet. They are left out
    /// of new `Want` lists that were computed before the tile arrived.
    unconfirmed: HashSet<TileKey>,
    /// Tiles that failed to render; not retried for this document.
    failed: HashSet<TileKey>,
    files: Sender<Command>,
    ids: Arc<AtomicU64>,
    /// A document that could not be opened while no other was shown: its
    /// file is watched, as LaTeX may not have written it yet, and the first
    /// version that opens is shown.
    pending: Option<u64>,
    /// What the pointer rests on, with the number of the request.
    refer: Option<(u64, Question)>,
    /// What is to be found again.
    again: VecDeque<(u64, Question)>,
    /// What the pages have that can be mentioned, as far as they have been
    /// looked through, and all of it once that is done. Empty until the first
    /// number is asked about.
    marks: Vec<Marks>,
    index: Option<Index>,
    /// The pages whose text is asked for, the last one first:
    /// where the reader is now, not what was scrolled past.
    contents: Vec<u32>,
    /// The pictures of parts of pages that are asked for: the number of each,
    /// the page, the part of it, its scale and its colors.
    pictures: VecDeque<(u64, u32, egui::Rect, f32, Look)>,
    /// The search under way, a page at a time between tiles.
    search: Option<SearchJob>,
}

struct SearchJob {
    doc: u64,
    id: u64,
    needle: String,
    /// The pages still to go through, in order.
    pages: VecDeque<u32>,
    found: usize,
}

impl WorkerState {
    /// A part of a page, if that can be drawn.
    fn picture(
        &mut self,
        page: u32,
        part: egui::Rect,
        scale: f32,
        look: Look,
    ) -> Option<egui::ColorImage> {
        let (_, renderer) = self.current.as_mut()?;
        let img = renderer.picture(page, part, scale, look).ok()?;
        let size = [img.width, img.height];
        Some(egui::ColorImage::from_rgb(size, &img.pixels))
    }

    /// Whether the pages are being looked through for what can be mentioned.
    fn is_indexing(&self) -> bool {
        !self.marks.is_empty() && self.index.is_none()
    }

    /// Looks through the next page for what can be mentioned.
    fn look_through_a_page(&mut self) {
        let Some((_, renderer)) = self.current.as_ref().filter(|_| self.index.is_none()) else {
            return;
        };
        let count = renderer.bounds.len();
        if self.marks.len() < count {
            // A page that cannot be read has nothing on it.
            self.marks.push(renderer.marks(self.marks.len() as u32));
        }
        if self.marks.len() >= count {
            self.index = Some(Index::new(&std::mem::take(&mut self.marks)));
        }
    }

    /// The answer to what is asked first, if it can be given already.
    fn answer(&mut self) -> Option<Reply> {
        let is_again = self.refer.is_none();
        let (_, what) = self.refer.as_ref().or(self.again.front())?;
        if let Question::Mention { .. } = what {
            // A page at a time, and a tile after each.
            self.look_through_a_page();
            self.index.as_ref()?;
        }
        let (id, what) = self.refer.take().or_else(|| self.again.pop_front())?;
        let (_, renderer) = self.current.as_ref()?;
        let (to, found) = match what {
            Question::Link { to, name, text } => {
                let to = match is_again && !name.is_empty() {
                    true => renderer.place(&name),
                    false => Some(to),
                };
                (to, to.and_then(|to| renderer.refer(to, &name, &text)))
            }
            Question::Mention { page, mention } => {
                let place = self.index.as_ref()?.find(page, &mention);
                let found = place.and_then(|place| renderer.mentioned(place, &mention));
                found.unzip()
            }
        };
        Some(Reply::Refer { id, to, found })
    }

    /// Makes `renderer`, opened from `bytes`, the current document, forgets
    /// the old one's work and has the file thread watch the new one's file.
    fn switch_to(
        &mut self,
        doc: u64,
        renderer: Renderer,
        path: PathBuf,
        bytes: &[u8],
        stamp: Option<Stamp>,
    ) {
        self.queue.clear();
        self.unconfirmed.clear();
        self.failed.clear();
        self.refer = None;
        self.again.clear();
        self.marks.clear();
        self.index = None;
        self.contents.clear();
        self.search = None;
        let hidden = self.hidden;
        self.current = Some((doc, Renderer { hidden, ..renderer }));
        self.pending = None;
        let digest = watch::tail_digest(bytes);
        let _ = self.files.send(Command::Watch {
            doc,
            path,
            stamp,
            digest,
        });
    }
}

fn worker_main(
    home: Home,
    rx: Receiver<Request>,
    tx: Sender<Reply>,
    files: Sender<Command>,
    ids: Arc<AtomicU64>,
) {
    let mut st = WorkerState {
        current: None,
        hidden: None,
        queue: VecDeque::new(),
        unconfirmed: HashSet::new(),
        failed: HashSet::new(),
        files,
        ids,
        pending: None,
        refer: None,
        again: VecDeque::new(),
        marks: Vec::new(),
        index: None,
        contents: Vec::new(),
        pictures: VecDeque::new(),
        search: None,
    };
    loop {
        // Block only when there is nothing to render or to look for.
        let idle = st.queue.is_empty()
            && st.refer.is_none()
            && st.again.is_empty()
            && !st.is_indexing()
            && st.contents.is_empty()
            && st.pictures.is_empty()
            && st.search.is_none();
        if idle {
            let next = match rx.recv_timeout(REST) {
                Err(RecvTimeoutError::Timeout) => {
                    rest();
                    rx.recv().ok()
                }
                next => next.ok(),
            };
            match next {
                Some(Request::Quit) | None => return,
                Some(req) => handle_request(&mut st, req, &tx, &home),
            }
        }
        // Apply every queued request before rendering, so stale work is skipped.
        loop {
            match rx.try_recv() {
                Ok(Request::Quit) | Err(TryRecvError::Disconnected) => return,
                Ok(req) => handle_request(&mut st, req, &tx, &home),
                Err(TryRecvError::Empty) => break,
            }
        }
        // What the reader points at is quick, and waited for. Then tiles,
        // then what can be pointed at: a search goes on while nothing else
        // is waiting.
        if let Some(reply) = st.answer() {
            if tx.send(reply).is_err() {
                return;
            }
            home.wake();
            // The reader may have gone on since.
            continue;
        }
        let Some(key) = st.queue.pop_front() else {
            let sent = if !st.contents.is_empty() {
                send_content(&mut st, &tx)
            } else if let Some((id, page, part, scale, look)) = st.pictures.pop_front() {
                let picture = st.picture(page, part, scale, look);
                tx.send(Reply::Picture { id, picture }).is_ok()
            } else if st.search.is_some() {
                search_a_page(&mut st, &tx)
            } else {
                // Begun for a number that the pointer has left since: it is
                // likely to rest on another one.
                st.look_through_a_page();
                continue;
            };
            if !sent {
                return;
            }
            home.wake();
            continue;
        };
        let Some((doc, renderer)) = st.current.as_mut() else {
            continue;
        };
        if key.doc != *doc {
            continue;
        }
        match renderer.render(key) {
            Ok(img) => {
                let image = egui::ColorImage::from_rgb([img.width, img.height], &img.pixels);
                let name = format!(
                    "tile-{}-{}-{}-{}-{}",
                    key.doc, key.page, key.scale, key.tx, key.ty
                );
                let texture = home
                    .ctx()
                    .load_texture(name, image, egui::TextureOptions::LINEAR);
                st.unconfirmed.insert(key);
                if tx.send(Reply::Tile { key, texture }).is_err() {
                    return;
                }
                home.wake();
            }
            Err(e) => {
                eprintln!("texpeek: page {} failed to render: {e}", key.page + 1);
                st.failed.insert(key);
                if tx.send(Reply::Broken { key }).is_err() {
                    return;
                }
                home.wake();
            }
        }
    }
}

/// Gives back memory that is only of use while pages are being drawn.
///
/// MuPDF keeps the images on the pages, decoded, for the next time: of all
/// documents together up to 256 MB, which some ten pages of a scanned book
/// fill. Those not used for longest go until a quarter of that is left. The
/// images in view may be among them, and would have to be decoded again for
/// every tile if this was done while tiles are drawn.
fn rest() {
    const PERCENT: u32 = 25;
    // SAFETY: a `Context` is the pointer to that of this thread and nothing
    // else. If it becomes more than that, this does not compile. The store
    // has a lock of its own.
    unsafe {
        let ctx: *mut mupdf_sys::fz_context = std::mem::transmute(mupdf::Context::get());
        mupdf_sys::fz_shrink_store(ctx, PERCENT);
    }
    platform::give_back_memory();
}

/// Sends the text of the page asked for last. Returns false if the GUI is
/// gone.
fn send_content(st: &mut WorkerState, tx: &Sender<Reply>) -> bool {
    let (Some(page), Some((doc, renderer))) = (st.contents.pop(), &st.current) else {
        return true;
    };
    // A page that cannot be read has nothing to point at.
    let content = Arc::new(renderer.content(page).unwrap_or_default());
    let doc = *doc;
    tx.send(Reply::Content { doc, page, content }).is_ok()
}

/// Looks through the next page of the search under way and reports what
/// it found. Returns false if the GUI is gone.
fn search_a_page(st: &mut WorkerState, tx: &Sender<Reply>) -> bool {
    let Some(job) = st.search.as_mut() else {
        return true;
    };
    let renderer = st.current.as_ref().filter(|(d, _)| *d == job.doc);
    let (Some((_, renderer)), Some(page)) = (renderer, job.pages.pop_front()) else {
        let id = job.id;
        st.search = None;
        return tx.send(Reply::SearchDone { id }).is_ok();
    };
    // A page that cannot be read has no matches.
    let mut hits = renderer.search(page, &job.needle).unwrap_or_default();
    hits.truncate(MAX_HITS - job.found);
    job.found += hits.len();
    if job.found >= MAX_HITS {
        job.pages.clear();
    }
    let id = job.id;
    hits.is_empty() || tx.send(Reply::Found { id, page, hits }).is_ok()
}

fn handle_request(st: &mut WorkerState, req: Request, tx: &Sender<Reply>, home: &Home) {
    match req {
        Request::Content { doc, page } => {
            if let Some((_, renderer)) = st.current.as_ref().filter(|(d, _)| *d == doc) {
                let links = renderer.links(page);
                let _ = tx.send(Reply::Links { doc, page, links });
                home.wake();
                st.contents.push(page);
            }
        }
        Request::Labels { doc } => {
            if let Some((_, renderer)) = st.current.as_ref().filter(|(d, _)| *d == doc) {
                let labels = renderer.labels();
                let _ = tx.send(Reply::Labels { doc, labels });
                home.wake();
            }
        }
        Request::Search {
            doc,
            id,
            needle,
            from,
        } => {
            st.search = None;
            let Some((_, renderer)) = st.current.as_ref().filter(|(d, _)| *d == doc) else {
                return;
            };
            if needle.is_empty() {
                return;
            }
            let count = renderer.bounds.len() as u32;
            let from = from.min(count);
            st.search = Some(SearchJob {
                doc,
                id,
                needle,
                pages: (from..count).chain(0..from).collect(),
                found: 0,
            });
        }
        Request::Refer { doc, id, what } => {
            if st.current.as_ref().is_some_and(|(d, _)| *d == doc) {
                st.refer = Some((id, what));
            }
        }
        Request::ReferAgain { doc, id, what } => {
            if st.current.as_ref().is_some_and(|(d, _)| *d == doc) {
                st.again.push_back((id, what));
            }
        }
        // The file thread reads the file and answers with `Loaded`.
        Request::Open { doc, path } => {
            let _ = st.files.send(Command::Open { doc, path });
        }
        Request::Reload { doc } => {
            if st.current.as_ref().is_some_and(|(d, _)| *d == doc) {
                let _ = st.files.send(Command::Reload { doc });
            }
        }
        Request::Hide(which) => {
            st.hidden = which;
            if let Some((_, renderer)) = &mut st.current {
                renderer.hidden = which;
            }
        }
        Request::Picture {
            id,
            page,
            part,
            scale,
            look,
        } => st.pictures.push_back((id, page, part, scale, look)),
        Request::Want {
            doc,
            keys,
            received,
        } => {
            for k in &received {
                st.unconfirmed.remove(k);
            }
            if st.current.as_ref().map(|(d, _)| *d) != Some(doc) {
                return;
            }
            st.queue = keys
                .into_iter()
                .filter(|k| !st.unconfirmed.contains(k) && !st.failed.contains(k))
                .collect();
        }
        Request::Loaded(loaded) => {
            handle_loaded(st, loaded, tx);
            home.wake();
        }
        // The render thread has ended before it gets here.
        Request::Quit => {}
    }
}

/// Opens a file the file thread read. Requests are handled in order, so the
/// render thread switches to every document that opens, in the order the
/// GUI asked for them; on failure the current document stays.
fn handle_loaded(st: &mut WorkerState, loaded: Loaded, tx: &Sender<Reply>) {
    let Loaded {
        doc,
        path,
        purpose,
        result,
    } = loaded;
    let tried = result.as_ref().ok().and_then(|(_, stamp)| *stamp);
    let opened = result.map_err(Trouble::Other).and_then(|(bytes, stamp)| {
        let renderer = Renderer::open_bytes(&bytes)?;
        Ok((renderer, bytes, stamp))
    });
    if purpose == Purpose::Open {
        match opened {
            Ok((renderer, bytes, stamp)) => {
                let info = renderer.info();
                st.switch_to(doc, renderer, path.clone(), &bytes, stamp);
                let _ = tx.send(Reply::Opened { doc, path, info });
            }
            Err(error) => {
                // LaTeX may be writing it, or not have written it yet:
                // with nothing else to show, show it once it can be.
                if st.current.is_none() {
                    st.pending = Some(doc);
                    let _ = st.files.send(Command::Watch {
                        doc,
                        path: path.clone(),
                        stamp: tried,
                        digest: 0,
                    });
                }
                let _ = tx.send(Reply::OpenFailed { doc, error });
            }
        }
        return;
    }
    if st.current.is_none()
        && st.pending == Some(doc)
        && let Ok((renderer, bytes, stamp)) = opened
    {
        let info = renderer.info();
        st.switch_to(doc, renderer, path.clone(), &bytes, stamp);
        let _ = tx.send(Reply::Opened { doc, path, info });
        return;
    }
    // A reload of a document that has been replaced since is stale.
    if st.current.as_ref().map(|(d, _)| *d) != Some(doc) {
        return;
    }
    match opened {
        Ok((renderer, bytes, stamp)) => {
            let new = st.ids.fetch_add(1, Ordering::Relaxed);
            let info = renderer.info();
            st.switch_to(new, renderer, path, &bytes, stamp);
            let _ = tx.send(Reply::Reloaded {
                old: doc,
                doc: new,
                info,
            });
        }
        // The file thread will not try this version again; the document
        // stays. Only a reload the user asked for is reported.
        Err(error) => {
            if purpose == Purpose::ForcedReload {
                let _ = tx.send(Reply::ReloadFailed { doc, error });
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::paper::{GREEN, NIGHT};
    use crate::tiles::{TILE, page_px, scale_key, tile_rect, tiles_in};
    use std::path::Path;

    fn sample() -> Renderer {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sample.pdf");
        Renderer::open_file(&path).expect("open sample.pdf")
    }

    fn key(page: u32, scale: f32, tx: u32, ty: u32) -> TileKey {
        TileKey {
            doc: 1,
            page,
            scale: scale_key(scale),
            tx,
            ty,
            dark: None,
        }
    }

    /// A PDF of one page, 200 by 100, with squares on it: these annotations,
    /// each with what else is said of it, where it begins and its color.
    pub fn squares(annotations: &[(&str, u32, &str)]) -> Vec<u8> {
        let count = annotations.len();
        let kids: String = (0..count).map(|i| format!("{} 0 R ", 10 + 2 * i)).collect();
        let page = format!("<</Type/Page/Parent 2 0 R/Annots[{kids}]>>");
        let mut objects = vec![
            (1, "<</Type/Catalog/Pages 2 0 R>>".to_string()),
            (
                2,
                "<</Type/Pages/Count 1/Kids[3 0 R]/MediaBox[0 0 200 100]>>".to_string(),
            ),
            (3, page),
        ];
        for (i, (more, x, color)) in annotations.iter().enumerate() {
            let n = 10 + 2 * i;
            let place = format!("/Rect[{x} 10 {} 30]/AP<</N {} 0 R>>", x + 20, n + 1);
            objects.push((
                n,
                format!("<</Type/Annot/Subtype/Square/F 4{place}{more}>>"),
            ));
            let ink = format!("{color} rg 0 0 20 20 re f");
            let form = "/Type/XObject/Subtype/Form/BBox[0 0 20 20]";
            let stream = format!("<<{form}/Length {}>>stream\n{ink}\nendstream", ink.len());
            objects.push((n + 1, stream));
        }
        crate::outline::tests::file_of(objects).into_bytes()
    }

    pub const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];

    fn has(img: &RgbImage, color: [u8; 3]) -> bool {
        img.pixels.as_chunks().0.contains(&color)
    }

    /// A picture of a part of a page has the pixels that the page has there.
    #[test]
    fn a_part_of_a_page_is_drawn() {
        let mut r = sample();
        let page = r.render(key(0, 2.0, 0, 0)).unwrap();
        let part = egui::Rect::from_min_max(egui::pos2(140.0, 130.0), egui::pos2(240.2, 200.0));
        let picture = r.picture(0, part, 2.0, Look::WHITE).unwrap();
        assert_eq!((picture.width, picture.height), (201, 140));
        assert!(ink(&picture) > 100);
        for y in 0..picture.height {
            let at = 3 * ((260 + y) * page.width + 280);
            let there = &page.pixels[at..at + 3 * picture.width];
            assert_eq!(
                &picture.pixels[3 * y * picture.width..][..there.len()],
                there
            );
        }

        // In the colors that a page has on screen.
        let night = Look::of(NIGHT);
        let dark = r.picture(0, part, 2.0, night).unwrap();
        let mut pixels = picture.pixels.clone();
        darken(&mut pixels, NIGHT);
        assert!(night.dark && dark.pixels == pixels);
        let green = Look::of(GREEN);
        let tinted = r.picture(0, part, 2.0, green).unwrap();
        let white = |img: &RgbImage, paper| img.pixels.chunks(3).filter(|p| *p == paper).count();
        assert_eq!(white(&tinted, GREEN), white(&picture, Look::WHITE.paper));
        assert!(!has(&tinted, [255; 3]));

        // It ends where the page does, and has a limit.
        let info = r.info().page_sizes[0];
        let all = r
            .picture(0, egui::Rect::EVERYTHING, 1.0, Look::WHITE)
            .unwrap();
        let size = (info.w.ceil() as usize, info.h.ceil() as usize);
        assert_eq!((all.width, all.height), size);
        let large = r
            .picture(0, egui::Rect::EVERYTHING, 1e9, Look::WHITE)
            .unwrap();
        let count = (large.width * large.height) as f32;
        assert!(count > 0.99 * MAX_PICTURE && count < 1.01 * MAX_PICTURE);
        let strip = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(400.0, 0.1));
        let long = r.picture(0, strip, 1e9, Look::WHITE).unwrap();
        assert!((long.width as f32 - MAX_SIDE).abs() < 3.0 && long.height < 5);

        let outside = part.translate(egui::vec2(0.0, 1000.0));
        for (page, part, scale) in [
            (0, outside, 1.0),
            (999, part, 1.0),
            (0, egui::Rect::NOTHING, 1.0),
            (0, egui::Rect::NAN, 1.0),
            (0, part, 0.0),
            (0, part, -1.0),
            (0, part, f32::NAN),
        ] {
            assert!(
                r.picture(page, part, scale, Look::WHITE).is_err(),
                "{part:?} at {scale}"
            );
        }
    }

    /// Pictures of parts of pages come after what is on screen.
    #[test]
    fn pictures_wait_for_the_pages() {
        let w = worker();
        let doc = w.new_doc_id();
        let part = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(100.0, 50.0));
        let ask = |id, page| {
            w.send(Request::Picture {
                id,
                page,
                part,
                scale: 1.0,
                look: Look::WHITE,
            })
        };
        let pictures = |r| match r {
            Reply::Picture { id, picture } => Some((id, picture.map(|p| p.resolution()))),
            _ => None,
        };
        // Every one is answered, also with nothing open.
        ask(1, 0);
        assert_eq!(wait_for(&w, 10.0, pictures), Some((1, None)));
        w.send(Request::Open {
            doc,
            path: Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/links.pdf"),
        });
        let opened = |r| matches!(r, Reply::Opened { .. }).then_some(());
        assert!(wait_for(&w, 10.0, opened).is_some());
        let keys = (0..30).map(|i| TileKey {
            doc,
            ..key(0, 8.0, i % 5, i / 5)
        });
        w.send(Request::Want {
            doc,
            keys: keys.collect(),
            received: vec![],
        });
        ask(2, 0);
        ask(3, 9999);
        let mut tiles = 0;
        let mut next = || {
            wait_for(&w, 30.0, |r| {
                tiles += u32::from(matches!(r, Reply::Tile { .. }));
                pictures(r).map(|picture| (picture, tiles))
            })
        };
        assert_eq!(next(), Some(((2, Some([100, 50])), 30)));
        assert_eq!(next(), Some(((3, None), 30)));
    }

    /// Those of a program are not drawn if it says so. Nothing else changes.
    #[test]
    fn annotations_are_left_out() {
        let mine = ("/NM(mine-1)/Mine:Key(A)", 10, "1 0 0");
        let other = ("/NM(other)", 60, "0 0 1");
        let nameless = ("", 110, "0 0 1");
        let draw = |all: &[(&str, u32, &str)], hidden: Option<IsHidden>| {
            let mut r = Renderer::open_bytes(&squares(all)).unwrap();
            r.hidden = hidden;
            r.render(key(0, 1.0, 0, 0)).unwrap()
        };
        let all = draw(&[mine, other, nameless], None);
        assert!(has(&all, RED) && has(&all, BLUE));
        let rest = draw(&[other, nameless], None);
        assert!(!has(&rest, RED) && has(&rest, BLUE));

        let is_mine = |a: &Annotation| a.text("NM").is_some_and(|n| n.starts_with("mine-"));
        assert_eq!(
            draw(&[mine, other, nameless], Some(is_mine)).pixels,
            rest.pixels
        );
        let is_a = |a: &Annotation| a.text("Mine:Key").as_deref() == Some("A");
        // What is there, but no text, is not read as one.
        let no_text = |a: &Annotation| a.has("Rect") && a.text("Rect").is_none();
        assert!(!has(&draw(&[mine], Some(is_a)), RED));
        assert!(!has(&draw(&[mine], Some(no_text)), RED));
        assert!(has(
            &draw(
                &[mine],
                Some(|a| a.text("Subtype").as_deref() != Some("Square"))
            ),
            RED
        ));
        let has_key = |a: &Annotation| a.has("Mine:Key");
        assert_eq!(
            draw(&[mine, other, nameless], Some(has_key)).pixels,
            rest.pixels
        );
        assert_eq!(
            draw(&[mine, other, nameless], Some(|_| false)).pixels,
            all.pixels
        );
        assert_eq!(
            draw(&[mine, other, nameless], Some(|_| true)).pixels,
            draw(&[], None).pixels
        );
    }

    fn ink(img: &RgbImage) -> usize {
        img.pixels
            .chunks(3)
            .filter(|p| p.iter().any(|&c| c < 128))
            .count()
    }

    #[test]
    fn opens_sample_and_reports_pages() {
        let r = sample();
        let info = r.info();
        assert!(
            info.page_sizes.len() >= 3,
            "sample.pdf should have several pages"
        );
        for s in &info.page_sizes {
            // LaTeX article on A4 or letter paper.
            assert!(
                s.w > 500.0 && s.w < 700.0 && s.h > 700.0 && s.h < 900.0,
                "{s:?}"
            );
        }
    }

    #[test]
    fn rejects_garbage() {
        assert!(Renderer::open_bytes(b"").is_err());
        assert!(Renderer::open_bytes(b"definitely not a pdf").is_err());
    }

    #[test]
    fn thumbnail_has_expected_size_and_text() {
        let mut r = sample();
        let img = r.render(TileKey::thumb(1, 0, None)).unwrap();
        assert_eq!(img.height, tiles::THUMB_LONG_SIDE as usize);
        assert_eq!(img.pixels.len(), img.width * img.height * 3);
        assert!(ink(&img) > 100, "the first page should contain text");
    }

    #[test]
    fn tiles_stitch_into_the_whole_page() {
        // Rendering a page tile by tile must give the same pixels as rendering
        // it in one piece; this checks the translation in the render matrix.
        let mut r = sample();
        let size = r.info().page_sizes[0];
        let scale = 1.5;
        let (w, h) = page_px(size.w, size.h, scale);
        assert!(
            w > TILE && h > TILE,
            "test needs more than one tile per axis"
        );
        let mut stitched = vec![0u8; (w * h * 3) as usize];
        for (tx, ty) in tiles_in(
            w,
            h,
            tiles::PxRect {
                x0: 0,
                y0: 0,
                x1: w,
                y1: h,
            },
        ) {
            let img = r.render(key(0, scale, tx, ty)).unwrap();
            let rect = tile_rect(tx, ty, w, h);
            assert_eq!(
                (img.width as i32, img.height as i32),
                (rect.width(), rect.height())
            );
            for y in 0..img.height {
                let src = &img.pixels[y * img.width * 3..(y + 1) * img.width * 3];
                let dst = (((rect.y0 as usize + y) * w as usize) + rect.x0 as usize) * 3;
                stitched[dst..dst + src.len()].copy_from_slice(src);
            }
        }

        // Reference: the page rendered whole by MuPDF.
        let page = r.doc.load_page(0).unwrap();
        let whole = page
            .to_pixmap(
                &Matrix::new_scale(scale, scale),
                &Colorspace::device_rgb(),
                false,
                true,
            )
            .unwrap();
        assert_eq!((whole.width() as i32, whole.height() as i32), (w, h));
        let stride = whole.stride() as usize;
        let mut differing = 0usize;
        for y in 0..h as usize {
            let a = &whole.samples()[y * stride..y * stride + w as usize * 3];
            let b = &stitched[y * w as usize * 3..(y + 1) * w as usize * 3];
            differing += a.iter().zip(b).filter(|(x, y)| x.abs_diff(**y) > 8).count();
        }
        // Anti-aliasing at tile edges may differ by a hair; content must not.
        let total = (w * h * 3) as usize;
        assert!(
            differing * 1000 < total,
            "{differing} of {total} bytes differ"
        );
        assert!(
            ink(&RgbImage {
                width: w as usize,
                height: h as usize,
                pixels: stitched
            }) > 1000
        );
    }

    #[test]
    fn rendering_every_page_works_and_display_lists_are_bounded() {
        let mut r = sample();
        for p in 0..r.page_count() as u32 {
            let img = r.render(key(p, 0.5, 0, 0)).unwrap();
            assert!(img.width > 0 && img.height > 0);
        }
        assert!(r.lists.len() <= DISPLAY_LIST_CACHE);
        assert_eq!(r.lists.len(), r.lru.len());
        assert!(r.render(key(9999, 1.0, 0, 0)).is_err());
        assert!(r.render(key(0, 1.0, 50, 50)).is_err());
    }

    #[test]
    fn reads_the_outline_and_where_it_leads() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/outline.pdf");
        let r = Renderer::open_file(&path).unwrap();
        let outline = r.info().outline;
        let titles: Vec<(usize, &str, usize)> = outline
            .iter()
            .map(|e| (e.depth, e.title.as_str(), e.end))
            .collect();
        assert_eq!(
            titles,
            vec![
                (0, "First section", 3),
                (1, "A subsection", 3),
                (2, "Deeper", 3),
                (0, "Second section", 4),
                (0, "Low on the page", 5),
                (0, "Turned page", 6),
                (0, "中文标题", 7),
                (0, "A web page", 8),
            ]
        );
        assert_eq!(outline[7].target, None, "a web page is not in the PDF");
        // Each entry leads to just above its heading, on the page as shown:
        // page 4 is turned a quarter round.
        let pages = [0, 0, 0, 1, 2, 3, 4];
        let shown = [
            "First section",
            "A subsection",
            "Deeper",
            "Second section",
            "Low on the page",
            "Turned page",
            "In Chinese",
        ];
        for ((e, page), text) in outline.iter().zip(pages).zip(shown) {
            let t = e
                .target
                .unwrap_or_else(|| panic!("{} leads nowhere", e.title));
            assert_eq!(t.page, page, "{}", e.title);
            let p = r.doc.load_page(page as i32).unwrap();
            let hits = p.search(text, 4).unwrap();
            let top = hits
                .iter()
                .map(|q| q.ul.y.min(q.ur.y))
                .fold(f32::MAX, f32::min);
            let y =
                t.y.unwrap_or_else(|| panic!("{} has no place on the page", e.title));
            assert!(
                (top - 30.0..=top + 1.0).contains(&y),
                "{}: leads to {y}, heading at {top}",
                e.title
            );
        }
        assert!(outline[4].target.unwrap().y.unwrap() > 200.0);
        // No outline: none.
        assert!(sample().info().outline.is_empty());
    }

    #[test]
    fn dark_pages_turn_lightness_around_and_keep_hues() {
        let mut px = vec![
            255, 255, 255, // paper
            0, 0, 0, // ink
            128, 128, 128, // grey
            0, 0, 255, // blue
            200, 0, 0, // red
        ];
        darken(&mut px, NIGHT);
        assert_eq!(&px[0..3], &NIGHT);
        assert_eq!(&px[3..6], &LIGHT_INK);
        let grey = &px[6..9];
        assert!(grey[0] == grey[1] && grey[1] == grey[2]);
        assert!(grey[0] > NIGHT[0] && grey[0] < LIGHT_INK[0]);
        let (blue, red) = (&px[9..12], &px[12..15]);
        assert!(blue[2] > blue[0] + 20 && blue[2] > blue[1] + 20, "{blue:?}");
        assert!(red[0] > red[1] + 20 && red[0] > red[2] + 20, "{red:?}");
        // On paper of another dark color, white becomes that color.
        let mut px = vec![255, 255, 255, 0, 0, 0];
        darken(&mut px, [10, 20, 60]);
        assert_eq!(px, [10, 20, 60, 212, 212, 212]);

        let mut r = sample();
        let light = r.render(key(0, 1.0, 0, 0)).unwrap();
        let dark = r
            .render(TileKey {
                dark: Some(NIGHT),
                ..key(0, 1.0, 0, 0)
            })
            .unwrap();
        assert_eq!((light.width, light.height), (dark.width, dark.height));
        let paper = dark.pixels.chunks(3).filter(|p| *p == NIGHT).count();
        assert!(paper * 2 > dark.width * dark.height, "mostly dark paper");
        // Ink is darker than half way; on dark pages lighter than half way.
        let half = NIGHT[0] / 2 + LIGHT_INK[0] / 2;
        let lit = dark
            .pixels
            .chunks(3)
            .filter(|p| p.iter().any(|&c| c > half))
            .count();
        assert!(lit * 10 > ink(&light) * 9, "the text is drawn light");
    }

    fn home() -> Home {
        Home::new(
            egui::Context::default(),
            egui::ViewportId::ROOT,
            Default::default(),
        )
    }

    fn worker() -> Worker {
        Worker::spawn(home(), Arc::new(AtomicU64::new(1)))
    }

    /// Waits up to `secs` for a reply that `pick` accepts, dropping others.
    fn wait_for<T>(w: &Worker, secs: f32, mut pick: impl FnMut(Reply) -> Option<T>) -> Option<T> {
        let end = std::time::Instant::now() + std::time::Duration::from_secs_f32(secs);
        while std::time::Instant::now() < end {
            match w.try_recv() {
                Some(r) => {
                    if let Some(t) = pick(r) {
                        return Some(t);
                    }
                }
                None => thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
        None
    }

    fn fixture(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        std::fs::read(path).unwrap()
    }

    fn reloaded(r: Reply) -> Option<(u64, u64, DocInfo)> {
        match r {
            Reply::Reloaded { old, doc, info } => Some((old, doc, info)),
            _ => None,
        }
    }

    /// Asks for a page's thumbnail and waits for it.
    fn gets_thumb(w: &Worker, doc: u64, page: u32) -> bool {
        let key = TileKey::thumb(doc, page, None);
        w.send(Request::Want {
            doc,
            keys: vec![key],
            received: vec![],
        });
        wait_for(w, 10.0, |r| match r {
            Reply::Tile { key: k, .. } if k == key => Some(()),
            _ => None,
        })
        .is_some()
    }

    /// Of a tile that cannot be rendered, it says so, once.
    #[test]
    fn worker_tells_of_a_broken_tile() {
        let w = worker();
        let doc = w.new_doc_id();
        w.send(Request::Open {
            doc,
            path: Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/links.pdf"),
        });
        let opened = |r| matches!(r, Reply::Opened { .. }).then_some(());
        assert!(wait_for(&w, 10.0, opened).is_some());
        let none = TileKey::thumb(doc, 9999, None);
        let ask = || {
            w.send(Request::Want {
                doc,
                keys: vec![none],
                received: vec![],
            })
        };
        let broken = |r| match r {
            Reply::Broken { key } => Some(key),
            _ => None,
        };
        ask();
        assert_eq!(wait_for(&w, 10.0, broken), Some(none));
        ask();
        assert!(gets_thumb(&w, doc, 0));
        assert_eq!(wait_for(&w, 0.1, broken), None);
    }

    #[test]
    fn the_links_of_a_page_come_before_its_tiles() {
        let w = worker();
        let doc = w.new_doc_id();
        w.send(Request::Open {
            doc,
            path: Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/links.pdf"),
        });
        let opened = wait_for(&w, 10.0, |r| {
            matches!(r, Reply::Opened { .. }).then_some(())
        });
        assert!(opened.is_some());
        let keys = (0..60).map(|i| TileKey {
            doc,
            ..key(0, 8.0, i % 5, i / 5)
        });
        w.send(Request::Want {
            doc,
            keys: keys.collect(),
            received: vec![],
        });
        w.send(Request::Content { doc, page: 0 });
        let (mut tiles, mut found, mut text) = (0, None, None);
        wait_for(&w, 30.0, |r| {
            match r {
                Reply::Tile { .. } => tiles += 1,
                Reply::Links { page: 0, links, .. } => found = Some((links, tiles)),
                Reply::Content { page: 0, .. } => text = Some(tiles),
                _ => {}
            }
            text.map(|_| ())
        })
        .unwrap();
        let (links, before) = found.unwrap();
        assert!(
            links == self::links().links(0) && links.len() == 9,
            "{links:?}"
        );
        assert!(before < 30 && text == Some(60), "{before} {text:?}");
    }

    /// Places in the PDF are on the page as it is shown, and the other way
    /// round, however the page is cropped and turned. And it has its label.
    #[test]
    fn places_of_the_pdf() {
        let pdf = "%PDF-1.4\n\
            1 0 obj <</Type /Catalog /Pages 2 0 R /PageLabels <</Nums [0 <</S /r /St 4>>]>>>> endobj\n\
            2 0 obj <</Type /Pages /Kids [3 0 R] /Count 1>> endobj\n\
            3 0 obj <</Type /Page /Parent 2 0 R /Rotate 90 /MediaBox [10 20 210 320]\n\
            /CropBox [30 40 190 300]>> endobj\n\
            trailer <</Root 1 0 R>>\n%%EOF\n";
        let r = Renderer::open_bytes(pdf.as_bytes()).unwrap();
        assert_eq!(r.labels(), ["iv"]);
        let doc = crate::tab::Doc::new(1, "turned.pdf".into(), r.info());
        let space = doc.space(0).unwrap();
        // Turned clockwise, the corner at the bottom left is at the top left.
        for (pdf, page) in [
            ([30.0, 40.0], (0.0, 0.0)),
            ([30.0, 300.0], (260.0, 0.0)),
            ([190.0, 40.0], (0.0, 160.0)),
            ([50.0, 100.0], (60.0, 20.0)),
        ] {
            let at = space.to_page(pdf);
            assert!((at.x - page.0).abs() < 0.01 && (at.y - page.1).abs() < 0.01);
            let back = space.to_pdf(at);
            assert!((back[0] - pdf[0]).abs() < 0.01 && (back[1] - pdf[1]).abs() < 0.01);
        }
        let rect = [50.0, 100.0, 70.0, 180.0];
        let back = space.rect_to_pdf(space.rect_to_page(rect));
        assert!(rect.iter().zip(back).all(|(a, b)| (a - b).abs() < 0.01));
    }

    #[test]
    fn worker_reloads_a_rewritten_file() {
        let dir = std::env::temp_dir().join(format!("texpeek-reload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("doc.pdf");
        let sample = fixture("sample.pdf");
        let slides = fixture("slides.pdf");
        std::fs::write(&path, &sample).unwrap();

        let w = worker();
        let id = w.new_doc_id();
        w.send(Request::Open {
            doc: id,
            path: path.clone(),
        });
        let pages = wait_for(&w, 10.0, |r| match r {
            Reply::Opened { doc, info, .. } if doc == id => Some(info.page_sizes.len()),
            _ => None,
        });
        assert_eq!(pages, Some(5));

        // LaTeX is still writing: half a file is not loaded.
        std::fs::write(&path, &slides[..slides.len() / 2]).unwrap();
        assert!(wait_for(&w, 1.0, reloaded).is_none());

        // The finished file is, as a new document number.
        std::fs::write(&path, &slides).unwrap();
        let (old, new, info) = wait_for(&w, 10.0, reloaded).expect("reloaded");
        assert_eq!(old, id);
        assert_ne!(new, id);
        assert_eq!(info.page_sizes.len(), 6);
        assert!(gets_thumb(&w, new, 5));

        // A broken file is skipped and the document stays.
        std::fs::write(&path, b"not a PDF at all\n%%EOF\n").unwrap();
        assert!(wait_for(&w, 1.0, reloaded).is_none());
        w.send(Request::Reload { doc: new });
        let failed = wait_for(&w, 10.0, |r| match r {
            Reply::ReloadFailed { doc, .. } => Some(doc),
            _ => None,
        });
        assert_eq!(failed, Some(new));
        assert!(gets_thumb(&w, new, 1));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A worker that is dropped leaves no threads behind, idle or in the
    /// middle of something.
    #[test]
    fn a_worker_dropped_ends_its_threads() {
        let ids = Arc::new(AtomicU64::new(1));
        let path = format!("{}/tests/fixtures/slides.pdf", env!("CARGO_MANIFEST_DIR"));
        for searching in [false, true] {
            let w = Worker::spawn(home(), ids.clone());
            let doc = w.new_doc_id();
            let path = PathBuf::from(&path);
            w.send(Request::Open { doc, path });
            let opened = wait_for(&w, 10.0, |r| {
                matches!(r, Reply::Opened { .. }).then_some(())
            });
            assert!(opened.is_some());
            if searching {
                w.send(Request::Search {
                    doc,
                    id: 1,
                    needle: "a".into(),
                    from: 0,
                });
            }
            drop(w);
            // The render thread has a share of the counter. The file thread
            // ends when that one does: see the test in `watch`.
            let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while Arc::strong_count(&ids) > 1 && std::time::Instant::now() < end {
                thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(Arc::strong_count(&ids), 1);
        }
    }

    /// A PDF that is not there yet, or is being written, when it is opened
    /// is shown once it has been written, as long as nothing else is shown.
    #[test]
    fn worker_opens_a_file_once_it_is_written() {
        let dir = std::env::temp_dir().join(format!("texpeek-pending-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("doc.pdf");
        let other = dir.join("other.pdf");
        let sample = fixture("sample.pdf");
        let slides = fixture("slides.pdf");
        let opened = |id: u64| {
            move |r: Reply| match r {
                Reply::Opened { doc, info, .. } if doc == id => Some(info.page_sizes.len()),
                _ => None,
            }
        };
        let failed = |id: u64| {
            move |r: Reply| match r {
                Reply::OpenFailed { doc, .. } if doc == id => Some(()),
                _ => None,
            }
        };

        let w = worker();
        let id = w.new_doc_id();
        w.send(Request::Open {
            doc: id,
            path: path.clone(),
        });
        assert!(wait_for(&w, 10.0, failed(id)).is_some());
        // Half written: still not.
        std::fs::write(&path, &slides[..slides.len() / 2]).unwrap();
        assert!(wait_for(&w, 1.0, opened(id)).is_none());
        std::fs::write(&path, &slides).unwrap();
        assert_eq!(wait_for(&w, 10.0, opened(id)), Some(6));
        assert!(gets_thumb(&w, id, 5));
        // And it is watched from then on.
        std::fs::write(&path, &sample).unwrap();
        let (old, new, _) = wait_for(&w, 10.0, reloaded).expect("reloaded");
        assert_eq!(old, id);

        // With a document shown, a file that cannot be opened is not waited
        // for: the shown one stays, and is still watched.
        let id2 = w.new_doc_id();
        w.send(Request::Open {
            doc: id2,
            path: other.clone(),
        });
        assert!(wait_for(&w, 10.0, failed(id2)).is_some());
        std::fs::write(&other, &sample).unwrap();
        assert!(wait_for(&w, 1.0, opened(id2)).is_none());
        std::fs::write(&path, &slides).unwrap();
        let (old, _, _) = wait_for(&w, 10.0, reloaded).expect("reloaded");
        assert_eq!(old, new);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A document of one page per `(boxes, content)`, in Helvetica (`/F`).
    fn small_pdf(pages: &[(&str, &str)]) -> Renderer {
        Renderer::open_bytes(small_file(pages).as_bytes()).expect("open")
    }

    /// The file of one.
    pub fn small_file(pages: &[(&str, &str)]) -> String {
        let mut pdf = String::from("%PDF-1.4\n1 0 obj\n<</Type/Catalog/Pages 2 0 R>>\nendobj\n");
        let kids: String = (0..pages.len())
            .map(|i| format!("{} 0 R ", 10 + 2 * i))
            .collect();
        pdf += &format!(
            "2 0 obj\n<</Type/Pages/Count {}/Kids[{kids}]>>\nendobj\n\
             3 0 obj\n<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>\nendobj\n",
            pages.len()
        );
        for (i, (boxes, content)) in pages.iter().enumerate() {
            let (page, stream) = (10 + 2 * i, 11 + 2 * i);
            pdf += &format!(
                "{page} 0 obj\n<</Type/Page/Parent 2 0 R{boxes}/Contents {stream} 0 R\
                 /Resources<</Font<</F 3 0 R>>>>>>\nendobj\n\
                 {stream} 0 obj\n<</Length {}>>\nstream\n{content}\nendstream\nendobj\n",
                content.len()
            );
        }
        // Without a table of its objects, MuPDF looks for them itself.
        pdf + "trailer\n<</Root 1 0 R>>\n%%EOF\n"
    }

    /// Two figures side by side have one place: the words of the link say
    /// which of them it refers to.
    #[test]
    fn the_worker_looks_at_the_words_of_a_link() {
        let dir = std::env::temp_dir().join(format!("texpeek-refer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("doc.pdf");
        let page = "BT /F 10 Tf 100 560 Td (Figure 1: The left one) Tj \
                    220 0 Td (Figure 2: The right one) Tj ET \
                    100 580 110 80 re S 320 580 110 80 re S";
        std::fs::write(&path, small_file(&[("/MediaBox[0 0 600 800]", page)])).unwrap();
        let w = worker();
        let doc = w.new_doc_id();
        w.send(Request::Open { doc, path });
        let opened = |r| matches!(r, Reply::Opened { .. }).then_some(());
        wait_for(&w, 10.0, opened).expect("opened");
        let mark = |id: u64, text: &str| {
            let (x, y) = (Some(100.0), Some(135.0));
            let what = Question::Link {
                to: outline::Target { page: 0, x, y },
                name: "figure.caption.1".into(),
                text: text.into(),
            };
            w.send(Request::Refer { doc, id, what });
            let found = wait_for(&w, 10.0, |r| match r {
                Reply::Refer { id: i, found, .. } if i == id => Some(found),
                _ => None,
            });
            let found = found.expect("a reply").expect("found");
            found.mark.expect("marked").left()
        };
        assert!((mark(1, "1") - 100.0).abs() < 3.0);
        assert!((mark(2, "Figure 2") - 320.0).abs() < 3.0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn text_that_is_cut_off_is_not_there() {
        let text = "BT /F 12 Tf 50 700 Td (needle one) Tj 0 -400 Td (needle two) Tj ET";
        let clipped = format!("q 0 250 600 100 re W n {text} Q");
        let r = small_pdf(&[
            ("/MediaBox[0 0 600 800]", text),
            ("/MediaBox[0 0 600 800]/CropBox[0 0 600 500]", text),
            ("/MediaBox[0 0 600 800]", &clipped),
        ]);
        let count = |page| r.search(page, "needle").unwrap().len();
        assert_eq!([count(0), count(1), count(2)], [2, 1, 1]);
        assert_eq!(r.content(1).unwrap().lines.len(), 1);
        assert_eq!(r.search(2, "needle two").unwrap().len(), 1);
    }

    /// A page of a size no page has, in a damaged file, is only not shown.
    #[test]
    fn a_link_to_an_absurd_page_refers_to_nothing() {
        let r = small_pdf(&[("/MediaBox[0 0 300 99999999999]", "")]);
        for y in [0.0, 9.9e10, f32::NAN] {
            let (x, y) = (Some(72.0), Some(y));
            for name in ["", "equation.1", "figure.1", "cite.a", "section.1"] {
                let to = outline::Target { page: 0, x, y };
                let _ = r.refer(to, name, "1");
            }
        }
    }

    /// Chinese as XeLaTeX sets it: MuPDF gives each line as a block of its
    /// own, and spaces around the Latin words, where there is only glue.
    #[test]
    fn chinese_reads_as_paragraphs() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/chinese.pdf");
        let r = Renderer::open_file(&path).expect("open chinese.pdf");
        let p = r.content(0).unwrap();
        let mut text = String::new();
        p.text(p.start(), p.end(), &mut text);
        let paragraphs: Vec<&str> = text.lines().collect();
        assert_eq!(
            paragraphs[paragraphs.len() - 5..],
            [
                "清晨的风从松林里吹过来，带着一点潮湿的气味。小路沿着山坡向下，\
                 一直通到木桥旁边。有人在桥头停下，看水里的云慢慢散开，又慢慢聚在一起，\
                 过了很久才继续往前走。",
                "桥的另一头挂着一块牌子，写着Blue Lake的方向，下面画着一只飞鸟。\
                 孩子们数了12只鸭子，又在Morning Walk的地图上画了一个圈，\
                 约好明天再来看它们。",
                "• 第一条短的说明。",
                "• 第二条说明要长一些，好让它在这一页的宽度里排成两行，\
                 看看复制出来是不是仍然在同一段里。",
                "公式也在段落里：设x + y = 3，则x随y减小，这一句话同样要排成两行才能\
                 看出行末的接法对不对。",
            ]
        );
        // Over the end of a line, a box for each part.
        for (needle, boxes) in [
            ("松林", 1),
            ("沿着山坡", 2),
            ("慢慢散开", 2),
            ("Blue Lake的", 1),
            ("blue lake 的", 1),
        ] {
            let hits = r.search(0, needle).unwrap();
            assert_eq!(hits.len(), 1, "{needle}");
            assert_eq!(hits[0].len(), boxes, "{needle}");
        }
        assert_eq!(r.search(0, "山路").unwrap().len(), 0);
        assert_eq!(r.search(0, "Lake").unwrap().len(), 1);
    }

    #[test]
    fn what_is_no_paragraph_stays_apart() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mixed.pdf");
        let r = Renderer::open_file(&path).expect("open mixed.pdf");
        let p = r.content(0).unwrap();
        let mut text = String::new();
        p.text(p.start(), p.end(), &mut text);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                "下面几行是命令，每行一条，复制出来也应该是每行一条，不能接成一行，\
                 也不能丢掉里面的空格：",
                "latexmk -xelatex -synctex=1 main.tex",
                "texpeek main.pdf --forward-search main.tex 42",
                "texpeek main.pdf",
                // Its first line sticks out into the margin.
                "有一行太长，伸到了右边的空白里，路径是D:/thesis/img/a.pdf，\
                 这一段的其他行还是要接在一起，看看复制出来是不是仍然是一段，\
                 中间有没有多出换行。",
                "方法 𝑅2 召回率",
                "第一种方法 0.91 0.82",
                "第二种方法 0.93 0.85",
                "1. 第一条说明写得长一些，长到正好要占满一整行还多一点点，\
                 好看看它的第二行在哪里。",
                "2. 第二条。",
                // The spaces after the names are too narrow for MuPDF.
                "The cities 北京and 上海are named in this English sentence, and so is \
                 the writer 张三, whose name has a space on either side of it, as any \
                 other word.",
                "设函数𝑓(𝑥) = 𝛼𝑥+ 𝑚𝑐2，其中𝛼是常数。",
            ]
        );
        for needle in ["f(x)", "αx", "mc2", "R2", "两行", "召回率"] {
            let expected = usize::from(needle != "两行");
            assert_eq!(r.search(0, needle).unwrap().len(), expected, "{needle}");
        }
    }

    fn links() -> Renderer {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/links.pdf");
        Renderer::open_file(&path).expect("open links.pdf")
    }

    #[test]
    fn reads_the_text_of_a_page_in_reading_order() {
        let r = links();
        let page = r.content(0).expect("content");
        let mut text = String::new();
        page.text(page.start(), page.end(), &mut text);
        // Headings and paragraphs are apart; the lines of a paragraph are
        // joined, and so is the word broken at the end of a line.
        assert!(text.contains("\n2 Searching and selecting\n"), "{text}");
        assert!(
            text.contains("copy it. When a line ends in the middle of a word"),
            "{text}"
        );
        assert!(text.contains("ends in a hyphenated word"), "{text}");
        // Every glyph lies on the page, in its line.
        let b = r.bounds[0];
        let paper =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(b.x1 - b.x0, b.y1 - b.y0));
        for line in &page.lines {
            assert!(paper.contains_rect(line.rect), "{:?}", line.rect);
            assert!(!line.glyphs.is_empty());
        }
        // A page that does not exist is an error, not a panic.
        assert!(r.content(99).is_err());
    }

    #[test]
    fn reads_the_links_of_a_page() {
        let r = links();
        let (page, links) = (r.content(0).expect("content"), r.links(0));
        let uris: Vec<&str> = links
            .iter()
            .filter_map(|l| match &l.to {
                LinkTo::Uri(u) => Some(u.as_str()),
                LinkTo::Place(_) => None,
            })
            .collect();
        assert_eq!(
            uris,
            ["https://example.com/texpeek", "mailto:someone@example.com"]
        );
        let places: Vec<&outline::Target> = links
            .iter()
            .filter_map(|l| match &l.to {
                LinkTo::Place(t) => Some(t),
                LinkTo::Uri(_) => None,
            })
            .collect();
        // The equation (twice) and the figure on page 2, the last section
        // and the two references on page 3, the footnote on this page.
        let pages: Vec<usize> = places.iter().map(|t| t.page).collect();
        assert_eq!(pages, [1, 1, 1, 2, 2, 2, 0]);
        // A place is a point on its page, not only the page.
        for t in &places {
            let b = r.bounds[t.page];
            let y = t.y.expect("a link says how far down the page");
            assert!((0.0..=b.y1 - b.y0).contains(&y), "{t:?}");
        }
        // The link is where its text is: the first one on the line that
        // mentions the equation.
        let first = links[0].rect;
        let line = page
            .lines
            .iter()
            .find(|l| l.rect.intersects(first))
            .expect("a line under the link");
        let words: String = line.glyphs.iter().map(|g| g.c).collect();
        assert!(words.contains("Equation (1)"), "{words}");
    }

    #[test]
    fn finds_words_on_a_page() {
        let r = links();
        let count = |page, needle| r.search(page, needle).expect("search").len();
        assert_eq!(count(0, "needle"), 3);
        assert_eq!(count(1, "needle"), 1);
        // Capital letters do not matter, either way.
        assert_eq!(count(2, "needle"), 2);
        assert_eq!(count(2, "NEEDLE"), 2);
        assert_eq!(count(0, "zebra"), 0);
        assert_eq!(count(0, ""), 0);
        // A word broken at the end of a line is found whole, with a box on
        // each of its two lines, like the same word written whole after
        // it; so are words on two lines.
        let hits = r.search(0, "hyphenated").expect("search");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].len(), 2, "{:?}", hits[0]);
        assert!(hits[0][0].bottom() <= hits[0][1].top() + 1.0);
        assert_eq!(hits[1].len(), 1, "{:?}", hits[1]);
        let hits = r.search(0, "paragraph").expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].len(), 2, "{:?}", hits[0]);
        let hits = r.search(0, "its two halves are joined").expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].len(), 2, "{:?}", hits[0]);
        // A match is where the page's text has it.
        let page = r.content(1).expect("content");
        let hit = r.search(1, "needle").expect("search")[0][0];
        let line = page
            .lines
            .iter()
            .find(|l| l.rect.contains(hit.center()))
            .expect("a line under the match");
        let words: String = line.glyphs.iter().map(|g| g.c).collect();
        assert!(words.contains("fourth needle"), "{words}");
        assert!(r.search(99, "needle").is_err());
    }

    /// What each link of the document refers to.
    #[test]
    fn links_refer_to_what_is_at_their_place() {
        let r = links();
        let (page, links) = (r.content(0).expect("content"), r.links(0));
        let refer = |i: usize| {
            let LinkTo::Place(to) = links[i].to.clone() else {
                panic!("link {i} leads into the document");
            };
            let found = r.refer(to, &links[i].name, &page.words_in(links[i].rect));
            let found = found.expect("found");
            (to.page as u32, found)
        };
        let find = |p: u32, words: &str| r.search(p, words).expect("search")[0][0];

        // The equation, with its number at the edge of the text.
        let (p, equation) = refer(0);
        assert_eq!(links[0].name, "equation.3.1");
        let mark = equation.mark.expect("mark");
        assert_eq!(mark, equation.whole);
        assert!(mark.contains_rect(find(p, "(1)")), "{mark:?}");
        assert!(mark.width() > 200.0 && mark.height() < 40.0, "{mark:?}");
        // The figure, though the link leads into its caption.
        let (p, figure) = refer(2);
        let caption = find(p, "Figure 1: A framed box");
        let mark = figure.mark.expect("mark");
        assert!(mark.expand(1.0).contains_rect(caption), "{mark:?}");
        assert!(mark.height() < 2.0 * caption.height(), "{mark:?}");
        assert!(figure.whole.top() < mark.top() - 40.0, "{figure:?}");
        assert!(figure.is_picture && !equation.is_picture);
        // A page that is not there.
        let nowhere = outline::Target {
            page: 99,
            x: Some(100.0),
            y: Some(100.0),
        };
        assert_eq!(r.refer(nowhere, "figure.1", "1"), None);
    }

    /// What the previews show of a paper with one of each: what is marked,
    /// and all that belongs to it, but not what is next to that.
    #[test]
    fn references_of_every_kind() {
        // The name of the place, how what is marked begins, how all of it
        // begins and ends, and at least how high it is.
        let expected = [
            ("equation.2.1", "a2 + b2", "a2 + b2", "= c2 (1)", 12.0),
            ("equation.2.2", "∂u ∂t =", "∂u ∂t =", "k2 (2)", 30.0),
            ("equation.2.4", "y = x", "y = x", "b (4)", 22.0),
            ("equation.2.6", "a + b", "a + b", "G = 0 (6)", 36.0),
            ("equation.2.7", "f(x)", "f(x)", "x < 0 (7)", 36.0),
            (
                "figure.1",
                "Figure 1: ",
                "time size",
                "a second one.",
                120.0,
            ),
            ("figure.4", "Figure 4: ", "Figure 4: ", "the page.", 580.0),
            ("figure.2", "Figure 2: ", "time size", "the left.", 90.0),
            ("figure.3", "Figure 3: ", "time size", "the right.", 90.0),
            ("table.1", "Table 1: ", "Table 1: ", "69.3 83.0", 55.0),
            ("table.2", "Table 2: ", "Name Size", "its caption.", 55.0),
            ("table.3", "Table 3: ", "Table 3: ", "308 1936", 560.0),
            ("equation.4.8", "�∞", "�∞", "√π (8)", 20.0),
            ("figure.6", "Figure 6: ", "time size", "a column.", 100.0),
            (
                "figure.5",
                "Figure 5: ",
                "time size",
                "both columns.",
                120.0,
            ),
            ("table.4", "Table 4: ", "Table 4: ", "dog 23", 50.0),
            ("theorem.1", "Theorem 1.", "Theorem 1.", "the page.", 30.0),
            (
                "section.5",
                "5 The end",
                "5 The end",
                "draws the page.",
                90.0,
            ),
            ("cite.knuth", "[1] Donald", "[1] Donald", "1984.", 20.0),
            ("cite.long", "[3] The", "[3] The", "2020.", 40.0),
            (
                "Hfootnote.1",
                "1The note",
                "1The note",
                "both of them.",
                16.0,
            ),
        ];
        let around = refers("refs.pdf", &expected);
        // Between two lines of the text.
        assert!(around.starts_with("jumps over the lazy dog"), "{around}");
        assert!(around.contains("(1) The quick brown fox"), "{around}");
    }

    /// A paper without links: the numbers in its text lead to its sources and
    /// its equations, and what only looks like one leads nowhere.
    #[test]
    fn numbers_without_links() {
        let r = Renderer::open_bytes(&fixture("nolinks.pdf")).unwrap();
        let pages = 0..r.page_count();
        let index = Index::new(&pages.map(|p| r.marks(p as u32)).collect::<Vec<_>>());
        // What is shown for the number that `words` have at their end.
        let shown = |page: usize, words: &str| -> Option<String> {
            let content = r.content(page as u32).unwrap();
            let hit = r.search(page as u32, words).unwrap().into_iter().next();
            let hit = *hit.unwrap_or_else(|| panic!("{words}")).last().unwrap();
            let at = hit.right_center() - egui::vec2(2.0, 0.0);
            let mention = mention::at(&content, at)?;
            let place = index.find(page, &mention)?;
            let (to, found) = r.mentioned(place, &mention)?;
            Some(r.content(to.page as u32).unwrap().words_in(found.whole))
        };
        for (words, expected) in [
            ("jump over dogs [1]", "A. First"),
            ("measured before [2", "A. Second"),
            ("before [2, 3", "A. Third"),
            ("before [2, 3, 5]", "A. Fifth"),
            ("A survey [7", "A. Seventh"),
            ("[8]–[10]", "A. Tenth"),
            ("derivative of (1)", "(1)"),
            ("From (1) and (2)", "(2)"),
            ("Substituting (4)", "(4)"),
            ("and Eq. 2", "(2)"),
            ("With (5)", "(5)"),
        ] {
            let text = shown(0, words)
                .or_else(|| panic!("nothing for {words}"))
                .unwrap();
            assert!(text.contains(expected), "{words}: {text}");
            // All of an entry, up to the next one.
            let is_entry = expected.starts_with('A');
            assert!(!is_entry || text.contains("1–9."), "{words}: {text}");
            assert!(
                !is_entry || !text.contains("Foxes, vol. 3, pp. 1–9.["),
                "{text}"
            );
        }
        for words in [
            "over the interval [1",
            "parts: (1)",
            "(2)",
            "time by (1)",
            "Fig. (3)",
            "Equation (1)",
            "equation (9)",
        ] {
            assert_eq!(shown(0, words), None, "{words}");
        }
    }

    /// What is easy to take for something else.
    #[test]
    fn references_in_a_report() {
        let expected = [
            (
                "chapter.2",
                "Chapter 2 A chapter",
                "Chapter 2 A chapter",
                "draws the page.",
                90.0,
            ),
            ("equation.2.0.1", "a = b + c (2.1)", "a = b", "(2.1)", 8.0),
            ("equation.2.0.2", "d = e + f (2.2)", "d = e", "(2.2)", 8.0),
            ("equation.2.0.3", "g = h + i (2.3)", "g = h", "(2.3)", 8.0),
            ("equation.2.0.4", "x + y = z. (2.4)", "x + y", "(2.4)", 8.0),
            ("figure.caption.1", "Figure 2.1: ", "root", "A tree.", 60.0),
            (
                "figure.caption.3",
                "Figure 2.2: The first",
                "Figure 2.2: ",
                "of two.",
                90.0,
            ),
            (
                "figure.caption.4",
                "Figure 2.3: The second",
                "Figure 2.3: ",
                "below it.",
                90.0,
            ),
            (
                "algorithm.1",
                "Algorithm 1 The first",
                "Algorithm 1",
                "the first.",
                45.0,
            ),
            (
                "algorithm.2",
                "Algorithm 2 The second",
                "Algorithm 2",
                "the last.",
                45.0,
            ),
            (
                "theorem.1",
                "Theorem 1.",
                "Theorem 1.",
                "the operator.",
                50.0,
            ),
        ];
        refers("report.pdf", &expected);
    }

    /// In slides the place of a label is where the label is.
    #[test]
    fn references_in_slides() {
        let expected = [
            ("fig%3Abox", "Figure 1: A box.", "a box", "A box.", 70.0),
            (
                "tab%3Asizes",
                "Table 1: Two sizes.",
                "Name Size",
                "Two sizes.",
                50.0,
            ),
            ("eq%3Afirst", "a2 + b2 = c2 (1)", "a2", "(1)", 8.0),
            ("eq%3Asecond", "e = mc2 (2)", "e", "(2)", 8.0),
        ];
        refers("beamer.pdf", &expected);
    }

    /// Checks what the links on the first page of a document refer to: the
    /// name of the place, how what is marked begins, how all of it begins
    /// and ends, and at least how high it is. Returns what is around the
    /// first one.
    #[track_caller]
    fn refers(file: &str, expected: &[(&str, &str, &str, &str, f32)]) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let r = Renderer::open_file(&path.join(file)).expect("open");
        let text = |page: usize, area: egui::Rect| {
            let content = r.content(page as u32).expect("content");
            let lines = content.lines.iter();
            let lines = lines.filter(|l| area.contains(l.rect.center()));
            let lines: Vec<String> = lines
                .map(|l| l.glyphs.iter().map(|g| g.c).collect())
                .collect();
            lines.join(" ")
        };
        let links = r.links(0);
        let is_button = |l: &Link| l.name.starts_with("Navigation");
        let links: Vec<Link> = links.into_iter().filter(|l| !is_button(l)).collect();
        assert_eq!(links.len(), expected.len());
        for (link, (name, mark, start, end, height)) in links.iter().zip(expected) {
            assert_eq!(link.name, *name);
            let LinkTo::Place(to) = link.to else {
                panic!("{name} is in the document");
            };
            let found = r.refer(to, name, "").expect(name);
            let marked = found.mark.expect(name);
            let text = |area| text(to.page, area);
            assert!(text(marked).starts_with(mark), "{name}: {}", text(marked));
            let whole = text(found.whole);
            assert!(whole.starts_with(start), "{name}: {whole}");
            assert!(whole.ends_with(end), "{name}: {whole}");
            assert!(found.whole.height() >= *height, "{name}: {found:?}");
            assert_eq!(found.is_picture, name.starts_with("fig"), "{name}");
            // The caption of a figure or a table alone is marked.
            if ["fig", "tab", "alg", "section", "chapter"]
                .iter()
                .any(|w| name.starts_with(w))
            {
                assert!(marked.height() < found.whole.height(), "{name}");
            } else if !name.starts_with("theorem") {
                assert_eq!(marked, found.whole, "{name}");
            }
            assert!(found.whole.contains_rect(marked), "{name}");
            assert!(found.around.contains_rect(found.whole), "{name}");
        }
        let LinkTo::Place(to) = links[0].to else {
            panic!("the first is in the document");
        };
        text(to.page, r.refer(to, &links[0].name, "").unwrap().around)
    }

    #[test]
    fn pages_are_the_same_after_a_rest() {
        let mut r = sample();
        let tile = key(1, 1.5, 0, 0);
        let before = r.render(tile).unwrap();
        rest();
        assert_eq!(r.render(tile).unwrap().pixels, before.pixels);
        // The page itself is read again as well.
        r.lists.clear();
        r.lru.clear();
        assert_eq!(r.render(tile).unwrap().pixels, before.pixels);
    }
}
