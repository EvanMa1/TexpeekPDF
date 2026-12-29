//! The strip of tabs above the toolbar. The tab shown is one with the
//! toolbar, the brightest part of the window's top; the others are in the
//! darker track behind it.

use std::path::{Component, Path};

use egui::emath::GuiRounding as _;
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2, pos2, vec2};

use crate::chrome::{self, Chrome, Icon, MENU_WIDTH, menu_item};

/// The height of the strip, and where the tabs in it begin. The tab shown
/// goes on to the toolbar; the others end as far above it as they begin
/// below the top.
pub const STRIP: f32 = 36.0;
const TOP: f32 = 5.0;
const TAB: f32 = STRIP - TOP;
const BELOW: f32 = 5.0;
/// The tab shown is rounded at the top, and at the bottom it widens into the
/// toolbar in a curve on either side of it, this far.
const ROUND: u8 = 8;
const FLARE: f32 = 6.0;
/// How wide a tab is: all are the same, as wide as there is room for. When
/// they would be narrower than the least, the strip scrolls.
const WIDTHS: std::ops::RangeInclusive<f32> = 100.0..=200.0;
const GAP: f32 = 2.0;
/// Left of the label, and right of it, where the close button is.
const PAD: f32 = 10.0;
const CLOSE_ROOM: f32 = 24.0;
const CLOSE: f32 = 18.0;
/// How far a tab has to be dragged off the strip to come loose from it.
pub const LOOSE: f32 = 24.0;

/// What was done to a tab; the number is its place in the strip.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Show(usize),
    Close(usize),
    CloseOthers(usize),
    ShowInFolder(usize),
    CopyPath(usize),
    /// From one place to another.
    Move(usize, usize),
    /// Dragged off the strip, it becomes a window of its own. The pointer
    /// holds it `along` its width, from 0 to 1.
    TakeOut {
        tab: usize,
        along: f32,
    },
    /// Dragged as the only one there is, it takes its window along.
    MoveWindow,
}

/// Whether the pointer at `p` has dragged a tab off the strip at the top of
/// a window as wide as `window`. Beside the tabs, but in the window, it is
/// still on it.
pub fn is_off(p: Pos2, window: Rect) -> bool {
    let strip = window.with_max_y(window.top() + STRIP);
    !strip.expand(LOOSE).contains(p)
}

/// Where the pointer holds a window that a tab was dragged out into: `room`
/// is that for tabs in it, and `along` how far along the tab it was, from 0
/// to 1.
pub fn grip(room: Rect, along: f32) -> Pos2 {
    let width = tab_width(room.width(), 1);
    // Not on the cross, nor beside the tab.
    let x = (along * width).clamp(PAD, (width - CLOSE_ROOM - PAD).max(PAD));
    pos2(room.left() + x, room.top() + TOP + (TAB - BELOW) / 2.0)
}

/// The width of each of `n` tabs in `room`.
pub fn tab_width(room: f32, n: usize) -> f32 {
    ((room + GAP) / n.max(1) as f32 - GAP)
        .floor()
        .clamp(*WIDTHS.start(), *WIDTHS.end())
}

/// Where in the strip a tab goes that is held at `x`, with `n` others there.
/// The first one begins at `left`, and each is `width` wide.
pub fn place(x: f32, left: f32, width: f32, n: usize) -> usize {
    (((x - left) / (width + GAP)).max(0.0) as usize).min(n)
}

/// How wide `n` tabs are together, each `width` wide.
pub fn width_of(n: usize, width: f32) -> f32 {
    ((width + GAP) * n as f32 - GAP).max(0.0)
}

/// Text of a path's component to compare: without case where file names
/// ignore it.
fn fold(s: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        s.to_lowercase()
    } else {
        s.to_owned()
    }
}

/// The folders a file is in, the nearest first.
fn folders(path: &Path) -> Vec<String> {
    let mut v: Vec<String> = path
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .filter(|c| !matches!(c, Component::RootDir | Component::CurDir))
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    v.reverse();
    v
}

