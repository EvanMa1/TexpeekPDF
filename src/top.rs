//! The row at the top of the window: the menu, and right of it the strip of
//! tabs (see [`crate::strip`]). On Windows it is the title bar too, with
//! texpeek's icon and the buttons of the window; what is left free of it
//! moves the window there (see `frame`). Elsewhere the system draws a title
//! bar of its own above it.

use std::path::PathBuf;

use egui::{Align2, Color32, Key, Rect, Sense, ViewportCommand, pos2, vec2};

use crate::chrome::{self, Chrome, Icon, MENU_WIDTH, menu_item};
use crate::editor::{self, InUse, Origin};
use crate::recent;
use crate::strip::STRIP;

pub const WEBSITE: &str = env!("CARGO_PKG_REPOSITORY");
const RELEASES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases");

/// Room at both ends of the row, and between its parts.
const PAD: f32 = 6.0;
const ICON: f32 = 16.0;
const MENU: egui::Vec2 = vec2(30.0, 26.0);
/// How wide a button of the window is, and in a narrow window.
const BUTTON: f32 = 46.0;
const NARROW: f32 = 36.0;

/// Where the parts of the row are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    pub bar: Rect,
    /// texpeek's icon, and the buttons of the window: if the row is the
    /// title bar.
    pub title: Option<Title>,
    pub menu: Rect,
    /// The room for tabs.
    pub tabs: Rect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Title {
    pub icon: Rect,
    /// To minimize, to maximize or restore, and to close it.
    pub buttons: [Rect; 3],
}

impl Row {
    /// The row at the top of a window whose content is `window`; with
    /// `title`, it is the title bar.
    pub fn new(window: Rect, title: bool) -> Row {
        let bar = window.with_max_y(window.top() + STRIP);
        let y = bar.center().y;
        let mut left = bar.left() + PAD;
        let mut right = bar.right() - PAD;
        let title = title.then(|| {
            let icon =
                Rect::from_center_size(pos2(left + PAD + ICON / 2.0, y), egui::Vec2::splat(ICON));
            left = icon.right() + PAD;
            let narrow = bar.width() < 480.0;
            let width = if narrow { NARROW } else { BUTTON };
            let button = |i: f32| {
                let x = bar.right() - width * (3.0 - i);
                Rect::from_min_size(pos2(x, bar.top()), vec2(width, STRIP))
            };
            let buttons = [button(0.0), button(1.0), button(2.0)];
            // Something is always left to move the window by.
            right = buttons[0].left() - if narrow { 12.0 } else { 40.0 };
            Title { icon, buttons }
        });
        let menu = Rect::from_min_size(pos2(left, y - MENU.y / 2.0), MENU);
        let tabs = Rect::from_min_max(
            pos2(menu.right() + PAD, bar.top()),
            pos2(right.max(menu.right() + PAD), bar.bottom()),
        );
        Row {
            bar,
            title,
            menu,
            tabs,
        }
    }
}

/// Draws texpeek's icon and the buttons of the window, and does what they
/// are for.
pub fn show_title(ui: &mut egui::Ui, chrome: &Chrome, title: &Title) {
    chrome::paint_logo(ui.painter(), title.icon);
    let maximized = ui.input(|i| i.viewport().maximized) == Some(true);
    let kinds = [
        (Icon::Minimize, "Minimize"),
        if maximized {
            (Icon::Restore, "Restore")
        } else {
            (Icon::Maximize, "Maximize")
        },
        (Icon::Close, "Close"),
    ];
    for (i, ((icon, name), rect)) in kinds.into_iter().zip(title.buttons).enumerate() {
        // Not focusable: the keys are for the pages.
        let response = ui.interact(rect, egui::Id::unique(("window", i)), Sense::CLICK);
        let pressed = response.is_pointer_button_down_on();
        let (fill, color) = match icon {
            // As Windows has it.
            Icon::Close if pressed => (Some(Color32::from_rgb(0xC8, 0x40, 0x31)), Color32::WHITE),
            Icon::Close if response.hovered() => {
                (Some(Color32::from_rgb(0xC4, 0x2B, 0x1C)), Color32::WHITE)
            }
            _ if pressed => (Some(chrome.pressed(chrome.track)), chrome.text),
            _ if response.hovered() => (Some(chrome.hover(chrome.track)), chrome.text),
            _ => (None, chrome.text),
        };
        if let Some(fill) = fill {
            ui.painter().rect_filled(rect, 0.0, fill);
        }
        // Lines of a whole pixel, on whole pixels.
        let ppp = ui.pixels_per_point();
        let width = (1.1 * ppp).round().max(1.0) / ppp;
        let center = ((rect.center() * ppp).round() + vec2(0.5, 0.5)) / ppp;
        chrome::paint_icon_in(ui.painter(), icon, center, 16.0, width, color);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        if response.clicked() {
            ui.ctx().send_viewport_cmd(match icon {
                Icon::Minimize => ViewportCommand::Minimized(true),
                Icon::Close => ViewportCommand::Close,
                _ => ViewportCommand::Maximized(!maximized),
            });
        }
    }
}

