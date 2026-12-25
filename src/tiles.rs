//! Splitting a rendered page into fixed-size tiles.
//!
//! A page rendered at `scale` device pixels per PDF point is `page_px` pixels
//! big. It is cut into `TILE` x `TILE` squares (smaller at the right and bottom
//! edges) so that only the visible part of a zoomed-in page is rendered and
//! every texture stays well below the GPU's size limit.

/// Tile edge length in device pixels.
pub const TILE: i32 = 512;

/// The longer side of a page thumbnail, in device pixels. Thumbnails are drawn
/// under the tiles while those are still rendering.
pub const THUMB_LONG_SIDE: f32 = 640.0;

/// `scale` value that marks a [`TileKey`] as a whole-page thumbnail.
pub const THUMB_SCALE: u32 = 0;

/// Identifies one rendered image: a tile at a given scale, or a thumbnail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileKey {
    /// Which loaded document this belongs to (changes on every open/reload).
    pub doc: u64,
    pub page: u32,
    /// Device pixels per point, times 1000; [`THUMB_SCALE`] for thumbnails.
    pub scale: u32,
    pub tx: u32,
    pub ty: u32,
    /// Drawn light on dark, on paper of this color (see `render::darken`);
    /// None for a page drawn as it is, which is tinted when it is shown.
    /// Last, so that the tiles of a page still sort by scale.
    pub dark: Option<[u8; 3]>,
}

impl TileKey {
    pub fn thumb(doc: u64, page: u32, dark: Option<[u8; 3]>) -> TileKey {
        TileKey {
            doc,
            page,
            scale: THUMB_SCALE,
            tx: 0,
            ty: 0,
            dark,
        }
    }

    pub fn is_thumb(&self) -> bool {
        self.scale == THUMB_SCALE
    }
}

/// An integer rectangle `[x0, x1) x [y0, y1)` in device pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxRect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl PxRect {
    pub fn width(&self) -> i32 {
        self.x1 - self.x0
    }
    pub fn height(&self) -> i32 {
        self.y1 - self.y0
    }
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
}

/// Quantizes a scale (device pixels per point) for use in a [`TileKey`].
/// Never returns [`THUMB_SCALE`].
pub fn scale_key(scale: f32) -> u32 {
    let k = (scale * 1000.0).round();
    if k.is_finite() && k >= 1.0 {
        k.min(u32::MAX as f32) as u32
    } else {
        1
    }
}

pub fn scale_from_key(key: u32) -> f32 {
    key as f32 / 1000.0
}

/// Scale (device pixels per point) for the thumbnail of a page of this size.
pub fn thumb_scale(w_pt: f32, h_pt: f32) -> f32 {
    let long = w_pt.max(h_pt);
    if long <= 0.0 {
        1.0
    } else {
        (THUMB_LONG_SIDE / long).min(2.0)
    }
}

/// Size in device pixels of a page of `w_pt` x `h_pt` points at `scale`.
/// Always at least 1x1.
pub fn page_px(w_pt: f32, h_pt: f32, scale: f32) -> (i32, i32) {
    let w = (w_pt * scale).ceil().max(1.0);
    let h = (h_pt * scale).ceil().max(1.0);
    (w.min(i32::MAX as f32) as i32, h.min(i32::MAX as f32) as i32)
}

/// Rectangle of tile `(tx, ty)` on a page `page_w` x `page_h` pixels big.
pub fn tile_rect(tx: u32, ty: u32, page_w: i32, page_h: i32) -> PxRect {
    let x0 = (tx as i64 * TILE as i64).min(page_w as i64) as i32;
    let y0 = (ty as i64 * TILE as i64).min(page_h as i64) as i32;
    PxRect {
        x0,
        y0,
        x1: (x0 as i64 + TILE as i64).min(page_w as i64) as i32,
        y1: (y0 as i64 + TILE as i64).min(page_h as i64) as i32,
    }
}

