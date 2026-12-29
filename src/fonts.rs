//! Lazy CJK font fallback for the UI.
//!
//! egui's built-in fonts have no Chinese, Japanese or Korean glyphs, so a file
//! name such as `论文.pdf` would show as boxes. When such text first needs to
//! be shown, we load a CJK font installed on the system and add it as the
//! lowest-priority fallback. Loading it lazily keeps startup fast and memory
//! low for the common all-ASCII case (Microsoft YaHei alone is ~20 MB).

use std::path::PathBuf;

use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
use egui::{FontData, FontFamily, FontId};

/// Whether `s` contains characters the default egui fonts likely lack.
pub fn needs_cjk(s: &str) -> bool {
    s.chars().any(is_cjk)
}

fn is_cjk(c: char) -> bool {
    let c = c as u32;
    (0x2E80..=0x9FFF).contains(&c) // CJK radicals .. unified ideographs, kana
        || (0xAC00..=0xD7AF).contains(&c) // Hangul syllables
        || (0xF900..=0xFAFF).contains(&c) // CJK compatibility ideographs
        || (0xFF00..=0xFFEF).contains(&c) // full-width forms
        || (0x20000..=0x3FFFF).contains(&c) // CJK extensions
}

fn candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if cfg!(windows) {
        let windir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let fonts = windir.join("Fonts");
        for name in [
            "msyh.ttc",
            "msyh.ttf",
            "Deng.ttf",
            "simsun.ttc",
            "msgothic.ttc",
            "malgun.ttf",
        ] {
            v.push(fonts.join(name));
        }
    } else if cfg!(target_os = "macos") {
        for p in [
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
        ] {
            v.push(PathBuf::from(p));
        }
    } else {
        for p in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ] {
            v.push(PathBuf::from(p));
        }
    }
    v
}

/// The font the system's own windows use, where it is a file to read.
fn ui_font() -> Option<PathBuf> {
    if cfg!(windows) {
        let windir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        Some(windir.join("Fonts").join("segoeui.ttf"))
    } else {
        None
    }
}

/// Shows the window's text in the system's own font (on Windows, Segoe
/// UI), ahead of egui's built-in one, which stays for what it lacks.
/// Without one to read, the built-in font is used.
pub fn install_ui_font(ctx: &egui::Context) {
    let Some(bytes) = ui_font().and_then(|p| std::fs::read(p).ok()) else {
        return;
    };
    ctx.add_font(FontInsert::new(
        "system-ui",
        FontData::from_owned(bytes),
        vec![InsertFontFamily {
            family: FontFamily::Proportional,
            priority: FontPriority::Highest,
        }],
    ));
}

/// Adds a system CJK font as a fallback. Returns false if none was found.
pub fn install_cjk_fallback(ctx: &egui::Context) -> bool {
    for path in candidates() {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        // Index 0 of a .ttc collection is the regular face of the main family.
        let data = FontData::from_owned(bytes);
        ctx.add_font(FontInsert::new(
            "cjk-fallback",
            data,
            vec![
                InsertFontFamily {
                    family: FontFamily::Proportional,
                    priority: FontPriority::Lowest,
                },
                InsertFontFamily {
                    family: FontFamily::Monospace,
                    priority: FontPriority::Lowest,
                },
            ],
        ));
        return true;
    }
    false
}

/// Remembers whether the fallback was installed, so it is loaded at most once.
#[derive(Default)]
pub struct CjkFallback {
    tried: bool,
}

impl CjkFallback {
    pub fn ensure_for(&mut self, ctx: &egui::Context, text: &str) {
        // A program that shows PDFs with texpeek may have brought such a font.
        if !self.tried && needs_cjk(text) && !has_cjk(ctx, text) {
            self.tried = true;
            if !install_cjk_fallback(ctx) {
                eprintln!("texpeek: no CJK font found; some file names may not display");
            }
        }
    }
}

/// Whether the fonts that are there have what is Chinese, Japanese or Korean in
/// `text`.
fn has_cjk(ctx: &egui::Context, text: &str) -> bool {
    let font = FontId::proportional(13.0);
    let mut cjk = text.chars().filter(|c| is_cjk(*c));
    ctx.fonts_mut(|fonts| cjk.all(|c| fonts.has_glyph(&font, c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_cjk() {
        assert!(!needs_cjk("thesis-v2.pdf"));
        assert!(!needs_cjk("Café résumé.pdf"));
        assert!(needs_cjk("论文.pdf"));
        assert!(needs_cjk("レポート.pdf"));
        assert!(needs_cjk("보고서.pdf"));
        assert!(needs_cjk("full\u{FF08}width\u{FF09}"));
    }

    #[test]
    fn a_font_that_is_there_is_enough() {
        // It has two letters, 论 and 文.
        let squares = include_bytes!("../tests/fixtures/two-squares.ttf");
        let ctx = egui::Context::default();
        ctx.add_font(FontInsert::new(
            "squares",
            FontData::from_static(squares),
            vec![InsertFontFamily {
                family: FontFamily::Proportional,
                priority: FontPriority::Lowest,
            }],
        ));
        let mut cjk = CjkFallback::default();
        cjk.ensure_for(&ctx, "a \u{E000} 论文.pdf");
        assert!(!cjk.tried);
        cjk.ensure_for(&ctx, "论文集.pdf");
        assert!(cjk.tried);
    }
}
