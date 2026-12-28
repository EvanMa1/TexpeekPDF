//! The look of the window around the pages: its colors, its icons, and the
//! small widgets drawn with them.
//!
//! There is one light and one dark look, chosen by the system's theme. A
//! page color (see [`crate::paper`]) changes the pages only, never these.

use egui::epaint::{PathShape, PathStroke};
use egui::{
    Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Response, Sense, Shadow, Stroke,
    StrokeKind, TextStyle, Ui, Vec2, pos2, vec2,
};

use crate::paper::Look;

/// The colors of the window in one of its two looks.
#[derive(Clone, Copy, Debug)]
pub struct Chrome {
    pub dark: bool,
    /// The area around the pages.
    pub canvas: Color32,
    /// The strip of tabs, behind them: darker than the toolbar, which the
    /// tab shown is one with.
    pub track: Color32,
    /// The toolbar, and the tab shown.
    pub bar: Color32,
    /// The outline sidebar.
    pub side: Color32,
    /// Hairlines between the parts.
    pub line: Color32,
    pub text: Color32,
    /// Text that matters less: labels, hints, icons.
    pub text2: Color32,
    /// The one accent: what is switched on, chosen or focused.
    pub accent: Color32,
    /// The fill of boxes that take text.
    pub field: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// The area around Night pages: darker than the pages, so that their edges
/// show.
pub const NIGHT_CANVAS: Color32 = rgb(0x111112);

static LIGHT: Chrome = Chrome {
    dark: false,
    canvas: rgb(0xE7E9EC),
    track: rgb(0xE5E7EB),
    bar: rgb(0xFFFFFF),
    side: rgb(0xF2F3F5),
    line: rgb(0xDADDE1),
    text: rgb(0x1F2328),
    text2: rgb(0x59626D),
    accent: rgb(0x2459C9),
    field: rgb(0xE9EBEE),
};

static DARK: Chrome = Chrome {
    dark: true,
    canvas: rgb(0x232529),
    track: rgb(0x16171A),
    bar: rgb(0x2A2D34),
    side: rgb(0x212328),
    line: rgb(0x3D414A),
    text: rgb(0xE1E2E6),
    text2: rgb(0xA3A6AE),
    accent: rgb(0x7DB4FF),
    field: rgb(0x373B43),
};

/// `over` at opacity `alpha` painted on `under`, as an opaque color.
pub fn mix(over: Color32, under: Color32, alpha: f32) -> Color32 {
    let c = |o: u8, u: u8| (o as f32 * alpha + u as f32 * (1.0 - alpha)).round() as u8;
    Color32::from_rgb(
        c(over.r(), under.r()),
        c(over.g(), under.g()),
        c(over.b(), under.b()),
    )
}

/// `color` at opacity `alpha`, to paint over whatever is there.
pub fn faded(color: Color32, alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (alpha * 255.0).round() as u8,
    )
}