/// Tiles of a `page_w` x `page_h` pixel page that intersect `visible`
/// (in the same pixel coordinates), in row-major order.
pub fn tiles_in(page_w: i32, page_h: i32, visible: PxRect) -> Vec<(u32, u32)> {
    let v = PxRect {
        x0: visible.x0.max(0),
        y0: visible.y0.max(0),
        x1: visible.x1.min(page_w),
        y1: visible.y1.min(page_h),
    };
    if v.is_empty() {
        return Vec::new();
    }
    let tx0 = v.x0 / TILE;
    let tx1 = (v.x1 - 1) / TILE;
    let ty0 = v.y0 / TILE;
    let ty1 = (v.y1 - 1) / TILE;
    let mut out = Vec::with_capacity(((tx1 - tx0 + 1) * (ty1 - ty0 + 1)) as usize);
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            out.push((tx as u32, ty as u32));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_keys() {
        assert_eq!(scale_key(1.0), 1000);
        assert_eq!(scale_key(2.6667), 2667);
        assert_ne!(scale_key(0.0), THUMB_SCALE);
        assert_ne!(scale_key(f32::NAN), THUMB_SCALE);
        assert!((scale_from_key(scale_key(1.333)) - 1.333).abs() < 1e-3);
    }

    #[test]
    fn page_size_in_pixels() {
        assert_eq!(page_px(612.0, 792.0, 1.0), (612, 792));
        assert_eq!(page_px(612.0, 792.0, 0.5), (306, 396));
        assert_eq!(page_px(612.0, 792.0, 1.001), (613, 793));
        assert_eq!(page_px(0.0, 0.0, 1.0), (1, 1));
    }

    #[test]
    fn thumbnail_scale_fits_long_side() {
        let s = thumb_scale(612.0, 792.0);
        let (w, h) = page_px(612.0, 792.0, s);
        assert_eq!(h, THUMB_LONG_SIDE as i32);
        assert!(w < h);
        // Tiny pages are not blown up without limit.
        assert_eq!(thumb_scale(10.0, 10.0), 2.0);
        assert_eq!(thumb_scale(0.0, 0.0), 1.0);
    }

    #[test]
    fn edge_tiles_are_clipped() {
        let (w, h) = (1200, 700);
        assert_eq!(
            tile_rect(0, 0, w, h),
            PxRect {
                x0: 0,
                y0: 0,
                x1: 512,
                y1: 512
            }
        );
        assert_eq!(
            tile_rect(2, 1, w, h),
            PxRect {
                x0: 1024,
                y0: 512,
                x1: 1200,
                y1: 700
            }
        );
        assert!(tile_rect(3, 0, w, h).is_empty());
    }

    #[test]
    fn tiles_cover_visible_region() {
        let (w, h) = (1200, 1100);
        let all = tiles_in(
            w,
            h,
            PxRect {
                x0: -50,
                y0: -50,
                x1: 5000,
                y1: 5000,
            },
        );
        assert_eq!(all.len(), 3 * 3);
        // A region inside one tile.
        assert_eq!(
            tiles_in(
                w,
                h,
                PxRect {
                    x0: 10,
                    y0: 10,
                    x1: 20,
                    y1: 20
                }
            ),
            vec![(0, 0)]
        );
        // A region straddling a tile boundary.
        assert_eq!(
            tiles_in(
                w,
                h,
                PxRect {
                    x0: 500,
                    y0: 600,
                    x1: 530,
                    y1: 610
                }
            ),
            vec![(0, 1), (1, 1)]
        );
        // Ending exactly on a boundary does not pull in the next tile.
        assert_eq!(
            tiles_in(
                w,
                h,
                PxRect {
                    x0: 0,
                    y0: 0,
                    x1: 512,
                    y1: 512
                }
            ),
            vec![(0, 0)]
        );
        // Outside the page.
        assert!(
            tiles_in(
                w,
                h,
                PxRect {
                    x0: 1300,
                    y0: 0,
                    x1: 1400,
                    y1: 100
                }
            )
            .is_empty()
        );
        // Tiles from tiles_in cover the union of their rects exactly.
        let covered: i64 = all
            .iter()
            .map(|&(tx, ty)| {
                let r = tile_rect(tx, ty, w, h);
                r.width() as i64 * r.height() as i64
            })
            .sum();
        assert_eq!(covered, w as i64 * h as i64);
    }
}