/// Folders LaTeX is told to write its output to: they do not say which
/// document it is.
const OUTPUT: [&str; 5] = ["build", "out", "output", "_build", ".build"];

/// The titles of tabs showing `paths`: the file name; of files with the same
/// name, in front of it the folder that tells them apart, where it is still
/// read when the title is cut short.
pub fn labels(paths: &[&Path]) -> Vec<String> {
    let name = |p: &Path| {
        p.file_name()
            .map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into())
    };
    let names: Vec<String> = paths.iter().map(|p| name(p)).collect();
    let dirs: Vec<Vec<String>> = paths.iter().map(|p| folders(p)).collect();
    let titled = |i: usize| {
        let same: Vec<usize> = (0..paths.len())
            .filter(|&j| j != i && fold(&names[j]) == fold(&names[i]))
            .collect();
        if same.is_empty() {
            return names[i].clone();
        }
        // The nearest folder that no other one has at the same distance;
        // with no such folder, as many as it takes together.
        let folder = |skip_output: bool| {
            let of = |j: usize| -> Vec<String> {
                let keep = |d: &&String| !(skip_output && OUTPUT.contains(&fold(d).as_str()));
                dirs[j].iter().filter(keep).cloned().collect()
            };
            let own = of(i);
            let others: Vec<Vec<String>> = same.iter().map(|&j| of(j)).collect();
            let differs =
                |o: &Vec<String>, k: usize| o.get(k).map(|d| fold(d)) != Some(fold(&own[k]));
            if let Some(k) = (0..own.len()).find(|&k| others.iter().all(|o| differs(o, k))) {
                return Some(own[k].clone());
            }
            let k =
                (0..own.len()).find(|&k| others.iter().all(|o| (0..=k).any(|l| differs(o, l))))?;
            Some(
                own[..=k]
                    .iter()
                    .rev()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("/"),
            )
        };
        match folder(true).or_else(|| folder(false)) {
            Some(f) => format!("{f} · {}", names[i]),
            None => names[i].clone(),
        }
    };
    (0..paths.len()).map(titled).collect()
}

/// One tab, as the strip needs it.
pub struct Item<'a> {
    /// Its number, which stays the same when tabs are moved.
    pub id: u64,
    pub path: &'a Path,
    pub label: &'a str,
}

/// A tab of another window that is held over the strip.
pub struct Guest<'a> {
    pub label: &'a str,
    /// Where the pointer holds it.
    pub x: f32,
}

/// The strip as it was shown.
pub struct Shown {
    pub action: Option<Action>,
    /// Where the first tab begins, which may be out of view.
    pub left: f32,
}

/// The edge of the tab shown, whose own place is `rect`: from the toolbar on
/// its left up, around, and down to the toolbar on its right.
fn outline(rect: Rect) -> Vec<Pos2> {
    let round = f32::from(ROUND);
    let (left, right) = (rect.left(), rect.right());
    let (top, bottom) = (rect.top(), rect.bottom());
    // Center, radius, and the quarter it begins at; the angles go clockwise
    // from the right. The lower two are gone around the other way.
    let arcs = [
        (pos2(left - FLARE, bottom - FLARE), FLARE, 1.0, -1.0),
        (pos2(left + round, top + round), round, 2.0, 1.0),
        (pos2(right - round, top + round), round, 3.0, 1.0),
        (pos2(right + FLARE, bottom - FLARE), FLARE, 2.0, -1.0),
    ];
    const STEPS: u8 = 8;
    let arc = |(center, radius, from, way): (Pos2, f32, f32, f32)| {
        (0..=STEPS).map(move |i| {
            let quarters = from + way * f32::from(i) / f32::from(STEPS);
            center + radius * Vec2::angled(quarters * std::f32::consts::FRAC_PI_2)
        })
    };
    arcs.into_iter().flat_map(arc).collect()
}