impl Chrome {
    pub fn of(dark_mode: bool) -> &'static Chrome {
        if dark_mode { &DARK } else { &LIGHT }
    }

    /// The fill of menus and other things that float over the window.
    pub fn pop(&self) -> Color32 {
        mix(
            Color32::WHITE,
            self.bar,
            if self.dark { 0.06 } else { 0.55 },
        )
    }

    /// The fill of what is switched on or chosen, on a surface of color
    /// `base`.
    pub fn on(&self, base: Color32) -> Color32 {
        mix(self.accent, base, if self.dark { 0.18 } else { 0.12 })
    }

    /// The fill of what the pointer is over, on `base`.
    pub fn hover(&self, base: Color32) -> Color32 {
        mix(self.text, base, 0.07)
    }

    /// The fill of what is being pressed, on `base`.
    pub fn pressed(&self, base: Color32) -> Color32 {
        mix(self.text, base, 0.13)
    }

    /// The fill of a tab the pointer is over: on the way from that of the
    /// tabs behind to that of the tab shown.
    pub fn tab_hover(&self) -> Color32 {
        mix(self.bar, self.track, 0.45)
    }

    /// Text and line colors of the strip that reports an error, on the
    /// toolbar's color: fill, border and text.
    pub fn error(&self) -> (Color32, Color32, Color32) {
        let red = rgb(0xC4281C);
        let text = if self.dark {
            rgb(0xFFA79C)
        } else {
            rgb(0x9C1F15)
        };
        let k = if self.dark { 0.18 } else { 0.10 };
        (mix(red, self.bar, k), mix(red, self.bar, k + 0.20), text)
    }

    /// The scroll bar's color on the area around the pages, which is
    /// `canvas`: dark around Night pages even in the light look.
    pub fn thumb(&self, canvas: Color32) -> Color32 {
        let dark = crate::paper::luminance([canvas.r(), canvas.g(), canvas.b()]) < 0.2;
        if dark { Color32::WHITE } else { rgb(0x1F2328) }
    }

    fn shadow(&self, y: i8, blur: u8, alpha: f32) -> Shadow {
        Shadow {
            offset: [0, y],
            blur,
            spread: 0,
            color: faded(Color32::BLACK, if self.dark { alpha * 2.0 } else { alpha }),
        }
    }

    /// The frame of a menu or another thing that floats over the window.
    pub fn popup_frame(&self, radius: u8, padding: i8) -> egui::Frame {
        egui::Frame::NONE
            .fill(self.pop())
            .stroke(Stroke::new(1.0, self.line))
            .corner_radius(radius)
            .inner_margin(padding)
            .shadow(self.shadow(8, 24, 0.17))
    }

    /// The shadow of a card over the pages.
    pub fn card_shadow(&self) -> Shadow {
        self.shadow(10, 28, 0.22)
    }

    fn visuals(&self) -> egui::Visuals {
        let mut v = if self.dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let radius = CornerRadius::same(6);
        v.panel_fill = self.bar;
        v.window_fill = self.pop();
        v.window_stroke = Stroke::new(1.0, self.line);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        v.popup_shadow = self.shadow(8, 24, 0.17);
        v.window_shadow = self.shadow(10, 28, 0.2);
        v.extreme_bg_color = self.field;
        v.text_edit_bg_color = Some(self.field);
        v.faint_bg_color = self.hover(self.bar);
        v.hyperlink_color = self.accent;
        v.error_fg_color = self.error().2;
        v.weak_text_color = Some(self.text2);
        v.selection.bg_fill = mix(self.accent, self.pop(), 0.3);
        v.selection.stroke = Stroke::new(1.0, self.accent);
        v.text_cursor.stroke = Stroke::new(1.5, self.accent);
        v.slider_trailing_fill = true;

        let w = &mut v.widgets;
        w.noninteractive.bg_fill = self.bar;
        w.noninteractive.weak_bg_fill = self.bar;
        w.noninteractive.bg_stroke = Stroke::new(1.0, self.line);
        w.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        w.noninteractive.corner_radius = radius;
        for (state, fill) in [
            (&mut w.inactive, self.field),
            (&mut w.hovered, self.hover(self.field)),
            (&mut w.active, self.pressed(self.field)),
            (&mut w.open, self.hover(self.field)),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::NONE;
            state.fg_stroke = Stroke::new(1.0, self.text);
            state.corner_radius = radius;
            state.expansion = 0.0;
        }
        v
    }
}

/// Sets the window's two looks and its text sizes.
pub fn install(ctx: &egui::Context) {
    ctx.set_visuals_of(egui::Theme::Light, LIGHT.visuals());
    ctx.set_visuals_of(egui::Theme::Dark, DARK.visuals());
    ctx.all_styles_mut(|s| {
        let size = |px: f32| FontId::new(px, FontFamily::Proportional);
        s.text_styles = [
            (TextStyle::Small, size(11.0)),
            (TextStyle::Body, size(13.0)),
            (TextStyle::Button, size(13.0)),
            (TextStyle::Heading, size(15.0)),
            (
                TextStyle::Monospace,
                FontId::new(12.0, FontFamily::Monospace),
            ),
        ]
        .into();
        s.spacing.item_spacing = vec2(4.0, 4.0);
        s.spacing.button_padding = vec2(8.0, 4.0);
        s.spacing.menu_margin = egui::Margin::same(5);
        s.interaction.tooltip_delay = 0.5;
    });
}

/// The small text of labels and numbers beside the main text.
pub fn small() -> FontId {
    FontId::new(12.0, FontFamily::Proportional)
}

