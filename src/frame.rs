//! The window's frame on Windows, where the row at the top of the window
//! (see [`crate::top`]) takes the place of the title bar.
//!
//! The window keeps the frame that Windows gives it: its shadow, its round
//! corners, the edges it is resized by, the menu of Alt+Space, and all that
//! happens when it is dragged to an edge of the screen. Only the title bar is
//! taken away, by saying that the content begins at the top, and Windows is
//! told which parts of the row are to be taken for the title bar, its icon,
//! and its button to maximize, which has a menu of layouts on Windows 11.

use std::cell::Cell;
use std::sync::atomic::Ordering;

use egui::Rect;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, GetDpiForWindow, GetSystemMetricsForDpi,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, APPBARDATA, DefSubclassProc,
    RemoveWindowSubclass, SHAppBarMessage, SetWindowSubclass,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnableMenuItem, GWL_EXSTYLE, GWL_STYLE, GetClientRect, GetCursorPos, GetPropW, GetSystemMenu,
    GetWindowLongW, GetWindowRect, HTCAPTION, HTCLIENT, HTMAXBUTTON, HTSYSMENU, HTTOP, HTTOPLEFT,
    HTTOPRIGHT, ICON_BIG, ICON_SMALL, IMAGE_ICON, IsZoomed, LR_DEFAULTCOLOR, LoadImageW,
    MF_BYCOMMAND, MF_ENABLED, MF_GRAYED, NCCALCSIZE_PARAMS, PostMessageW, RemovePropW, SC_MAXIMIZE,
    SC_MOVE, SC_RESTORE, SC_SIZE, SIZE_MINIMIZED, SM_CXICON, SM_CXPADDEDBORDER, SM_CXSMICON,
    SM_CYSIZEFRAME, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE,
    SWP_NOZORDER, SendMessageW, SetPropW, SetWindowPos, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, WM_DPICHANGED, WM_EXITSIZEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN,
    WM_NCLBUTTONUP, WM_NCMOUSEMOVE, WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WM_SETICON, WM_SIZE,
    WM_SYSCOMMAND,
};
use windows_sys::core::{PCWSTR, w};

use crate::home::Asleep;
use crate::platform::{Handle, button_held};
use crate::top::Row;

// windows-sys has these among the controls.
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_NCMOUSELEAVE: u32 = 0x02A2;
const NOWHERE: RECT = RECT {
    left: 0,
    top: 0,
    right: 0,
    bottom: 0,
};
/// What WM_LBUTTONDOWN says of the button.
const MK_LBUTTON: WPARAM = 1;

/// Where the parts of the row are, in pixels of the window's content.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Parts {
    height: i32,
    icon: Area,
    maximize: Area,
    /// What takes clicks itself: the menu, the tabs, the other buttons.
    taken: [Area; 4],
}