/// What was chosen in the menu.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Open(PathBuf),
    /// Whether the tabs are to be there again at the next start.
    RestoreTabs(bool),
    InverseSearch,
    /// Open this address in the browser.
    Web(&'static str),
    Shortcuts,
}

/// The menu, and the button that opens it. `files` are those read last, and
/// `restores` whether the tabs are there again at the next start.
pub fn show_menu(
    ui: &mut egui::Ui,
    chrome: &Chrome,
    rect: Rect,
    files: &[PathBuf],
    restores: bool,
) -> Option<Choice> {
    let response = ui.interact(rect, egui::Id::unique("menu"), Sense::click());
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    let fill = if open || response.is_pointer_button_down_on() {
        Some(chrome.pressed(chrome.track))
    } else if response.hovered() || response.has_focus() {
        Some(chrome.hover(chrome.track))
    } else {
        None
    };
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect, 6.0, fill);
    }
    chrome::paint_icon(ui.painter(), Icon::Menu, rect.center(), 16.0, chrome.text);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Menu"));
    let mut choice = None;
    egui::Popup::menu(&response)
        .align(egui::RectAlign::BOTTOM_START)
        .gap(4.0)
        .show(|ui| {
            ui.set_width(150.0);
            submenu(ui, chrome, "Recent files", RECENT_WIDTH, |ui| {
                if files.is_empty() {
                    note(ui, chrome, "None yet");
                }
                choice = choice.take().or(recent_files(ui, chrome, files));
            });
            submenu(ui, chrome, "Settings", MENU_WIDTH, |ui| {
                if menu_item(ui, chrome, "Inverse search command…", "") {
                    choice = Some(Choice::InverseSearch);
                }
                if menu_switch(ui, chrome, "Restore tabs at start", restores) {
                    choice = Some(Choice::RestoreTabs(!restores));
                }
            });
            submenu(ui, chrome, "Help", MENU_WIDTH, |ui| {
                if menu_item(ui, chrome, "Website", "") {
                    choice = Some(Choice::Web(WEBSITE));
                }
                if menu_item(ui, chrome, "Releases", "") {
                    choice = Some(Choice::Web(RELEASES));
                }
                if menu_item(ui, chrome, "Mouse and keys", "") {
                    choice = Some(Choice::Shortcuts);
                }
                chrome::menu_line(ui, chrome);
                note(ui, chrome, concat!("texpeek ", env!("CARGO_PKG_VERSION")));
            });
        });
    choice
}

/// A row of a menu that only says something.
fn note(ui: &mut egui::Ui, chrome: &Chrome, text: &str) {
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    ui.painter().text(
        pos2(row.left() + 8.0, row.center().y),
        Align2::LEFT_CENTER,
        text,
        chrome::small(),
        chrome.text2,
    );
}

/// The files read last, to open one of them.
fn recent_files(ui: &mut egui::Ui, chrome: &Chrome, files: &[PathBuf]) -> Option<Choice> {
    let mut choice = None;
    // In a low window the list scrolls.
    let height = (ui.ctx().content_rect().height() - 80.0).max(80.0);
    let list = egui::ScrollArea::vertical().max_height(height);
    list.min_scrolled_height(height).show(ui, |ui| {
        for path in files {
            let body = egui::TextStyle::Body.resolve(ui.style());
            let mut is_cut = false;
            let row = chrome::menu_row(ui, chrome, 28.0, false, |painter, rect| {
                is_cut = recent::paint(painter, rect, chrome, path, body);
            });
            let name = path.display().to_string();
            row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MenuItem, true, &name));
            if row.clicked() {
                choice = Some(Choice::Open(path.clone()));
                ui.close();
            }
            if is_cut {
                chrome::hint(row, &name);
            }
        }
    });
    choice
}