/// Text for a caption in capitals, such as OUTLINE: small and spaced out.
pub fn caption(ui: &Ui, text: &str, color: Color32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: FontId::new(11.0, FontFamily::Proportional),
            extra_letter_spacing: 0.7,
            color,
            ..Default::default()
        },
    );
    ui.painter().layout_job(job)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Sidebar,
    Open,
    Minus,
    Plus,
    Fit,
    Down,
    Right,
    Up,
    Check,
    Alert,
    Search,
    Back,
    Forward,
    Close,
    Menu,
    Pin,
    /// The buttons of the window: to the taskbar, to the whole screen, and
    /// back from there. That to close it is `Close`.
    Minimize,
    Maximize,
    Restore,
    /// A sheet of paper, for the window with no document. Drawn in a box
    /// of 44, the others in one of 16.
    Page,
}

/// A part of an icon, in the icon's own coordinates.
enum Part {
    /// An open line through these points.
    Line(&'static [(f32, f32)]),
    /// A closed outline through these points.
    Outline(&'static [(f32, f32)]),
    Circle(f32, f32, f32),
    /// A rectangle with rounded corners: left, top, width, height, radius.
    Round(f32, f32, f32, f32, f32),
    Dot(f32, f32),
}

impl Icon {
    fn parts(self) -> &'static [Part] {
        use Part::*;
        match self {
            Icon::Sidebar => &[
                Round(2.0, 3.0, 12.0, 10.0, 2.0),
                Line(&[(6.5, 3.0), (6.5, 13.0)]),
            ],
            Icon::Open => &[Outline(&[
                (2.0, 12.0),
                (2.0, 4.5),
                (2.3, 3.8),
                (3.0, 3.5),
                (6.2, 3.5),
                (7.8, 5.3),
                (13.0, 5.3),
                (13.7, 5.6),
                (14.0, 6.3),
                (14.0, 12.0),
                (13.7, 12.7),
                (13.0, 13.0),
                (3.0, 13.0),
                (2.3, 12.7),
            ])],
            Icon::Minus => &[Line(&[(3.5, 8.0), (12.5, 8.0)])],
            Icon::Plus => &[
                Line(&[(3.5, 8.0), (12.5, 8.0)]),
                Line(&[(8.0, 3.5), (8.0, 12.5)]),
            ],
            Icon::Fit => &[
                Line(&[(2.5, 3.0), (2.5, 13.0)]),
                Line(&[(13.5, 3.0), (13.5, 13.0)]),
                Line(&[(5.2, 8.0), (10.8, 8.0)]),
                Line(&[(6.8, 6.2), (5.0, 8.0), (6.8, 9.8)]),
                Line(&[(9.2, 6.2), (11.0, 8.0), (9.2, 9.8)]),
            ],
            Icon::Down => &[Line(&[(4.5, 6.5), (8.0, 10.0), (11.5, 6.5)])],
            Icon::Right => &[Line(&[(6.5, 4.5), (10.0, 8.0), (6.5, 11.5)])],
            Icon::Up => &[Line(&[(4.5, 9.5), (8.0, 6.0), (11.5, 9.5)])],
            Icon::Check => &[Line(&[(3.5, 8.5), (6.5, 11.5), (12.5, 4.5)])],
            Icon::Alert => &[
                Circle(8.0, 8.0, 6.0),
                Line(&[(8.0, 5.0), (8.0, 8.5)]),
                Dot(8.0, 11.0),
            ],
            Icon::Search => &[Circle(7.0, 7.0, 4.2), Line(&[(10.2, 10.2), (13.5, 13.5)])],
            Icon::Back => &[
                Line(&[(13.0, 8.0), (3.5, 8.0)]),
                Line(&[(7.5, 4.0), (3.5, 8.0), (7.5, 12.0)]),
            ],
            Icon::Forward => &[
                Line(&[(3.0, 8.0), (12.5, 8.0)]),
                Line(&[(8.5, 4.0), (12.5, 8.0), (8.5, 12.0)]),
            ],
            Icon::Close => &[
                Line(&[(4.5, 4.5), (11.5, 11.5)]),
                Line(&[(11.5, 4.5), (4.5, 11.5)]),
            ],
            Icon::Menu => &[
                Line(&[(2.5, 4.0), (13.5, 4.0)]),
                Line(&[(2.5, 8.0), (13.5, 8.0)]),
                Line(&[(2.5, 12.0), (13.5, 12.0)]),
            ],
            Icon::Pin => &[
                Line(&[(5.0, 2.5), (11.0, 2.5)]),
                Line(&[
                    (6.0, 2.5),
                    (6.0, 6.5),
                    (4.0, 9.5),
                    (12.0, 9.5),
                    (10.0, 6.5),
                    (10.0, 2.5),
                ]),
                Line(&[(8.0, 9.5), (8.0, 14.0)]),
            ],
            Icon::Minimize => &[Line(&[(3.0, 8.0), (13.0, 8.0)])],
            Icon::Maximize => &[Round(3.0, 3.0, 10.0, 10.0, 1.0)],
            Icon::Restore => &[
                Round(3.0, 5.0, 8.0, 8.0, 1.0),
                Line(&[
                    (5.5, 5.0),
                    (5.5, 3.0),
                    (13.0, 3.0),
                    (13.0, 10.5),
                    (11.0, 10.5),
                ]),
            ],
            Icon::Page => &[
                Outline(&[
                    (12.0, 5.0),
                    (26.0, 5.0),
                    (34.0, 13.0),
                    (34.0, 37.0),
                    (33.4, 38.4),
                    (32.0, 39.0),
                    (12.0, 39.0),
                    (10.6, 38.4),
                    (10.0, 37.0),
                    (10.0, 7.0),
                    (10.6, 5.6),
                ]),
                Line(&[(26.0, 5.0), (26.0, 13.0), (34.0, 13.0)]),
                Line(&[(16.0, 23.0), (28.0, 23.0)]),
                Line(&[(16.0, 29.0), (24.0, 29.0)]),
            ],
        }
    }

    fn grid(self) -> f32 {
        if self == Icon::Page { 44.0 } else { 16.0 }
    }
}

/// Draws `icon`, `size` across and centred on `center`, in lines of
/// `color`.
pub fn paint_icon(painter: &egui::Painter, icon: Icon, center: Pos2, size: f32, color: Color32) {
    let k = size / icon.grid();
    let width = 1.5 * (size / 16.0).clamp(0.9, 1.4).min(k.max(0.9) * 1.5);
    paint_icon_in(painter, icon, center, size, width, color);
}

/// The same in lines `width` wide.
pub fn paint_icon_in(
    painter: &egui::Painter,
    icon: Icon,
    center: Pos2,
    size: f32,
    width: f32,
    color: Color32,
) {
    let k = size / icon.grid();
    let origin = center - Vec2::splat(size / 2.0);
    let at = |(x, y): (f32, f32)| origin + vec2(x, y) * k;
    let stroke = Stroke::new(width, color);
    for part in icon.parts() {
        match *part {
            Part::Line(points) => {
                let points: Vec<Pos2> = points.iter().map(|&p| at(p)).collect();
                // Round ends, as the joints are.
                for &end in [points.first(), points.last()].into_iter().flatten() {
                    painter.circle_filled(end, width / 2.0, color);
                }
                painter.add(PathShape::line(points, PathStroke::new(width, color)));
            }
            Part::Outline(points) => {
                let points: Vec<Pos2> = points.iter().map(|&p| at(p)).collect();
                painter.add(PathShape::closed_line(
                    points,
                    PathStroke::new(width, color),
                ));
            }
            Part::Circle(x, y, r) => {
                painter.circle_stroke(at((x, y)), r * k, stroke);
            }
            Part::Round(x, y, w, h, r) => {
                let rect = Rect::from_min_size(at((x, y)), vec2(w, h) * k);
                painter.rect_stroke(rect, r * k, stroke, StrokeKind::Middle);
            }
            Part::Dot(x, y) => {
                painter.circle_filled(at((x, y)), width * 0.6, color);
            }
        }
    }
}

/// Draws texpeek's icon in `rect`, as in `scripts/icon.py`.
pub fn paint_logo(painter: &egui::Painter, rect: Rect) {
    let k = rect.width() / 64.0;
    let at = |x: f32, y: f32| rect.min + vec2(x, y) * k;
    let part = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::from_min_max(at(x0, y0), at(x1, y1));
    painter.rect_filled(rect, 15.0 * k, rgb(0x2F63D2));
    let sheet = [
        (14.0, 9.0),
        (38.0, 9.0),
        (50.0, 21.0),
        (50.0, 55.0),
        (14.0, 55.0),
    ];
    let sheet = sheet.map(|(x, y)| at(x, y)).to_vec();
    painter.add(egui::Shape::convex_polygon(
        sheet,
        Color32::WHITE,
        Stroke::NONE,
    ));
    let fold = [(38.0, 9.0), (50.0, 21.0), (38.0, 21.0)];
    let fold = fold.map(|(x, y)| at(x, y)).to_vec();
    painter.add(egui::Shape::convex_polygon(
        fold,
        rgb(0xB9CAF3),
        Stroke::NONE,
    ));
    painter.rect_filled(part(19.0, 23.0, 33.0, 26.5), 0.0, rgb(0xC3CCDC));
    painter.rect_filled(part(18.0, 31.5, 46.0, 41.0), k, rgb(0xFFE27A));
    painter.rect_filled(part(19.0, 46.0, 45.0, 49.5), 0.0, rgb(0xC3CCDC));
}

/// What a button drawn with an icon looks like.
pub struct IconButton<'a> {
    pub chrome: &'a Chrome,
    pub icon: Icon,
    /// What the pointer resting on it says.
    pub tip: &'a str,
    /// The color of what it lies on.
    pub base: Color32,
    /// Drawn as switched on.
    pub on: bool,
    pub enabled: bool,
    /// The button's and the icon's sizes.
    pub size: f32,
    pub icon_size: f32,
}