impl Parts {
    /// Those of `row`, if it is the title bar.
    fn of(row: &Row, tabs: Rect, ppp: f32) -> Option<Parts> {
        let title = row.title.as_ref()?;
        let area = |rect| Area::of(rect, ppp);
        let [minimize, maximize, close] = title.buttons;
        Some(Parts {
            height: (row.bar.bottom() * ppp).round() as i32,
            // Up to the edge of the window, as for other windows.
            icon: area(title.icon.with_min_x(0.0)),
            maximize: area(maximize),
            taken: [area(row.menu), area(tabs), area(minimize), area(close)],
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Area {
    left: i32,
    right: i32,
}

impl Area {
    fn of(rect: Rect, ppp: f32) -> Area {
        Area {
            left: (rect.left() * ppp).round() as i32,
            right: (rect.right() * ppp).round() as i32,
        }
    }

    fn has(self, x: i32) -> bool {
        (self.left..self.right).contains(&x)
    }
}

/// What is known of a window that has had its title bar taken away. It is
/// kept with the window, as long as that is there.
struct State {
    parts: Cell<Parts>,
    /// The pointer is over the button to maximize: to Windows that is not
    /// the content of the window, but winit has been told that it is.
    on_maximize: Cell<bool>,
    /// The title bar has been pressed since this was asked last.
    pressed: Cell<bool>,
    /// The next press on the title bar is not one of the user, but means
    /// this: see [`moves`].
    moves: Cell<Option<(i32, i32)>>,
    /// The dots per inch the icons of the window were loaded for.
    icons: Cell<u32>,
    asleep: Asleep,
    /// Called when the window is minimized.
    minimized: Box<dyn Fn()>,
}

/// The number of [`on_message`] among what looks at a window's messages.
const ID: usize = 2;

/// The name under which it is kept with the window. [`on_message`] gets it
/// from Windows anyway, but there is no `GetWindowSubclass` in the older
/// common controls, which are those that texpeek gets: it would not start.
const PROP: PCWSTR = w!("texpeek");

/// What is kept with a window.
fn state_of<'a>(window: Handle) -> Option<&'a State> {
    // It goes with the window, on this same thread.
    unsafe { GetPropW(window.hwnd(), PROP).cast::<State>().as_ref() }
}

/// Takes the title bar away from the window, and gives the window its icon.
/// Returns whether that went well. `asleep` is kept up to date with whether
/// the window is minimized, and `minimized` is called when it is.
///
/// The window gets lower by the title bar, and what it has as its content
/// stays as large as it is. OpenGL has begun to draw in it by now, and is
/// not told of a content that grows in a window that does not: the graphics
/// driver may go on with the size from before until the window is resized.
/// OpenGL measures from the bottom, so the top of the content is cut off then.
pub fn install(window: Handle, asleep: Asleep, minimized: impl Fn() + 'static) -> bool {
    let hwnd = window.hwnd();
    let state = Box::new(State {
        parts: Cell::default(),
        on_maximize: Cell::default(),
        pressed: Cell::default(),
        moves: Cell::default(),
        icons: Cell::default(),
        asleep,
        minimized: Box::new(minimized),
    });
    unsafe {
        set_icons(hwnd, &state);
        let state = Box::into_raw(state);
        if SetPropW(hwnd, PROP, state.cast()) == 0
            || SetWindowSubclass(hwnd, Some(on_message), ID, state as usize) == 0
        {
            RemovePropW(hwnd, PROP);
            drop(Box::from_raw(state));
            return false;
        }
        lower(hwnd, SWP_FRAMECHANGED);
    }
    true
}

/// Makes the window lower by the height of a title bar.
unsafe fn lower(hwnd: HWND, flags: u32) {
    unsafe {
        let rect = window_rect(hwnd);
        let height = rect.bottom - rect.top - title_height(hwnd);
        let width = rect.right - rect.left;
        let flags = flags | SWP_NOMOVE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE;
        SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, width, height, flags);
    }
}

/// Where the window is on the screen, with its edges.
unsafe fn window_rect(hwnd: HWND) -> RECT {
    let mut rect = NOWHERE;
    unsafe { GetWindowRect(hwnd, &mut rect) };
    rect
}

/// The size of the content: it is at (0, 0).
unsafe fn content_rect(hwnd: HWND) -> RECT {
    let mut rect = NOWHERE;
    unsafe { GetClientRect(hwnd, &mut rect) };
    rect
}

/// Says where the parts of the row of a window are. `tabs` is the room the
/// tabs take.
pub fn set_row(window: Handle, row: &Row, tabs: Rect, ppp: f32) {
    if let (Some(state), Some(parts)) = (state_of(window), Parts::of(row, tabs, ppp)) {
        state.parts.set(parts);
    }
}

/// Whether the title bar was pressed since this was last asked: egui does
/// not hear of it, and a menu that is open is to close then.
pub fn was_pressed(window: Handle) -> bool {
    state_of(window).is_some_and(|s| s.pressed.replace(false))
}

/// Says that the window is about to be told to move with the pointer, which
/// holds it at `at` in its content, in pixels. For that winit has its title
/// bar pressed, and that is after the frame. By then the pointer may be
/// further on, and the window would stay behind it all the way. Or the button
/// may have been let go, and the window would go on following the pointer
/// until the next click.
pub fn moves(window: Handle, at: (i32, i32)) {
    if let Some(state) = state_of(window) {
        state.moves.set(Some(at));
    }
}

/// Has the pointer be at `at` in the content of the window by moving that.
/// Returns where the pointer is.
unsafe fn bring_under_pointer(hwnd: HWND, at: (i32, i32)) -> POINT {
    let (mut pointer, mut content) = (POINT { x: 0, y: 0 }, POINT { x: 0, y: 0 });
    unsafe {
        GetCursorPos(&mut pointer);
        // Windows itself makes one that fills the screen smaller.
        if IsZoomed(hwnd) != 0 || ClientToScreen(hwnd, &mut content) == 0 {
            return pointer;
        }
        let window = window_rect(hwnd);
        let x = window.left + pointer.x - content.x - at.0;
        let y = window.top + pointer.y - content.y - at.1;
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE;
        SetWindowPos(hwnd, std::ptr::null_mut(), x, y, 0, 0, flags);
    }
    pointer
}

/// The height of the title bar that winit takes the window to have, in
/// logical pixels: it makes the window that much too high when it sets the
/// size of the content.
pub fn height_too_much(window: Handle, ppp: f32) -> f32 {
    unsafe { title_height(window.hwnd()) as f32 / ppp }
}

/// What Windows would add to the content of the window at the top.
unsafe fn title_height(hwnd: HWND) -> i32 {
    let mut rect = NOWHERE;
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        AdjustWindowRectExForDpi(&mut rect, style, 0, ex, GetDpiForWindow(hwnd));
    }
    -rect.top
}

/// How thick the edges are that a window is resized by. Those of a
/// maximized one are off the screen.
unsafe fn edge(hwnd: HWND) -> i32 {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// Gives the window the icon of the program, in the sizes that the screen
/// it is on asks for. winit's windows have none, and the taskbar shows an
/// empty window for them.
unsafe fn set_icons(hwnd: HWND, state: &State) {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        if state.icons.replace(dpi) == dpi {
            return;
        }
        for (which, metric) in [(ICON_BIG, SM_CXICON), (ICON_SMALL, SM_CXSMICON)] {
            let size = GetSystemMetricsForDpi(metric, dpi);
            // Resource 1 of the program: see build.rs.
            let icon = LoadImageW(
                GetModuleHandleW(std::ptr::null()),
                std::ptr::without_provenance(1),
                IMAGE_ICON,
                size,
                size,
                LR_DEFAULTCOLOR,
            );
            // They stay as long as the window: a few of them at most.
            if !icon.is_null() {
                SendMessageW(hwnd, WM_SETICON, which as WPARAM, icon as LPARAM);
            }
        }
    }
}

/// The point `lparam` of the screen, in pixels of the window's content.
unsafe fn in_content(hwnd: HWND, lparam: LPARAM) -> POINT {
    let mut at = POINT {
        x: i32::from(lparam as i16),
        y: i32::from((lparam >> 16) as i16),
    };
    unsafe { ScreenToClient(hwnd, &mut at) };
    at
}

/// What a point of the content is to Windows: a part of the title bar, or
/// just content. `edge` is how far the upper edge reaches down.
fn part_at(parts: &Parts, at: (i32, i32), width: i32, edge: i32) -> u32 {
    let (x, y) = at;
    if y < edge {
        return if x < 2 * edge {
            HTTOPLEFT
        } else if x >= width - 2 * edge {
            HTTOPRIGHT
        } else {
            HTTOP
        };
    }
    if y >= parts.height || parts.taken.iter().any(|a| a.has(x)) {
        HTCLIENT
    } else if parts.maximize.has(x) {
        HTMAXBUTTON
    } else if parts.icon.has(x) {
        HTSYSMENU
    } else {
        HTCAPTION
    }
}

unsafe fn track(hwnd: HWND, flags: u32) {
    let mut event = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: flags,
        hwndTrack: hwnd,
        dwHoverTime: 0,
    };
    unsafe { TrackMouseEvent(&mut event) };
}

/// Shows the menu of the window, that of Alt+Space, at the point `lparam` of
/// the screen. Windows does so itself only for a title bar of its own.
unsafe fn show_window_menu(hwnd: HWND, lparam: LPARAM) {
    unsafe {
        let menu = GetSystemMenu(hwnd, 0);
        if menu.is_null() {
            return;
        }
        let maximized = IsZoomed(hwnd) != 0;
        for (item, can) in [
            (SC_RESTORE, maximized),
            (SC_MOVE, !maximized),
            (SC_SIZE, !maximized),
            (SC_MAXIMIZE, !maximized),
        ] {
            let state = if can { MF_ENABLED } else { MF_GRAYED };
            EnableMenuItem(menu, item, MF_BYCOMMAND | state);
        }
        let (x, y) = (i32::from(lparam as i16), i32::from((lparam >> 16) as i16));
        let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON;
        let chosen = TrackPopupMenu(menu, flags, x, y, 0, hwnd, std::ptr::null());
        if chosen != 0 {
            PostMessageW(hwnd, WM_SYSCOMMAND, chosen as WPARAM, lparam);
        }
    }
}

/// Leaves a strip of the screen free where a taskbar hides itself, or it
/// would not come up any more: a window that covers all of the screen is
/// taken for one that wants to have it for itself.
unsafe fn leave_room_for_taskbar(rect: &mut RECT) {
    let screen = *rect;
    for side in [ABE_TOP, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT] {
        unsafe {
            let mut data: APPBARDATA = std::mem::zeroed();
            data.cbSize = size_of::<APPBARDATA>() as u32;
            data.uEdge = side;
            data.rc = screen;
            if SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut data) != 0 {
                match side {
                    ABE_TOP => rect.top += 2,
                    ABE_BOTTOM => rect.bottom -= 2,
                    ABE_LEFT => rect.left += 2,
                    _ => rect.right -= 2,
                }
            }
        }
    }
}