/// A row of a menu for something that is on or off. Returns whether it is to
/// be changed.
fn menu_switch(ui: &mut egui::Ui, chrome: &Chrome, label: &str, is_on: bool) -> bool {
    let chosen = menu_item(ui, chrome, label, "");
    if is_on {
        // At the right end of the row, which is the last thing there.
        let row = ui.min_rect();
        let at = pos2(row.right() - 15.0, row.bottom() - 14.0);
        chrome::paint_icon(ui.painter(), Icon::Check, at, 14.0, chrome.accent);
    }
    chosen
}

/// How wide the list of files is.
const RECENT_WIDTH: f32 = 380.0;

/// A row of the menu that opens another menu beside it, as wide as `width`.
fn submenu(
    ui: &mut egui::Ui,
    chrome: &Chrome,
    label: &str,
    width: f32,
    items: impl FnOnce(&mut egui::Ui),
) {
    let body = egui::TextStyle::Body.resolve(ui.style());
    let row = chrome::menu_row(ui, chrome, 28.0, false, |painter, rect| {
        let y = rect.center().y;
        painter.text(
            pos2(rect.left() + 8.0, y),
            Align2::LEFT_CENTER,
            label,
            body,
            chrome.text,
        );
        let at = pos2(rect.right() - 12.0, y);
        chrome::paint_icon(painter, Icon::Right, at, 12.0, chrome.text2);
    });
    row.widget_info(|| egui::WidgetInfo::labeled(egui::Role::MenuItem, true, label));
    egui::containers::menu::SubMenu::new().show(ui, &row, |ui| {
        // In a narrow window not wider than there is room for.
        ui.set_width(width.min(ui.ctx().content_rect().width() - 40.0));
        items(ui);
    });
}

/// What is shown over the window until it is closed.
#[derive(Clone, Debug, PartialEq)]
pub enum Dialog {
    InverseSearch {
        /// What is in the box: at first the command in use, as soon as that
        /// is known.
        text: String,
        filled: bool,
        /// The command that is set.
        set: Option<String>,
        /// What is wrong with the command, once it was to be saved.
        error: Option<String>,
        /// The box has been given the keyboard.
        ready: bool,
    },
    Shortcuts,
}

/// What came of a dialog in a frame.
#[derive(Clone, Debug, PartialEq)]
pub enum Done {
    Closed,
    /// The command for inverse search, or none.
    Inverse(Option<String>),
}

impl Dialog {
    pub fn inverse_search(set: Option<&str>) -> Dialog {
        Dialog::InverseSearch {
            text: set.unwrap_or_default().to_owned(),
            filled: set.is_some(),
            set: set.map(str::to_owned),
            error: None,
            ready: false,
        }
    }

    /// Shows it. `default` is the command for inverse search while none is
    /// set here, or why there is none; None while it is looked for.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        chrome: &Chrome,
        default: Option<&Result<InUse, String>>,
    ) -> Option<Done> {
        let room = ctx.content_rect().size() - vec2(32.0, 48.0);
        let modal = egui::Modal::new(egui::Id::unique("dialog"))
            .backdrop_color(Color32::from_black_alpha(if chrome.dark {
                130
            } else {
                70
            }))
            .frame(chrome.popup_frame(10, 18))
            .show(ctx, |ui| {
                ui.set_width((room.x - 36.0).clamp(200.0, 480.0));
                // In a low window what is in it scrolls.
                let height = (room.y - 36.0).max(80.0);
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .min_scrolled_height(height)
                    .show(ui, |ui| match self {
                        Dialog::InverseSearch {
                            text,
                            filled,
                            set,
                            error,
                            ready,
                        } => {
                            if let Some(Ok(default)) = default
                                && !std::mem::replace(filled, true)
                            {
                                text.clone_from(&default.command);
                            }
                            let before = text.clone();
                            let done = inverse_search(ui, chrome, set, default, text, error, ready);
                            *filled |= *text != before;
                            done
                        }
                        Dialog::Shortcuts => shortcuts(ui, chrome),
                    })
                    .inner
            });
        let closed = modal.should_close().then_some(Done::Closed);
        modal.inner.or(closed)
    }
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).heading().strong());
    ui.add_space(6.0);
}