impl<'a> IconButton<'a> {
    /// A toolbar button.
    pub fn new(chrome: &'a Chrome, icon: Icon, tip: &'a str) -> IconButton<'a> {
        IconButton {
            chrome,
            icon,
            tip,
            base: chrome.bar,
            on: false,
            enabled: true,
            size: 28.0,
            icon_size: 16.0,
        }
    }

    pub fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// A smaller one, on a surface of color `base`.
    pub fn small(mut self, base: Color32) -> Self {
        self.base = base;
        self.size = 26.0;
        self.icon_size = 14.0;
        self
    }

    /// One for the foot of a card.
    pub fn tiny(mut self) -> Self {
        self.size = 20.0;
        self.icon_size = 13.0;
        self
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let c = self.chrome;
        let sense = if self.enabled {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(self.size), sense);
        if ui.is_rect_visible(rect) {
            let fill = if self.on {
                Some(c.on(self.base))
            } else if !self.enabled {
                None
            } else if response.is_pointer_button_down_on() {
                Some(c.pressed(self.base))
            } else if response.hovered() || response.has_focus() {
                Some(c.hover(self.base))
            } else {
                None
            };
            if let Some(fill) = fill {
                ui.painter().rect_filled(rect, 6.0, fill);
            }
            let color = if self.on {
                c.accent
            } else if self.enabled {
                c.text2
            } else {
                mix(c.text2, self.base, 0.42)
            };
            paint_icon(
                ui.painter(),
                self.icon,
                rect.center(),
                self.icon_size,
                color,
            );
        }
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, self.enabled, self.tip));
        if self.enabled {
            response.on_hover_text(self.tip)
        } else {
            response
        }
    }
}

