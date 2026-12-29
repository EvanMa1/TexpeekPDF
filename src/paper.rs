//! Page colors: how paper and ink are drawn.
//!
//! A page color changes the pages only; the rest of the window keeps its
//! look. White leaves a document as it is. Green, Sepia and a light color
//! of the user's own tint the paper and leave black ink black. Night, and
//! a dark color of the user's own, draw light text on dark paper (see
//! `render::darken`).

use crate::words::Words;

/// The paper of the Green preset: toned down from the common bright green.
/// No green is known to protect the eyes; this one is simply less bright
/// than white (68% of its luminance) and low in chroma, with black text
/// still at a contrast above 12:1.
pub const GREEN: [u8; 3] = [202, 220, 197];
pub const SEPIA: [u8; 3] = [243, 231, 209];
/// What white paper and black ink become on Night pages.
pub const NIGHT: [u8; 3] = [30, 30, 30];
pub const LIGHT_INK: [u8; 3] = [212, 212, 212];
/// The color Custom starts out with.
pub const DEFAULT_CUSTOM: [u8; 3] = [216, 216, 208];

/// Which page color is chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Paper {
    #[default]
    White,
    Green,
    Sepia,
    Night,
    /// The color the user set by its red, green and blue.
    Custom,
}

impl Paper {
    pub const PRESETS: [Paper; 4] = [Paper::White, Paper::Green, Paper::Sepia, Paper::Night];

    /// The name shown in the menu.
    pub fn name(self, words: &Words) -> &'static str {
        match self {
            Paper::White => words.white,
            Paper::Green => words.green,
            Paper::Sepia => words.sepia,
            Paper::Night => words.night,
            Paper::Custom => words.custom,
        }
    }

    /// The word it is remembered by between runs.
    pub fn key(self) -> &'static str {
        match self {
            Paper::White => "white",
            Paper::Green => "green",
            Paper::Sepia => "sepia",
            Paper::Night => "night",
            Paper::Custom => "custom",
        }
    }

    pub fn from_key(key: &str) -> Option<Paper> {
        [
            Paper::White,
            Paper::Green,
            Paper::Sepia,
            Paper::Night,
            Paper::Custom,
        ]
        .into_iter()
        .find(|p| p.key() == key)
    }

    /// How pages of this color are drawn, `custom` being the user's own.
    pub fn look(self, custom: [u8; 3]) -> Look {
        match self {
            Paper::White => Look::WHITE,
            Paper::Green => Look::light(GREEN),
            Paper::Sepia => Look::light(SEPIA),
            Paper::Night => Look {
                paper: NIGHT,
                dark: true,
            },
            Paper::Custom => Look::of(custom),
        }
    }
}

/// How pages are drawn: the color white paper becomes, and whether ink is
/// drawn light on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Look {
    pub paper: [u8; 3],
    pub dark: bool,
}

impl Look {
    /// That of the PDF itself.
    pub const WHITE: Look = Look {
        paper: [255, 255, 255],
        dark: false,
    };

    fn light(paper: [u8; 3]) -> Look {
        Look { paper, dark: false }
    }

    /// The look of paper of any color: ink is drawn light where that reads
    /// better than black ink does.
    pub fn of(paper: [u8; 3]) -> Look {
        let contrast = |look: Look| {
            let (a, b) = (luminance(look.paper), luminance(look.ink()));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        let (light, dark) = (Look { paper, dark: false }, Look { paper, dark: true });
        if contrast(dark) > contrast(light) {
            dark
        } else {
            light
        }
    }

    /// The paper color tiles of this look are rendered on, for a
    /// [`TileKey`](crate::tiles::TileKey): None for light looks, whose
    /// tiles are rendered on white and tinted when drawn.
    pub(crate) fn rendered_dark(self) -> Option<[u8; 3]> {
        self.dark.then_some(self.paper)
    }

    /// The color white-paper tiles are multiplied by when drawn.
    pub(crate) fn tint(self) -> [u8; 3] {
        if self.dark {
            [255, 255, 255]
        } else {
            self.paper
        }
    }

    /// The color white-paper tiles are multiplied by where they are gone
    /// over with a felt pen of this color.
    pub(crate) fn tinted(self, color: [u8; 3]) -> [u8; 3] {
        let tint = self.tint();
        [0, 1, 2].map(|i| (color[i] as u32 * tint[i] as u32 / 255) as u8)
    }

    /// What black ink becomes.
    pub(crate) fn ink(self) -> [u8; 3] {
        if self.dark {
            LIGHT_INK
        } else {
            // Near black, tinted like everything else on the page.
            self.paper.map(|c| (27 * c as u32 / 255) as u8)
        }
    }
}

/// Relative luminance of an sRGB color, from 0 (black) to 1 (white).
pub fn luminance(rgb: [u8; 3]) -> f32 {
    let lin = |c: u8| {
        let c = c as f32 / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_and_their_words() {
        for p in Paper::PRESETS.into_iter().chain([Paper::Custom]) {
            assert_eq!(Paper::from_key(p.key()), Some(p));
        }
        assert_eq!(Paper::from_key("purple"), None);
        assert_eq!(Paper::White.look([0, 0, 0]).tint(), [255, 255, 255]);
        assert_eq!(Paper::Green.look([0, 0, 0]).tint(), GREEN);
        assert!(!Paper::Sepia.look([0, 0, 0]).dark);
        let night = Paper::Night.look([255, 255, 255]);
        assert_eq!(night.rendered_dark(), Some(NIGHT));
        assert_eq!(night.tint(), [255, 255, 255]);
        assert_eq!(night.ink(), LIGHT_INK);
    }

    #[test]
    fn a_dark_color_of_ones_own_gets_light_ink() {
        // Light and medium colors tint the paper and keep black ink.
        for c in [[255, 255, 255], DEFAULT_CUSTOM, GREEN, [128, 128, 128]] {
            let look = Paper::Custom.look(c);
            assert!(!look.dark, "{c:?}");
            assert_eq!(look.rendered_dark(), None);
            assert_eq!(look.tint(), c);
        }
        // Dark ones are drawn like Night, on that color.
        for c in [[0, 0, 0], NIGHT, [10, 20, 60], [70, 70, 70]] {
            let look = Paper::Custom.look(c);
            assert!(look.dark, "{c:?}");
            assert_eq!(look.rendered_dark(), Some(c));
        }
        // Either way the text keeps a contrast of at least 3.5:1.
        for v in 0..=255u8 {
            let look = Look::of([v, v, v]);
            let (a, b) = (luminance(look.paper), luminance(look.ink()));
            let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(contrast > 3.5, "grey {v}: {contrast}");
        }
    }

    #[test]
    fn green_is_dimmer_than_white_and_still_reads_well() {
        let l = luminance(GREEN);
        assert!((0.66..0.70).contains(&l), "{l}");
        let ink = Look::of(GREEN).ink();
        assert!((l + 0.05) / (luminance(ink) + 0.05) > 12.0);
    }
}