/// Draws the tab shown: open at the toolbar, whose fill goes on in it.
fn paint_shown(painter: &egui::Painter, rect: Rect, fill: Color32, line: Color32) {
    // On whole pixels, with a line of whole pixels just inside.
    let ppp = painter.pixels_per_point();
    let rect = rect.round_to_pixels(ppp);
    let width = ppp.floor().max(1.0) / ppp;
    let inside = rect.shrink2(vec2(width / 2.0, 0.0));
    let edge = outline(inside.with_min_y(rect.top() + width / 2.0));
    let round = CornerRadius {
        nw: ROUND,
        ne: ROUND,
        sw: 0,
        se: 0,
    };
    painter.rect_filled(rect, round, fill);
    // What the curves at the bottom add to it.
    let quarter = edge.len() / 4;
    let curves = [
        (inside.left_bottom(), &edge[..quarter]),
        (inside.right_bottom(), &edge[3 * quarter..]),
    ];
    for (corner, curve) in curves {
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(corner, fill);
        for (i, at) in (1..).zip(curve) {
            mesh.colored_vertex(*at, fill);
            if i > 1 {
                mesh.add_triangle(0, i - 1, i);
            }
        }
        painter.add(mesh);
    }
    painter.line(edge, Stroke::new(width, line));
}