/// A short upright hairline between groups of toolbar buttons.
pub fn divider(ui: &mut Ui, chrome: &Chrome) {
    let (rect, _) = ui.allocate_exact_size(vec2(9.0, 16.0), Sense::hover());
    ui.painter().vline(
        rect.center().x,
        rect.y_range(),
        Stroke::new(1.0, chrome.line),
    );
}

/// A disc showing a page color: half paper, half ink, with a ring of
/// `ring` to set it off from what it lies on.
pub fn swatch(painter: &egui::Painter, center: Pos2, diameter: f32, look: Look, ring: Color32) {
    let r = diameter / 2.0;
    let color = |c: [u8; 3]| Color32::from_rgb(c[0], c[1], c[2]);
    painter.circle_filled(center, r, color(look.paper));
    // The lower right half, from the upper right round to the lower left.
    let half: Vec<Pos2> = (0..=16)
        .map(|i| {
            let a = (-45.0 + 180.0 * i as f32 / 16.0).to_radians();
            center + r * vec2(a.cos(), a.sin())
        })
        .collect();
    painter.add(egui::Shape::convex_polygon(
        half,
        color(look.ink()),
        Stroke::NONE,
    ));
    painter.circle_stroke(center, r - 0.75, Stroke::new(1.5, ring));
}