/// Whether the command in the box is the one in use, and what else is to be
/// said of it.
fn state_of(
    text: &str,
    set: Option<&str>,
    default: Option<&Result<InUse, String>>,
) -> (bool, String) {
    let command = default.and_then(|d| d.as_ref().ok());
    let origin = command.map(|d| match d.origin {
        Origin::CommandLine => "texpeek was started with it (--inverse-search).",
        Origin::Opener => "It is the default, for the VS Code that opened the PDF.",
        Origin::Installed => "It is the default, for the VS Code on this computer.",
    });
    let is_default = command.is_some_and(|d| d.command == text);
    match (set, default) {
        (Some(set), _) if set == text => (true, "It was set here.".into()),
        (None, None) if text.is_empty() => (false, "Looking for the command in use…".into()),
        (None, Some(Err(why))) if text.is_empty() => (
            false,
            format!("No command is in use: {why}. Write the one for your editor here."),
        ),
        (None, _) if is_default => (true, origin.unwrap_or_default().into()),
        _ if text.is_empty() => (false, "Left empty, the default is used.".into()),
        _ if is_default => (
            false,
            format!("Not in use yet. {}", origin.unwrap_or_default()),
        ),
        _ => (false, "Not in use yet: save it first.".into()),
    }
}

/// The command that a double click runs.
fn inverse_search(
    ui: &mut egui::Ui,
    chrome: &Chrome,
    set: &Option<String>,
    default: Option<&Result<InUse, String>>,
    text: &mut String,
    error: &mut Option<String>,
    ready: &mut bool,
) -> Option<Done> {
    heading(ui, "Inverse search");
    let weak = |text: &str| egui::RichText::new(text).color(chrome.text2);
    ui.label(weak(
        "A double click on the PDF opens the source at that place, with this command:",
    ));
    ui.add_space(6.0);
    let example = if cfg!(windows) {
        r#""C:\Program Files\Editor\editor.exe" "%f" -line %l"#
    } else {
        r#"editor "%f" -line %l"#
    };
    // All of it is to be seen, however long the path is.
    let field = ui.add(
        egui::TextEdit::multiline(text)
            .desired_width(f32::INFINITY)
            .desired_rows(2)
            .return_key(None)
            .font(egui::TextStyle::Monospace)
            .margin(vec2(8.0, 7.0))
            .hint_text(example),
    );
    if !std::mem::replace(ready, true) {
        field.request_focus();
    }
    if field.changed() {
        *error = None;
        if text.contains(['\n', '\r']) {
            // Pasted: a command is one line.
            *text = text.split(['\n', '\r']).collect::<Vec<_>>().join(" ");
        }
    }
    ui.add_space(4.0);
    let (in_use, more) = state_of(text.trim(), set.as_deref(), default);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        if in_use {
            ui.label(egui::RichText::new("In use now.").strong());
        }
        ui.label(weak(&more));
    });
    ui.label(weak(
        "%f is the file, %l the line, %c the column. A path with spaces needs quotes.",
    ));
    if let Some(error) = error {
        ui.add_space(4.0);
        ui.label(egui::RichText::new(error.as_str()).color(chrome.error().2));
    }
    ui.add_space(12.0);
    let mut done = None;
    let entered = ui.memory(|m| m.has_focus(field.id)) && ui.input(|i| i.key_pressed(Key::Enter));
    let default = default.and_then(|d| d.as_ref().ok());
    let row = vec2(ui.available_width(), 28.0);
    let from_right = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(row, from_right, |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.spacing_mut().button_padding = vec2(14.0, 6.0);
        let on_accent = if chrome.dark {
            chrome.bar
        } else {
            Color32::WHITE
        };
        let save = egui::Button::new(egui::RichText::new("Save").color(on_accent));
        if ui.add(save.fill(chrome.accent)).clicked() || entered {
            let command = text.trim();
            if command.is_empty() || default.is_some_and(|d| d.command == command) {
                done = Some(Done::Inverse(None));
            } else {
                match editor::check_command(command) {
                    Ok(()) => done = Some(Done::Inverse(Some(command.to_owned()))),
                    Err(e) => {
                        *error = Some(e);
                        *ready = false;
                    }
                }
            }
        }
        if ui.button("Cancel").clicked() {
            done = Some(Done::Closed);
        }
        if let Some(default) = default.filter(|d| d.command != text.trim()) {
            let from_left = egui::Layout::left_to_right(egui::Align::Center);
            ui.with_layout(from_left, |ui| {
                if ui.button("Default").clicked() {
                    text.clone_from(&default.command);
                    *error = None;
                    *ready = false;
                }
            });
        }
    });
    done
}

/// Only on Windows can it go into another window: see `Core::over`.
const TAKE_OUT: &str = if cfg!(windows) {
    "give it a window of its own, or another one"
} else {
    "give it a window of its own"
};

