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
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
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
    EnableMenuItem, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetClientRect, GetCursorPos,
    GetPropW, GetSystemMenu, GetWindowLongW, GetWindowRect, GetWindowThreadProcessId, HTCAPTION,
    HTCLIENT, HTMAXBUTTON, HTSYSMENU, HTTOP, HTTOPLEFT, HTTOPRIGHT, HTTRANSPARENT, ICON_BIG,
    ICON_SMALL, IMAGE_ICON, IsZoomed, LR_DEFAULTCOLOR, LoadImageW, MF_BYCOMMAND, MF_ENABLED,
    MF_GRAYED, NCCALCSIZE_PARAMS, PostMessageW, RemovePropW, SC_MAXIMIZE, SC_MOVE, SC_RESTORE,
    SC_SIZE, SIZE_MINIMIZED, SM_CXICON, SM_CXPADDEDBORDER, SM_CXSMICON, SM_CYSIZEFRAME,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    SendMessageW, SetPropW, SetWindowPos, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    WM_DPICHANGED, WM_EXITSIZEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOVING,
    WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN,
    WM_NCLBUTTONUP, WM_NCMOUSEMOVE, WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WM_SETICON, WM_SIZE,
    WM_SYSCOMMAND, WindowFromPoint,
};
use windows_sys::core::{PCWSTR, w};

use crate::home::Asleep;
use crate::platform::{Handle, button_held, veil};
use crate::strip::{LOOSE, STRIP};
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
    /// The window is being moved by its only tab.
    by_tab: Cell<bool>,
    /// The row of another window it is held over by that.
    over: Cell<Option<Over>>,
    /// How far from its corner the pointer held it when it came there.
    held_at: Cell<(i32, i32)>,
    /// What is under the pointer is being looked for, and it is not this.
    looked_through: Cell<bool>,
    /// The tab of another window can go into it.
    takes_tabs: Cell<bool>,
    /// The dots per inch the icons of the window were loaded for.
    icons: Cell<u32>,
    asleep: Asleep,
    wakes: Wakes,
}

/// What to call to have something drawn. Neither may be about a window that
/// is closed, if it is still there: see [`closed`].
pub struct Wakes {
    /// When the window is minimized.
    pub minimized: Box<dyn Fn()>,
    /// To have the window itself drawn again.
    pub redraw: Box<dyn Fn()>,
}