/// One row of a menu: `height` high, filled when it is the chosen one or
/// the pointer is over it. `paint` draws what is in it.
pub fn menu_row(
    ui: &mut Ui,
    chrome: &Chrome,
    height: f32,
    chosen: bool,
    paint: impl FnOnce(&egui::Painter, Rect),
) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    if ui.is_rect_visible(rect) {
        let pop = chrome.pop();
        let fill = if chosen {
            Some(chrome.on(pop))
        } else if response.is_pointer_button_down_on() {
            Some(chrome.pressed(pop))
        } else if response.hovered() {
            Some(chrome.hover(pop))
        } else {
            None
        };
        if let Some(fill) = fill {
            ui.painter().rect_filled(rect, 6.0, fill);
        }
        paint(ui.painter(), rect);
    }
    response
}

/// A slider for one channel of a color, from 0 to 255: a thin track filled
/// up to a round handle. Returns whether the value changed.
pub fn channel_slider(ui: &mut Ui, chrome: &Chrome, width: f32, value: &mut u8) -> bool {
    const HANDLE: f32 = 14.0;
    // Higher than the handle, to be easier to hit.
    let (rect, mut response) = ui.allocate_exact_size(vec2(width, 22.0), Sense::click_and_drag());
    let (left, right) = (rect.left() + HANDLE / 2.0, rect.right() - HANDLE / 2.0);
    let old = *value;
    if let Some(p) = response.interact_pointer_pos() {
        let t = ((p.x - left) / (right - left).max(1.0)).clamp(0.0, 1.0);
        *value = (t * 255.0).round() as u8;
        // For the arrows. A click gives it to nothing but a text box.
        response.request_focus();
    }
    if response.has_focus() {
        // The arrows move the handle, not the focus.
        let arrows = egui::EventFilter {
            horizontal_arrows: true,
            ..Default::default()
        };
        ui.memory_mut(|m| m.set_focus_lock_filter(response.id, arrows));
        let step = ui.input(|i| {
            i.num_presses(egui::Key::ArrowRight) as i32 - i.num_presses(egui::Key::ArrowLeft) as i32
        });
        *value = (*value as i32 + step).clamp(0, 255) as u8;
    }
    if ui.is_rect_visible(rect) {
        let pop = chrome.pop();
        let x = left + (right - left) * *value as f32 / 255.0;
        let y = rect.center().y;
        let track = |x0: f32, x1: f32| Rect::from_min_max(pos2(x0, y - 2.0), pos2(x1, y + 2.0));
        let painter = ui.painter();
        painter.rect_filled(
            track(rect.left(), rect.right()),
            2.0,
            mix(chrome.text, pop, 0.14),
        );
        painter.rect_filled(track(rect.left(), x), 2.0, chrome.accent);
        painter.circle_filled(pos2(x, y), HANDLE / 2.0, Color32::WHITE);
        painter.circle_stroke(
            pos2(x, y),
            HANDLE / 2.0 - 0.75,
            Stroke::new(1.5, chrome.accent),
        );
    }
    let changed = *value != old;
    if changed {
        response.mark_changed();
    }
    changed
}

/// A hairline between groups of menu rows.
pub fn menu_line(ui: &mut Ui, chrome: &Chrome) {
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 7.0), Sense::hover());
    ui.painter().hline(
        line.shrink2(vec2(8.0, 0.0)).x_range(),
        line.center().y,
        Stroke::new(1.0, chrome.line),
    );
}

/// Shows a text that can be long, as a path, while the pointer rests on
/// what `response` is of: in a narrow window it is broken into lines.
pub fn hint(response: Response, text: &str) {
    response.on_hover_ui(|ui| {
        let room = ui.ctx().content_rect().width() - 24.0;
        ui.set_max_width(room.min(ui.spacing().tooltip_width));
        ui.label(text);
    });
}

/// How wide the menu of a right click is.
pub const MENU_WIDTH: f32 = 200.0;