unsafe extern "system" fn on_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let state = unsafe { &*(data as *const State) };
    let pass = || unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    let on_maximize = wparam == HTMAXBUTTON as WPARAM;
    let on_title = [HTCAPTION, HTSYSMENU].contains(&(wparam as u32));
    unsafe {
        match message {
            WM_NCCALCSIZE if wparam != 0 => {
                let params = lparam as *mut NCCALCSIZE_PARAMS;
                let top = (*params).rgrc[0].top;
                let result = pass();
                let content = &mut (*params).rgrc[0];
                content.top = top;
                if IsZoomed(hwnd) != 0 {
                    content.top += edge(hwnd);
                    leave_room_for_taskbar(content);
                }
                result
            }
            WM_NCHITTEST => {
                let result = pass();
                if result != HTCLIENT as LRESULT {
                    return result;
                }
                let at = in_content(hwnd, lparam);
                let width = content_rect(hwnd).right;
                // The other edges are outside of what is seen of the
                // window. This one is in the row: half as thick.
                let edge = if IsZoomed(hwnd) != 0 {
                    0
                } else {
                    edge(hwnd) / 2
                };
                part_at(&state.parts.get(), (at.x, at.y), width, edge) as LRESULT
            }

            // The button to maximize is drawn by egui like the others, which
            // has to hear of the pointer there too.
            WM_NCMOUSEMOVE if on_maximize => {
                if !state.on_maximize.replace(true) {
                    track(hwnd, TME_LEAVE | TME_NONCLIENT);
                }
                let at = in_content(hwnd, lparam);
                DefSubclassProc(hwnd, WM_MOUSEMOVE, 0, point(at));
                0
            }
            WM_NCMOUSEMOVE | WM_NCMOUSELEAVE => {
                // While it is pressed the pointer belongs to winit.
                if GetCapture() != hwnd && state.on_maximize.replace(false) {
                    DefSubclassProc(hwnd, WM_MOUSELEAVE, 0, 0);
                }
                pass()
            }
            // winit has asked to be told when the pointer leaves the content,
            // which it is not in: at once.
            WM_MOUSELEAVE if state.on_maximize.get() => 0,
            WM_MOUSEMOVE if state.on_maximize.get() && GetCapture() != hwnd => {
                let (x, y) = (i32::from(lparam as i16), i32::from((lparam >> 16) as i16));
                let parts = state.parts.get();
                if y >= parts.height || !parts.maximize.has(x) {
                    // It has come back into the content. winit takes it to
                    // have been there all along, and does not ask again.
                    state.on_maximize.set(false);
                    track(hwnd, TME_LEAVE);
                }
                pass()
            }
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if on_maximize => {
                let at = in_content(hwnd, lparam);
                DefSubclassProc(hwnd, WM_LBUTTONDOWN, MK_LBUTTON, point(at));
                0
            }
            WM_NCLBUTTONUP if on_maximize => {
                let at = in_content(hwnd, lparam);
                DefSubclassProc(hwnd, WM_LBUTTONUP, 0, point(at));
                0
            }
            WM_NCRBUTTONDOWN if on_title => {
                state.pressed.set(true);
                0
            }
            WM_NCRBUTTONUP if on_title => {
                show_window_menu(hwnd, lparam);
                0
            }
            WM_NCLBUTTONDOWN if state.moves.get().is_some() => {
                let at = state.moves.take().unwrap_or_default();
                if button_held() == Some(false) {
                    // For winit too the move is over.
                    SendMessageW(hwnd, WM_EXITSIZEMOVE, 0, 0);
                    return 0;
                }
                // winit does not say where that is.
                let pointer = bring_under_pointer(hwnd, at);
                DefSubclassProc(hwnd, message, wparam, point(pointer))
            }
            WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN => {
                state.pressed.set(true);
                pass()
            }

            WM_DPICHANGED => {
                let result = pass();
                set_icons(hwnd, state);
                // winit has kept the size of the content, and added the
                // title bar.
                if IsZoomed(hwnd) == 0 {
                    lower(hwnd, 0);
                }
                result
            }
            WM_SIZE => {
                let minimized = wparam == SIZE_MINIMIZED as WPARAM;
                let was = state.asleep.swap(minimized, Ordering::Relaxed);
                if minimized && !was {
                    (state.minimized)();
                }
                pass()
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(on_message), id);
                RemovePropW(hwnd, PROP);
                drop(Box::from_raw(data as *mut State));
                pass()
            }
            _ => pass(),
        }
    }
}