/// A window is moved by its only tab, and the pointer is in the row of
/// another one, which is to show the tab.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Over {
    pub window: Handle,
    /// Where the pointer is in the content of that, in pixels.
    pub x: i32,
    /// It was let go of there, and the tab is to go into that window. Until
    /// that is done (see [`settle`]) nothing is to be seen of its own one.
    pub let_go: bool,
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
/// the window is minimized.
///
/// The window gets lower by the title bar, and what it has as its content
/// stays as large as it is. OpenGL has begun to draw in it by now, and is
/// not told of a content that grows in a window that does not: the graphics
/// driver may go on with the size from before until the window is resized.
/// OpenGL measures from the bottom, so the top of the content is cut off then.
pub fn install(window: Handle, asleep: Asleep, wakes: Wakes) -> bool {
    let hwnd = window.hwnd();
    let state = Box::new(State {
        parts: Cell::default(),
        on_maximize: Cell::default(),
        pressed: Cell::default(),
        moves: Cell::default(),
        by_tab: Cell::default(),
        over: Cell::default(),
        held_at: Cell::default(),
        looked_through: Cell::default(),
        takes_tabs: Cell::default(),
        icons: Cell::default(),
        asleep,
        wakes,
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
/// tabs take, and `takes_tabs` whether there can be more from other windows.
pub fn set_row(window: Handle, row: &Row, tabs: Rect, ppp: f32, takes_tabs: bool) {
    if let (Some(state), Some(parts)) = (state_of(window), Parts::of(row, tabs, ppp)) {
        state.parts.set(parts);
        state.takes_tabs.set(takes_tabs);
    }
}

/// Whether the title bar was pressed since this was last asked: egui does
/// not hear of it, and a menu that is open is to close then.
pub fn was_pressed(window: Handle) -> bool {
    state_of(window).is_some_and(|s| s.pressed.replace(false))
}

/// Says that the window is about to be told to move with the pointer, which
/// holds it by its only tab, at `at` in its content, in pixels. For that winit has its title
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

/// The row of another window that a window is held over by its only tab.
pub fn over(window: Handle) -> Option<Over> {
    state_of(window)?.over.get()
}

/// The button was let go of before the window was moved by Windows. Returns
/// whether that was over the row of another one, as [`over`] says then.
pub fn let_go(window: Handle) -> bool {
    let Some(state) = state_of(window) else {
        return false;
    };
    let now = unsafe { row_under_pointer(window.hwnd(), state) };
    let Some(now) = now else { return false };
    veil(window, true);
    state.over.set(Some(Over {
        let_go: true,
        ..now
    }));
    (state.wakes.redraw)();
    true
}

/// What [`over`] has said is done. If the window stays it is seen again.
pub fn settle(window: Handle, stays: bool) {
    if let Some(state) = state_of(window) {
        state.over.set(None);
        if stays {
            veil(window, false);
        }
    }
}

/// The window is closed, and goes soon.
pub fn closed(window: Handle) {
    if let Some(state) = state_of(window) {
        state.takes_tabs.set(false);
        state.by_tab.set(false);
        state.over.set(None);
    }
}

/// The row under the pointer that the window `hwnd`, which is moved by its
/// only tab, is held over. `hwnd` itself is in the way, on top of all others.
unsafe fn row_under_pointer(hwnd: HWND, state: &State) -> Option<Over> {
    unsafe {
        let mut pointer = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pointer);
        state.looked_through.set(true);
        let under = GetAncestor(WindowFromPoint(pointer), GA_ROOT);
        state.looked_through.set(false);
        let on = |window, away| on_row(window, pointer, away);
        if under != hwnd
            && let Some(over) = on(under, false)
        {
            return Some(over);
        }
        // To come off a row again it has to go further, as a tab has to that
        // is dragged off its own.
        on(state.over.get()?.window.hwnd(), true)
    }
}

/// The row of a window with the pointer in it, if that takes tabs. With
/// `away`, the pointer may be a little outside of it.
unsafe fn on_row(window: HWND, pointer: POINT, away: bool) -> Option<Over> {
    unsafe {
        // What is kept with the windows of another texpeek is not here.
        if GetWindowThreadProcessId(window, std::ptr::null_mut()) != GetCurrentThreadId() {
            return None;
        }
        let window = Handle::from_hwnd(window);
        let state = state_of(window).filter(|s| s.takes_tabs.get())?;
        let mut at = pointer;
        if ScreenToClient(window.hwnd(), &mut at) == 0 {
            return None;
        }
        let parts = state.parts.get();
        let away = if away {
            (parts.height as f32 * LOOSE / STRIP).round() as i32
        } else {
            0
        };
        // Up to the buttons of the window.
        let [.., minimize, _] = parts.taken;
        let is_on = (-away..minimize.left + away).contains(&at.x)
            && (-away..parts.height + away).contains(&at.y);
        is_on.then_some(Over {
            window,
            x: at.x,
            let_go: false,
        })
    }
}

/// The window is moved by its only tab, and Windows is about to put it at
/// `rect`. Over the row of another one, that shows the tab, and nothing is
/// to be seen of the window until it leaves the row. It stays where it is
/// meanwhile: Windows has the window on top drawn first, and moved all the
/// time it would keep the other one from being drawn.
unsafe fn follow_tab(hwnd: HWND, state: &State, rect: &mut RECT) {
    let window = Handle::from_hwnd(hwnd);
    unsafe {
        let now = row_under_pointer(hwnd, state);
        let before = state.over.replace(now);
        let mut pointer = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pointer);
        if now.is_some() {
            if before.is_none() {
                state
                    .held_at
                    .set((pointer.x - rect.left, pointer.y - rect.top));
                veil(window, true);
            }
            *rect = window_rect(hwnd);
        } else if before.is_some() {
            // Windows goes on from where the window was, not from where the
            // pointer is. It is not to be seen before it is there.
            let (x, y) = state.held_at.get();
            let (x, y) = (pointer.x - x, pointer.y - y);
            let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE;
            SetWindowPos(hwnd, std::ptr::null_mut(), x, y, 0, 0, flags);
            *rect = window_rect(hwnd);
            veil(window, false);
        }
        if now != before {
            redraw(before);
            redraw(now);
        }
    }
}

/// Has the window that something is held over drawn again.
fn redraw(over: Option<Over>) {
    let state = over.and_then(|o| state_of(o.window));
    if let Some(state) = state.filter(|s| s.takes_tabs.get()) {
        (state.wakes.redraw)();
    }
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
            WM_NCHITTEST if state.looked_through.get() => HTTRANSPARENT as LRESULT,
            WM_MOVING if state.by_tab.get() => {
                pass();
                follow_tab(hwnd, state, &mut *(lparam as *mut RECT));
                1
            }
            WM_EXITSIZEMOVE if state.by_tab.replace(false) => {
                let over = state.over.get();
                if let Some(over) = over {
                    // With Escape the window goes back to where it was.
                    if button_held() == Some(true) {
                        settle(Handle::from_hwnd(hwnd), true);
                    } else {
                        state.over.set(Some(Over {
                            let_go: true,
                            ..over
                        }));
                        (state.wakes.redraw)();
                    }
                }
                redraw(over);
                pass()
            }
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
                state.by_tab.set(true);
                state.over.set(None);
                // It is back once the button is let go of, or at once if it
                // was before the pointer moved.
                let result = DefSubclassProc(hwnd, message, wparam, point(pointer));
                if let Some(state) = state_of(Handle::from_hwnd(hwnd)) {
                    state.by_tab.set(false);
                }
                result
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
                    (state.wakes.minimized)();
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
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEINPUT,
        SendInput,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE,
        PeekMessageW, RegisterClassW, SWP_NOSIZE, SetCursorPos, WINDOWPOS, WM_CANCELMODE,
        WM_WINDOWPOSCHANGED, WNDCLASSW, WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    thread_local! {
        /// The size of the content that a graphics driver takes the window
        /// to have which looks at it when the window is resized.
        static SEEN: Cell<(i32, i32)> = const { Cell::new((0, 0)) };
    }

    fn wakes() -> Wakes {
        Wakes {
            minimized: Box::new(|| {}),
            redraw: Box::new(|| {}),
        }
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
            assert!(install(window, Asleep::default(), wakes()));
            assert_eq!(top(), 0);
            assert_eq!(size(hwnd), before);
            assert_eq!(SEEN.get(), before);
            DestroyWindow(hwnd);
        }
    }

    fn is_out_of_sight(window: Handle) -> bool {
        let mut cloaked = 0u32;
        let (what, size) = (DWMWA_CLOAKED as u32, size_of::<u32>() as u32);
        unsafe {
            DwmGetWindowAttribute(window.hwnd(), what, (&raw mut cloaked).cast(), size);
        }
        cloaked != 0
    }

    /// Lets the windows of this thread have what has come for them.
    fn catch_up() {
        for _ in 0..20 {
            unsafe {
                let mut message: MSG = std::mem::zeroed();
                while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn press(pressed: bool) {
        let mi = MOUSEINPUT {
            dx: 0,
            dy: 0,
            mouseData: 0,
            dwFlags: if pressed {
                MOUSEEVENTF_LEFTDOWN
            } else {
                MOUSEEVENTF_LEFTUP
            },
            time: 0,
            dwExtraInfo: 0,
        };
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi },
        };
        unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) };
    }

    /// A window is moved by Windows, with the button held, over the row of
    /// another one, off it, and back again, and let go of there. This takes
    /// the pointer away from whoever is at the computer, so it is for CI.
    #[test]
    fn a_window_is_held_over_the_row_of_another_one() {
        if std::env::var_os("CI").is_none() {
            return;
        }
        let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
        let class = wide("a row of the test");
        unsafe {
            let mut c: WNDCLASSW = std::mem::zeroed();
            c.lpfnWndProc = Some(DefWindowProcW);
            c.lpszClassName = class.as_ptr();
            assert_ne!(RegisterClassW(&c), 0);
        }
        type Seen = (Option<Over>, bool, (i32, i32));
        let seen: Rc<RefCell<Vec<Seen>>> = Rc::default();
        let held: Rc<Cell<Option<Handle>>> = Rc::default();
        let window = |x: i32, y: i32| {
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOPMOST,
                    class.as_ptr(),
                    class.as_ptr(),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    x,
                    y,
                    500,
                    200,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            assert!(!hwnd.is_null());
            let window = Handle::from_hwnd(hwnd);
            let (seen, held) = (seen.clone(), held.clone());
            let wakes = Wakes {
                minimized: Box::new(|| {}),
                redraw: Box::new(move || {
                    let Some(held) = held.get() else { return };
                    let at = unsafe { window_rect(held.hwnd()) };
                    let at = (at.left, at.top);
                    seen.borrow_mut()
                        .push((over(held), is_out_of_sight(held), at));
                }),
            };
            assert!(install(window, Asleep::default(), wakes));
            let row = Row::new(
                Rect::from_min_size(Pos2::ZERO, egui::vec2(480.0, 190.0)),
                true,
            );
            set_row(window, &row, row.tabs, 1.0, true);
            window
        };
        let (other, moved) = (window(60, 60), window(80, 340));
        held.set(Some(moved));
        // Where the content of a window begins on the screen.
        let origin = |w: Handle| {
            let mut at = POINT { x: 0, y: 0 };
            unsafe { ClientToScreen(w.hwnd(), &mut at) };
            (at.x, at.y)
        };
        let (row, start) = (origin(other), origin(moved));
        let tab = (90, 18);
        let begin = unsafe { window_rect(moved.hwnd()) };
        unsafe { SetCursorPos(start.0 + tab.0, start.1 + tab.1) };
        catch_up();
        press(true);
        catch_up();

        let hwnd = moved.hwnd() as isize;
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let hand = std::thread::spawn(move || {
            let mut at = (start.0 + tab.0, start.1 + tab.1);
            let mut go = |to: (i32, i32)| {
                let from = at;
                for i in 1..=10 {
                    at = (
                        from.0 + (to.0 - from.0) * i / 10,
                        from.1 + (to.1 - from.1) * i / 10,
                    );
                    unsafe { SetCursorPos(at.0, at.1) };
                    std::thread::sleep(Duration::from_millis(20));
                }
                std::thread::sleep(Duration::from_millis(200));
            };
            std::thread::sleep(Duration::from_millis(300));
            go((row.0 + 200, row.1 + 18));
            // Close below it, it is still there. Further down it is not.
            go((row.0 + 200, row.1 + 50));
            go((row.0 + 250, row.1 + 120));
            go((row.0 + 300, row.1 + 10));
            press(false);
            if rx.recv_timeout(Duration::from_secs(5)).is_err() {
                // Or the test would never end.
                unsafe { PostMessageW(hwnd as HWND, WM_CANCELMODE, 0, 0) };
                return false;
            }
            true
        });
        moves(moved, tab);
        let caption = HTCAPTION as WPARAM;
        unsafe { SendMessageW(moved.hwnd(), WM_NCLBUTTONDOWN, caption, 0) };
        tx.send(()).unwrap();
        assert!(hand.join().unwrap(), "the move did not end by itself");
        catch_up();

        let seen = seen.take();
        let trace = format!(
            "{begin:?}, {row:?}: {seen:?}",
            begin = (begin.left, begin.top)
        );
        let came = seen.iter().position(|s| s.0.is_some()).expect(&trace);
        let left = seen.iter().skip(came).position(|s| s.0.is_none());
        let left = came + left.expect(&trace);
        assert!(
            seen[came..left]
                .iter()
                .all(|s| s.0.unwrap().window == other)
        );
        assert!(
            seen[came..left].iter().any(|s| s.0.unwrap().x == 200),
            "{trace}"
        );
        // While it is over the row it stays where it was, and is not seen.
        assert!(
            seen[came..left].iter().all(|s| s.2 == seen[came].2),
            "{trace}"
        );
        assert!(seen[came..left].iter().all(|s| s.1), "{trace}");
        // Off it, it is where the pointer holds it.
        let (_, hidden, (x, y)) = seen[left];
        assert!(!hidden, "{trace}");
        let pointer = (
            x + start.0 + tab.0 - begin.left,
            y + start.1 + tab.1 - begin.top,
        );
        assert!((row.0 + 200..=row.0 + 250).contains(&pointer.0), "{trace}");
        assert!((row.1 + 60..=row.1 + 120).contains(&pointer.1), "{trace}");
        let last = over(moved).expect(&trace);
        assert!(
            last.window == other && last.x == 300 && last.let_go,
            "{trace}"
        );
        assert!(is_out_of_sight(moved));
        settle(moved, true);
        assert!(over(moved).is_none() && !is_out_of_sight(moved));
        unsafe {
            DestroyWindow(moved.hwnd());
            DestroyWindow(other.hwnd());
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