/// A row of the menu of a right click, with the keys that do the same.
/// Returns whether it was chosen, and closes the menu then.
pub fn menu_item(ui: &mut egui::Ui, chrome: &Chrome, label: &str, keys: &str) -> bool {
    let body = egui::TextStyle::Body.resolve(ui.style());
    let row = menu_row(ui, chrome, 28.0, false, |painter, rect| {
        painter.text(
            pos2(rect.left() + 8.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            label,
            body,
            chrome.text,
        );
        painter.text(
            pos2(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            keys,
            egui::FontId::proportional(11.0),
            chrome.text2,
        );
    });
    if row.clicked() {
        ui.close();
    }
    row.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color32) -> f32 {
        crate::paper::luminance([c.r(), c.g(), c.b()])
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Text and icons stay readable on everything they are drawn on, in
    /// both looks.
    #[test]
    fn text_reads_on_every_surface() {
        for c in [&LIGHT, &DARK] {
            let pop = c.pop();
            let (error_fill, _, error_text) = c.error();
            for (name, fg, bg) in [
                ("text on bar", c.text, c.bar),
                ("text on tab pointed at", c.text, c.tab_hover()),
                ("label on tab", c.text2, c.track),
                ("text on side", c.text, c.side),
                ("text on field", c.text, c.field),
                ("text on menu", c.text, pop),
                ("text on chosen row", c.text, c.on(pop)),
                ("text on current entry", c.text, c.on(c.side)),
                ("label on bar", c.text2, c.bar),
                ("label on side", c.text2, c.side),
                ("label on field", c.text2, c.field),
                ("label on menu", c.text2, pop),
                ("accent on switched on", c.accent, c.on(c.bar)),
                ("error", error_text, error_fill),
            ] {
                let k = contrast(fg, bg);
                assert!(k >= 4.5, "{name}, dark {}: {k}", c.dark);
            }
        }
        assert_eq!(
            mix(Color32::WHITE, Color32::BLACK, 0.5),
            Color32::from_gray(128)
        );
    }

    #[test]
    fn icons_fit_their_boxes() {
        use Icon::*;
        for icon in [
            Sidebar, Open, Minus, Plus, Fit, Down, Right, Up, Check, Alert, Search, Back, Forward,
            Close, Menu, Minimize, Maximize, Restore, Page,
        ] {
            let g = icon.grid();
            let inside = |(x, y): (f32, f32)| (0.0..=g).contains(&x) && (0.0..=g).contains(&y);
            for part in icon.parts() {
                match *part {
                    Part::Line(p) | Part::Outline(p) => {
                        assert!(p.len() >= 2 && p.iter().all(|&q| inside(q)), "{icon:?}");
                    }
                    Part::Circle(x, y, r) => {
                        assert!(inside((x - r, y - r)) && inside((x + r, y + r)));
                    }
                    Part::Round(x, y, w, h, _) => assert!(inside((x, y)) && inside((x + w, y + h))),
                    Part::Dot(x, y) => assert!(inside((x, y))),
                }
            }
        }
    }

    /// The arrows move the slider clicked last, one step each.
    #[test]
    fn the_arrows_move_the_slider_clicked() {
        let ctx = egui::Context::default();
        let mut values = [100u8, 100];
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(200.0, 100.0))),
                events,
                ..Default::default()
            };
            let mut at = Vec::new();
            let mut out = ctx.run_ui(input, |ui| {
                let chrome = Chrome::of(false);
                for v in &mut values {
                    at.push(ui.next_widget_position());
                    channel_slider(ui, chrome, 120.0, v);
                }
            });
            out.textures_delta.clear();
            (values, at)
        };
        let (_, at) = frame(Vec::new());
        let click = |pressed| egui::Event::PointerButton {
            pos: at[1] + vec2(60.0, 0.0),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(at[1] + vec2(60.0, 0.0))]);
        frame(vec![click(true)]);
        let (clicked, _) = frame(vec![click(false)]);
        assert_eq!(clicked[0], 100);
        assert_ne!(clicked[1], 100);
        frame(vec![key(egui::Key::ArrowRight)]);
        frame(vec![key(egui::Key::ArrowRight)]);
        let (moved, _) = frame(vec![key(egui::Key::ArrowLeft)]);
        assert_eq!(moved, [100, clicked[1] + 1]);
    }
}