/// Shows the tabs, each `width` wide. With `reveal`, the active one is
/// scrolled into view. Where a guest is held, the others make room for it.
pub fn show(
    ui: &mut egui::Ui,
    chrome: &Chrome,
    tabs: &[Item],
    guest: Option<Guest>,
    width: f32,
    active: usize,
    reveal: bool,
) -> Shown {
    let step = width + GAP;
    let mut action = None;
    ui.style_mut().always_scroll_the_only_direction = true;
    // The edges fade where there are more tabs.
    ui.spacing_mut().scroll.fade.strength = 1.0;
    // What is pointed at is told by where the tabs were in the last frame.
    let mut moved = false;
    // The curves of the first tab and of the last reach out of the room.
    let room = ui.max_rect().expand2(vec2(FLARE, 0.0));
    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(room));
    let strip = egui::ScrollArea::horizontal()
        .id_salt("tabs")
        .auto_shrink(false)
        .scroll_source(egui::scroll_area::ScrollSource::MOUSE_WHEEL)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            let n = tabs.len() + usize::from(guest.is_some());
            let size = vec2(width_of(n, width) + 2.0 * FLARE, STRIP);
            let (all, _) = ui.allocate_exact_size(size, Sense::hover());
            let first = all.left() + FLARE;
            let slot = |i: usize| {
                let at = pos2(first + step * i as f32, all.top() + TOP);
                Rect::from_min_size(at, vec2(width, TAB))
            };
            let guest = guest.map(|g| (place(g.x, first, width, tabs.len()), g.label));
            let slot_of = |i: usize| i + usize::from(guest.is_some_and(|(at, _)| i >= at));
            let paint_label = |ui: &egui::Ui, rect: Rect, label: &str, color, room| {
                let mut job = egui::text::LayoutJob::simple_singleline(
                    label.to_owned(),
                    chrome::small(),
                    color,
                );
                job.wrap = egui::text::TextWrapping::truncate_at_width(width - PAD - room);
                let galley = ui.painter().layout_job(job);
                // The labels are at one height, whichever tab is shown.
                let y = rect.top() + (TAB - BELOW - galley.size().y) / 2.0;
                let at = pos2(rect.left() + PAD, y);
                ui.painter().galley(at, galley, color);
            };
            let paint_light = |ui: &egui::Ui, rect: Rect| {
                let shape = rect.with_max_y(rect.bottom() - BELOW);
                ui.painter().rect_filled(shape, 6.0, chrome.tab_hover());
            };
            let mut hovered = None;
            for (i, tab) in tabs.iter().enumerate() {
                let rect = slot(slot_of(i));
                let id = egui::Id::unique(("tab", tab.id));
                let before = ui.ctx().read_response(id);
                moved |= before.is_some_and(|b| b.rect != rect);
                // Not focusable: the keys are for the pages.
                let response = ui.interact(rect, id, Sense::CLICK | Sense::DRAG);
                let y = rect.top() + (TAB - BELOW) / 2.0;
                let center = pos2(rect.right() - 4.0 - CLOSE / 2.0, y);
                let x = Rect::from_center_size(center, Vec2::splat(CLOSE));
                // Drags too, or a press on it would begin to drag the tab.
                let close = ui.interact(x, id.with("close"), Sense::CLICK | Sense::DRAG);
                let over = response.hovered() || close.hovered() || response.context_menu_opened();
                if over {
                    hovered = Some(i);
                }
                let base = if i == active {
                    chrome.bar
                } else if over {
                    chrome.tab_hover()
                } else {
                    chrome.track
                };
                let color = if i == active || over {
                    chrome.text
                } else {
                    chrome.text2
                };
                if i == active {
                    paint_shown(ui.painter(), rect, base, chrome.line);
                } else if over {
                    paint_light(ui, rect);
                }
                let room = if i == active || over { CLOSE_ROOM } else { PAD };
                paint_label(ui, rect, tab.label, color, room);
                if i == active || over {
                    let fill = if close.is_pointer_button_down_on() {
                        chrome.pressed(base)
                    } else if close.hovered() {
                        chrome.hover(base)
                    } else {
                        base
                    };
                    ui.painter().rect_filled(x, 5.0, fill);
                    chrome::paint_icon(ui.painter(), Icon::Close, center, 12.0, color);
                }
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Tab, true, i == active, tab.label)
                });
                close.widget_info(|| {
                    let label = format!("Close {}", tab.label);
                    egui::WidgetInfo::labeled(egui::Role::Button, true, label)
                });

                // Pressed and let go of within one frame, it is a click only.
                let pressed = ui.input(|i| i.pointer.primary_pressed())
                    && response.is_pointer_button_down_on();
                if (pressed || response.clicked()) && i != active {
                    action = Some(Action::Show(i));
                }
                if close.clicked() || close.middle_clicked() || response.middle_clicked() {
                    action = Some(Action::Close(i));
                }
                if response.dragged_by(egui::PointerButton::Primary)
                    && let Some(p) = response.interact_pointer_pos()
                {
                    let window = ui.ctx().content_rect();
                    let to = place(p.x, first, width, tabs.len() - 1);
                    if tabs.len() == 1 {
                        action = Some(Action::MoveWindow);
                    } else if is_off(p, window) {
                        let along = ((p.x - rect.left()) / width).clamp(0.0, 1.0);
                        action = Some(Action::TakeOut { tab: i, along });
                    } else if to != i {
                        action = Some(Action::Move(i, to));
                    }
                }
                response.context_menu(|ui| {
                    ui.set_width(MENU_WIDTH);
                    if menu_item(ui, chrome, "Open containing folder", "") {
                        action = Some(Action::ShowInFolder(i));
                    }
                    if menu_item(ui, chrome, "Copy path", "") {
                        action = Some(Action::CopyPath(i));
                    }
                    chrome::menu_line(ui, chrome);
                    if menu_item(ui, chrome, "Close", "Ctrl+W") {
                        action = Some(Action::Close(i));
                    }
                    if menu_item(ui, chrome, "Close others", "") {
                        action = Some(Action::CloseOthers(i));
                    }
                });
                if !response.dragged() {
                    chrome::hint(response, &tab.path.display().to_string());
                }
            }
            if let Some((at, label)) = guest {
                paint_light(ui, slot(at));
                paint_label(ui, slot(at), label, chrome.text, PAD);
            }
            // Hairlines between tabs that have no fill of their own.
            let filled = [
                Some(slot_of(active)),
                hovered.map(slot_of),
                guest.map(|(at, _)| at),
            ];
            for i in 1..n {
                let plain = |i: usize| !filled.contains(&Some(i));
                if plain(i - 1) && plain(i) {
                    let r = slot(i);
                    ui.painter().vline(
                        r.left() - GAP / 2.0,
                        r.top() + 6.0..=r.bottom() - BELOW - 6.0,
                        Stroke::new(1.0, chrome.line),
                    );
                }
            }
            let reveal = reveal.then(|| slot_of(active));
            if let Some(i) = guest.map(|(at, _)| at).or(reveal) {
                // Clear of the fading edge.
                ui.scroll_to_rect(slot(i).expand2(vec2(20.0, 0.0)), None);
            }
            all.left()
        });
    // Scrolled further than there are tabs since one was closed, it goes back
    // in the next frame.
    let scrolled = strip.inner_rect.left() - strip.inner;
    if moved || (scrolled - strip.state.clamped_offset().x).abs() > 0.5 {
        ui.ctx().request_repaint();
    }
    Shown {
        action,
        left: strip.inner + FLARE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn titles(paths: &[&str]) -> Vec<String> {
        let paths: Vec<&Path> = paths.iter().map(Path::new).collect();
        labels(&paths)
    }

    #[test]
    fn the_tab_shown_widens_into_the_toolbar() {
        let rect = Rect::from_min_max(pos2(100.0, 5.0), pos2(300.0, 36.0));
        let edge = outline(rect);
        let near = |a: Pos2, b: Pos2| (a - b).length() < 1e-3;
        // It leaves the toolbar level, goes over into the side of the tab,
        // and comes down in the same way.
        assert!(near(edge[0], pos2(94.0, 36.0)));
        assert!(near(*edge.last().unwrap(), pos2(306.0, 36.0)));
        for at in [pos2(100.0, 30.0), pos2(100.0, 13.0), pos2(108.0, 5.0)] {
            assert!(edge.iter().any(|&p| near(p, at)), "{at:?}");
        }
        for (a, b) in edge.iter().zip(edge.iter().rev()) {
            assert!(near(*a, pos2(400.0 - b.x, b.y)), "{a:?} {b:?}");
        }
        assert!(edge.windows(2).all(|p| p[1].x > p[0].x - 1e-3));
        // Hollow at the bottom: the middle of the curve is nearer to the
        // corner than a straight line would be.
        let middle = edge[4];
        let corner = pos2(100.0, 36.0);
        assert!(
            (corner - middle).length() < FLARE / 2f32.sqrt(),
            "{middle:?}"
        );
    }

    #[test]
    fn folders_tell_files_of_one_name_apart() {
        assert_eq!(
            titles(&[
                "/w/thesis/main.pdf",
                "/w/paper/main.pdf",
                "/w/talk/slides.pdf"
            ]),
            ["thesis · main.pdf", "paper · main.pdf", "slides.pdf"]
        );
        // LaTeX Workshop's outDir.
        assert_eq!(
            titles(&["/w/thesis/build/main.pdf", "/w/paper/build/main.pdf"]),
            ["thesis · main.pdf", "paper · main.pdf"]
        );
        assert_eq!(
            titles(&["/w/thesis/main.pdf", "/w/paper/build/main.pdf"]),
            ["thesis · main.pdf", "paper · main.pdf"]
        );
        // The same document in and out of the output folder.
        assert_eq!(
            titles(&["/w/thesis/main.pdf", "/w/thesis/build/main.pdf"]),
            ["thesis · main.pdf", "build · main.pdf"]
        );
        assert_eq!(
            titles(&["/work/thesis/main.pdf", "/backup/thesis/main.pdf"]),
            ["work · main.pdf", "backup · main.pdf"]
        );
        // No single folder tells the first one apart.
        assert_eq!(
            titles(&["/a/x/main.pdf", "/a/y/main.pdf", "/b/x/main.pdf"]),
            ["a/x · main.pdf", "y · main.pdf", "b · main.pdf"]
        );
        // One is in no folder, or in a folder of the other's.
        assert_eq!(
            titles(&["/main.pdf", "/w/main.pdf"]),
            ["main.pdf", "w · main.pdf"]
        );
        assert_eq!(
            titles(&["/w/main.pdf", "/w/w/main.pdf"]),
            ["main.pdf", "w · main.pdf"]
        );
    }

    #[test]
    fn a_new_window_is_held_by_its_tab() {
        let room = Rect::from_min_max(pos2(60.0, 0.0), pos2(700.0, STRIP));
        // The tab there is 200 wide.
        assert_eq!(grip(room, 0.5), pos2(160.0, 18.0));
        assert_eq!(grip(room, 0.0), pos2(70.0, 18.0));
        assert_eq!(grip(room, 1.0), pos2(226.0, 18.0), "left of the cross");
    }

    #[test]
    fn a_tab_comes_loose_some_way_off_the_strip() {
        let window = Rect::from_min_size(Pos2::ZERO, vec2(600.0, 500.0));
        // Beside the tabs it is still on the strip.
        for on in [pos2(590.0, 10.0), pos2(300.0, 55.0), pos2(-20.0, -20.0)] {
            assert!(!is_off(on, window), "{on:?}");
        }
        for off in [pos2(300.0, 61.0), pos2(300.0, -25.0), pos2(625.0, 10.0)] {
            assert!(is_off(off, window), "{off:?}");
        }
    }

    #[test]
    fn tabs_share_the_room() {
        assert_eq!(tab_width(848.0, 2), 200.0);
        assert_eq!(tab_width(848.0, 5), 168.0);
        assert_eq!(tab_width(308.0, 3), 101.0);
        assert_eq!(tab_width(308.0, 4), 100.0);
        assert_eq!(tab_width(308.0, 25), 100.0);
    }

    fn frame(
        ctx: &egui::Context,
        tabs: &[Item],
        active: usize,
        events: Vec<egui::Event>,
    ) -> Option<Action> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(320.0, 32.0))),
            events,
            ..Default::default()
        };
        let mut got = None;
        let width = tab_width(320.0, tabs.len());
        let mut out = ctx.run_ui(input, |ui| {
            let c = Chrome::of(false);
            if let Some(a) = show(ui, c, tabs, None, width, active, false).action {
                got = Some(a);
            }
        });
        out.textures_delta.clear();
        got
    }

    #[test]
    fn the_mouse_on_tabs() {
        let ctx = egui::Context::default();
        let names = ["/a/1.pdf", "/a/2.pdf", "/a/3.pdf"].map(PathBuf::from);
        let tabs: Vec<Item> = names
            .iter()
            .zip(10..)
            .map(|(p, id)| Item {
                id,
                path: p,
                label: "x.pdf",
            })
            .collect();
        let button = |x: f32, button, pressed| egui::Event::PointerButton {
            pos: pos2(x, 16.0),
            button,
            pressed,
            modifiers: Default::default(),
        };
        let to = |x: f32| egui::Event::PointerMoved(pos2(x, 16.0));
        use egui::PointerButton::*;
        // 320 wide, each tab is 105 wide, and 107 from the one before.
        assert_eq!(frame(&ctx, &tabs, 0, vec![to(130.0)]), None);
        assert_eq!(frame(&ctx, &tabs, 0, vec![to(130.0)]), None);
        assert_eq!(
            frame(&ctx, &tabs, 0, vec![button(130.0, Primary, true)]),
            Some(Action::Show(1))
        );
        assert_eq!(frame(&ctx, &tabs, 1, vec![to(140.0)]), None);
        assert_eq!(
            frame(&ctx, &tabs, 1, vec![to(230.0)]),
            Some(Action::Move(1, 2))
        );
        let moved: Vec<Item> = [0, 2, 1]
            .map(|i| Item {
                id: tabs[i].id,
                path: tabs[i].path,
                label: tabs[i].label,
            })
            .into();
        // The same tab goes on being dragged at its new place.
        assert_eq!(frame(&ctx, &moved, 2, vec![to(235.0)]), None);
        assert_eq!(
            frame(&ctx, &moved, 2, vec![to(-20.0)]),
            Some(Action::Move(2, 0))
        );
        // Further away, it is off the strip.
        let out = |tab, along| Some(Action::TakeOut { tab, along });
        assert_eq!(frame(&ctx, &moved, 2, vec![to(-50.0)]), out(2, 0.0));
        assert_eq!(
            frame(&ctx, &moved, 2, vec![button(-50.0, Primary, false)]),
            None
        );
        // Down from it too, held where it was pressed.
        let _ = frame(&ctx, &tabs, 0, vec![to(21.0), button(21.0, Primary, true)]);
        let below = |y| egui::Event::PointerMoved(pos2(21.0, y));
        assert_eq!(frame(&ctx, &tabs, 0, vec![below(STRIP + 20.0)]), None);
        assert_eq!(
            frame(&ctx, &tabs, 0, vec![below(STRIP + 30.0)]),
            out(0, 0.2)
        );
        let _ = frame(&ctx, &tabs, 0, vec![button(21.0, Primary, false)]);
        // The only tab takes the window along, wherever it is dragged to.
        let one = &tabs[..1];
        let _ = frame(&ctx, one, 0, vec![to(50.0)]);
        assert_eq!(frame(&ctx, one, 0, vec![button(50.0, Primary, true)]), None);
        assert_eq!(
            frame(&ctx, one, 0, vec![to(70.0)]),
            Some(Action::MoveWindow)
        );
        let _ = frame(&ctx, one, 0, vec![button(70.0, Primary, false)]);
        // Down and up between two frames.
        let _ = frame(&ctx, &tabs, 0, vec![to(130.0)]);
        let click = vec![button(130.0, Primary, true), button(130.0, Primary, false)];
        assert_eq!(frame(&ctx, &tabs, 0, click), Some(Action::Show(1)));
        // Middle click, down and up.
        let _ = frame(&ctx, &tabs, 0, vec![to(130.0)]);
        assert_eq!(
            frame(&ctx, &tabs, 0, vec![button(130.0, Middle, true)]),
            None
        );
        assert_eq!(
            frame(&ctx, &tabs, 0, vec![button(130.0, Middle, false)]),
            Some(Action::Close(1))
        );
        // The cross of tab 2 does not activate it when pressed.
        let _ = frame(&ctx, &tabs, 0, vec![to(107.0 + 105.0 - 13.0)]);
        assert_eq!(
            frame(&ctx, &tabs, 0, vec![button(199.0, Primary, true)]),
            None
        );
        assert_eq!(
            frame(&ctx, &tabs, 0, vec![button(199.0, Primary, false)]),
            Some(Action::Close(1))
        );
        // Right press does not switch.
        let _ = frame(&ctx, &tabs, 0, vec![to(130.0)]);
        assert_eq!(
            frame(&ctx, &tabs, 0, vec![button(130.0, Secondary, true)]),
            None
        );
        assert_eq!(
            frame(&ctx, &tabs, 0, vec![button(130.0, Secondary, false)]),
            None
        );
    }

    /// Ctrl+Tab does not move egui's focus, and Ctrl+W in a text box would
    /// delete a word if it were not consumed first.
    #[test]
    fn keys_in_a_text_box() {
        let ctx = egui::Context::default();
        let mut text = "two words".to_owned();
        let id = egui::Id::unique("box");
        let mut run = |events: Vec<egui::Event>, consume: bool| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut w = false;
            let mut out = ctx.run_ui(input, |ui| {
                if consume {
                    w = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::W));
                }
                let r = ui.add(egui::TextEdit::singleline(&mut text).id(id));
                if !r.has_focus() {
                    r.request_focus();
                }
                let _ = ui.button("other");
            });
            out.textures_delta.clear();
            (w, ctx.memory(|m| m.focused()) == Some(id), text.clone())
        };
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let ctrl = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
        run(vec![], false);
        run(vec![], false);
        assert_eq!(
            run(vec![key(egui::Key::Tab, ctrl)], false),
            (false, true, "two words".into())
        );
        assert_eq!(
            run(vec![key(egui::Key::W, ctrl)], true),
            (true, true, "two words".into())
        );
        let after = run(vec![key(egui::Key::W, ctrl)], false);
        assert_ne!(after.2, "two words", "a text box takes Ctrl+W itself");
    }
}