/// What the mouse and the keys do.
const SHORTCUTS: [(&str, &str); 20] = [
    ("Double click", "open the source there, or select a word"),
    ("Click, or rest on a link", "go there, or see what is there"),
    ("Alt+Left, Alt+Right", "back, forward"),
    ("Ctrl+O", "open PDFs"),
    ("Ctrl+Tab, Ctrl+Shift+Tab", "next, previous tab"),
    ("Ctrl+W, Ctrl+Shift+T", "close a tab, open it again"),
    ("Drag a tab out", TAKE_OUT),
    ("Ctrl+wheel, Ctrl+=, Ctrl+-", "zoom"),
    ("Ctrl+0, Ctrl+1", "fit the width, 100 %"),
    ("Ctrl+G", "go to a page"),
    ("Space, PgDn, PgUp", "scroll by a screen"),
    ("Arrows, H J K L", "scroll"),
    ("N, P", "next, previous page"),
    ("Home, End", "start, end"),
    ("Ctrl+F", "search"),
    ("Enter or F3, with Shift", "next match, previous one"),
    ("Drag, Ctrl+C", "select, copy"),
    ("F9", "outline"),
    ("Ctrl+I", "night: dark pages"),
    ("F5", "read the PDF again"),
];

fn shortcuts(ui: &mut egui::Ui, chrome: &Chrome) -> Option<Done> {
    let width = ui.available_width();
    let corner = Rect::from_min_size(
        ui.max_rect().right_top() + vec2(-24.0, -4.0),
        egui::Vec2::splat(28.0),
    );
    heading(ui, "Mouse and keys");
    egui::Grid::new("shortcuts")
        .num_columns(2)
        .spacing(vec2(20.0, 7.0))
        .show(ui, |ui| {
            for (keys, what) in SHORTCUTS {
                ui.label(keys);
                ui.scope(|ui| {
                    ui.set_max_width((width - 200.0).max(80.0));
                    ui.label(egui::RichText::new(what).color(chrome.text2));
                });
                ui.end_row();
            }
        });
    let corner = &mut ui.new_child(egui::UiBuilder::new().max_rect(corner));
    let close = chrome::IconButton::new(chrome, Icon::Close, "Close (Esc)").small(chrome.pop());
    close.show(corner).clicked().then_some(Done::Closed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_said_of_the_command() {
        let default = |origin| {
            Ok(InUse {
                command: "code -g %f".into(),
                origin,
            })
        };
        let opener = default(Origin::Opener);
        let (in_use, more) = state_of("code -g %f", None, Some(&opener));
        assert!(in_use && more.contains("the VS Code that opened the PDF"));
        let (in_use, more) = state_of("code -g %f", None, Some(&default(Origin::CommandLine)));
        assert!(in_use && more.contains("--inverse-search"));
        let (in_use, more) = state_of("vim %f", Some("vim %f"), Some(&opener));
        assert!(in_use && more.contains("set here"));
        // Known to be in use before the default is found.
        assert!(state_of("vim %f", Some("vim %f"), None).0);
        // What is written but not saved, the default too, is not in use.
        for (text, set) in [
            ("vim %f", None),
            ("vi %f", Some("vim %f")),
            ("code -g %f", Some("vim %f")),
            ("", Some("vim %f")),
        ] {
            assert!(!state_of(text, set, Some(&opener)).0, "{text}");
        }
        assert!(!state_of("", None, None).0);
        let none = Err("VS Code was not found".into());
        let (in_use, more) = state_of("", None, Some(&none));
        assert!(!in_use && more.contains("VS Code was not found"));
    }

    #[test]
    fn the_parts_of_the_row_do_not_meet() {
        for width in [320.0, 400.0, 480.0, 600.0, 860.0, 2560.0] {
            let window = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 500.0));
            let plain = Row::new(window, false);
            assert!(plain.title.is_none());
            assert!(plain.menu.right() < plain.tabs.left());
            assert_eq!(plain.tabs.right(), width - PAD);
            let row = Row::new(window, true);
            let Title { icon, buttons } = row.title.unwrap();
            assert!(icon.right() < row.menu.left() && row.menu.right() < row.tabs.left());
            // A tab at least, and something to move the window by.
            assert!(row.tabs.width() >= 100.0, "{width}: {row:?}");
            assert!(row.tabs.right() + 10.0 <= buttons[0].left());
            assert_eq!(buttons[0].right(), buttons[1].left());
            assert_eq!(buttons[1].right(), buttons[2].left());
            assert_eq!(buttons[2].right(), width);
        }
    }
}