/// A point as messages have it.
fn point(at: POINT) -> LPARAM {
    ((at.y as u16 as u32) << 16 | u32::from(at.x as u16)) as LPARAM
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Pos2;
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, SWP_NOSIZE, WINDOWPOS, WM_WINDOWPOSCHANGED,
        WS_OVERLAPPEDWINDOW,
    };

    thread_local! {
        /// The size of the content that a graphics driver takes the window
        /// to have which looks at it when the window is resized.
        static SEEN: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
    }

    fn size(hwnd: HWND) -> (i32, i32) {
        let rect = unsafe { content_rect(hwnd) };
        (rect.right, rect.bottom)
    }

    unsafe extern "system" fn driver(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _: usize,
        _: usize,
    ) -> LRESULT {
        unsafe {
            if message == WM_WINDOWPOSCHANGED
                && (*(lparam as *const WINDOWPOS)).flags & SWP_NOSIZE == 0
            {
                SEEN.set(size(hwnd));
            }
            DefSubclassProc(hwnd, message, wparam, lparam)
        }
    }

    /// Without its title bar, the window begins with its content, which has
    /// not grown. With OpenGL drawing in it already, the top of it would be
    /// cut off otherwise, until the window is resized.
    #[test]
    fn the_content_stays_as_large_as_opengl_takes_it_to_be() {
        let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
        let (class, title) = (wide("STATIC"), wide("a window of the test"));
        unsafe {
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                50,
                50,
                600,
                500,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            assert!(!hwnd.is_null());
            let top = || {
                let mut at = POINT { x: 0, y: 0 };
                ClientToScreen(hwnd, &mut at);
                at.y - window_rect(hwnd).top
            };
            assert!(top() > 20, "no title bar to take away: {}", top());
            let before = size(hwnd);
            SEEN.set(before);
            assert_ne!(SetWindowSubclass(hwnd, Some(driver), 1, 0), 0);
            let window = Handle::titled("a window of the test").unwrap();
            assert_eq!(window.hwnd(), hwnd);
            assert!(install(window, Asleep::default(), || {}));
            assert_eq!(top(), 0);
            assert_eq!(size(hwnd), before);
            assert_eq!(SEEN.get(), before);
            DestroyWindow(hwnd);
        }
    }

    #[test]
    fn what_windows_takes_for_the_title_bar() {
        let window = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        for ppp in [1.0, 1.5] {
            let row = Row::new(window, true);
            let tabs = row.tabs.with_max_x(row.tabs.left() + 200.0);
            let parts = Parts::of(&row, tabs, ppp).unwrap();
            let at = |p: Pos2| {
                let at = ((p.x * ppp) as i32, (p.y * ppp) as i32);
                part_at(&parts, at, (800.0 * ppp) as i32, 4)
            };
            let title = row.title.unwrap();
            let [minimize, maximize, close] = title.buttons;
            assert_eq!(at(title.icon.center()), HTSYSMENU);
            assert_eq!(at(row.menu.center()), HTCLIENT);
            assert_eq!(at(tabs.center()), HTCLIENT);
            assert_eq!(at(tabs.right_center() + egui::vec2(20.0, 0.0)), HTCAPTION);
            assert_eq!(at(minimize.center()), HTCLIENT);
            assert_eq!(at(maximize.center()), HTMAXBUTTON);
            assert_eq!(at(close.center()), HTCLIENT);
            assert_eq!(at(egui::pos2(400.0, 300.0)), HTCLIENT);
            assert_eq!(at(egui::pos2(400.0, 1.0)), HTTOP);
            assert_eq!(at(egui::pos2(1.0, 1.0)), HTTOPLEFT);
            assert_eq!(at(egui::pos2(799.0, 1.0)), HTTOPRIGHT);
        }
    }
}
