//! What each system does its own way: window management that egui has no
//! command for, paths, text in the ANSI code page, and leaving the job of
//! the program that started texpeek.

use std::path::{Path, PathBuf};

/// The full path of a file named on the command line. On Unix `..` after a
/// symbolic link leads elsewhere than the text says, so the folder is
/// resolved by the system if it exists. Windows takes `..` as text.
pub fn full_path(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    #[cfg(unix)]
    if let (Some(dir), Some(name)) = (abs.parent(), abs.file_name())
        && let Ok(dir) = std::fs::canonicalize(dir)
    {
        return dir.join(name);
    }
    abs
}

/// Hands memory that was freed back to the system. The C library of Linux
/// keeps much of it, for each thread; Windows has back what is large at once.
pub fn give_back_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: it only looks through what is free, and may be called at any time.
    unsafe {
        libc::malloc_trim(0);
    }
}

/// What the system knows a window by. There is something to do with it on
/// Windows only.
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Handle(isize);

#[cfg(windows)]
impl Handle {
    /// That of the window texpeek starts with.
    pub fn of(window: &impl raw_window_handle::HasWindowHandle) -> Option<Handle> {
        match window.window_handle().ok()?.as_raw() {
            raw_window_handle::RawWindowHandle::Win32(h) => Some(Handle(h.hwnd.get())),
            _ => None,
        }
    }

    /// That of the window with this title, among those that this thread has
    /// made: egui does not tell which one it made for a viewport.
    pub fn titled(title: &str) -> Option<Handle> {
        use windows_sys::Win32::Foundation::{HWND, LPARAM};
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumThreadWindows, InternalGetWindowText,
        };
        struct Search {
            title: Vec<u16>,
            found: Option<Handle>,
        }
        unsafe extern "system" fn look(hwnd: HWND, search: LPARAM) -> i32 {
            let search = unsafe { &mut *(search as *mut Search) };
            let mut text = [0u16; 128];
            let n = unsafe { InternalGetWindowText(hwnd, text.as_mut_ptr(), text.len() as i32) };
            if text[..usize::try_from(n).unwrap_or(0)] == search.title[..] {
                search.found = Some(Handle(hwnd as isize));
            }
            // On to the next one, until it is found.
            i32::from(search.found.is_none())
        }
        let mut search = Search {
            title: title.encode_utf16().collect(),
            found: None,
        };
        unsafe {
            EnumThreadWindows(
                GetCurrentThreadId(),
                Some(look),
                (&raw mut search) as LPARAM,
            )
        };
        search.found
    }

    pub fn hwnd(self) -> windows_sys::Win32::Foundation::HWND {
        self.0 as windows_sys::Win32::Foundation::HWND
    }
}

/// Keeps a window from being seen, or stops that. Unlike a hidden one it is
/// there for all else, and what is drawn in it stays.
#[cfg(windows)]
pub fn veil(window: Handle, on: bool) {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
    let on = i32::from(on);
    let (hwnd, what, size) = (window.hwnd(), DWMWA_CLOAK as u32, size_of::<i32>() as u32);
    unsafe { DwmSetWindowAttribute(hwnd, what, (&raw const on).cast(), size) };
}

/// Whether the first button of the mouse is held right now, whatever has been
/// told of it so far. `None` where the system does not say.
pub fn button_held() -> Option<bool> {
    // In tests nobody holds it, whatever they say.
    #[cfg(all(windows, not(test)))]
    {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
        unsafe {
            let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
            let button = if swapped { VK_RBUTTON } else { VK_LBUTTON };
            Some(GetAsyncKeyState(i32::from(button)) < 0)
        }
    }
    #[cfg(any(not(windows), test))]
    None
}

/// Where the pointer is on the screen right now, in pixels. `None` where the
/// system does not say.
pub fn pointer() -> Option<egui::Pos2> {
    #[cfg(all(windows, not(test)))]
    {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
        let mut at = POINT { x: 0, y: 0 };
        let there = unsafe { GetCursorPos(&mut at) } != 0;
        there.then(|| egui::pos2(at.x as f32, at.y as f32))
    }
    #[cfg(any(not(windows), test))]
    None
}

/// Brings the window in front of other windows, out of the taskbar if it
/// is minimized, without taking the keyboard focus, so that typing in the
/// editor carries on.
#[cfg(windows)]
pub fn raise_without_focus(window: Handle) {
    raise_hwnd(window.hwnd());
}

#[cfg(windows)]
fn raise_hwnd(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowPlacement, HWND_NOTOPMOST, HWND_TOPMOST, IsIconic,
        SW_SHOWMAXIMIZED, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SetForegroundWindow, SetWindowPos, ShowWindow, WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
    };
    // Windows does not let a background program put a window on top of
    // the one the user is working in, but making it topmost and then not
    // topmost again leaves it on top of the others.
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    unsafe {
        if IsIconic(hwnd) != 0 {
            let mut placement: WINDOWPLACEMENT = std::mem::zeroed();
            placement.length = size_of::<WINDOWPLACEMENT>() as u32;
            let maximized = GetWindowPlacement(hwnd, &mut placement) != 0
                && placement.flags & WPF_RESTORETOMAXIMIZED != 0;
            if maximized {
                // There is no way to maximize without activating: give the
                // focus back to the window that had it.
                let before = GetForegroundWindow();
                ShowWindow(hwnd, SW_SHOWMAXIMIZED);
                if !before.is_null() && before != hwnd {
                    SetForegroundWindow(before);
                }
            } else {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
        SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
    }
}

/// How soon the second click of a double click has to come, as it is set in
/// Windows.
pub fn double_click_time() -> std::time::Duration {
    #[cfg(windows)]
    let ms = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
    #[cfg(not(windows))]
    let ms = 500u32;
    std::time::Duration::from_millis(ms.into())
}

/// Has the place of the pointer reported whenever it comes back into the
/// window. winit leaves that out if it is where it was when it left, as after
/// a double click that brought the editor over the window and Alt+Tab back,
/// and egui drops clicks and turns of the wheel as long as it does not know
/// the place. The same before each button: Windows can tell of one before it
/// tells that the pointer has moved to where that was pressed.
#[cfg(windows)]
pub fn follow_pointer(window: Handle) {
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    // Without it, the pointer has to be moved a little.
    unsafe { SetWindowSubclass(window.hwnd(), Some(on_pointer), 1, HERE) };
}

/// Whether the pointer has left a window since it was last in it: what is
/// kept with [`on_pointer`] for each window.
#[cfg(windows)]
const HERE: usize = 0;
#[cfg(windows)]
const HAS_LEFT: usize = 1;

#[cfg(windows)]
unsafe extern "system" fn on_pointer(
    hwnd: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
    id: usize,
    left: usize,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE,
        WM_NCDESTROY, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP,
    };
    // WM_MOUSELEAVE, which windows-sys has among the controls.
    const LEAVE: u32 = 0x02A3;
    unsafe {
        match message {
            LEAVE => {
                SetWindowSubclass(hwnd, Some(on_pointer), id, HAS_LEFT);
            }
            // One pixel beside its place first, which is then a new one.
            WM_MOUSEMOVE if left == HAS_LEFT => {
                SetWindowSubclass(hwnd, Some(on_pointer), id, HERE);
                SendMessageW(hwnd, message, wparam, lparam ^ 1);
            }
            // The place comes with the button, but winit does not pass it on.
            // If it is known already, nothing comes of this.
            WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN
            | WM_MBUTTONUP | WM_XBUTTONDOWN | WM_XBUTTONUP => {
                SendMessageW(hwnd, WM_MOUSEMOVE, wparam & 0xFFFF, lparam);
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(on_pointer), id);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

/// Elsewhere the window manager decides. Un-minimizing is all we ask, and
/// only of a minimized window: on X11 it asks for the focus too.
#[cfg(not(windows))]
pub fn raise_without_focus(ctx: &egui::Context, window: egui::ViewportId) {
    let minimized = ctx.input(|i| i.raw.viewports.get(&window).and_then(|v| v.minimized));
    if minimized == Some(true) {
        ctx.send_viewport_cmd_to(window, egui::ViewportCommand::Minimized(false));
    }
}

/// A link's address as it is handed to the system's browser, if it is one
/// for it (see [`is_web_address`]). A space in it, as LaTeX writes it into
/// the PDF, is written the way addresses have it.
pub fn web_address(uri: &str) -> Option<String> {
    let uri = uri.trim().replace(' ', "%20").replace('"', "%22");
    is_web_address(&uri).then_some(uri)
}

/// Whether an address is one to hand to the system's browser: a web page or
/// a mail address, written the way those are. A PDF can name any address,
/// and any program registered for one would be started.
fn is_web_address(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    let known = ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme) && uri.len() > scheme.len());
    known && uri.len() <= 2048 && uri.chars().all(|c| !c.is_whitespace() && !c.is_control())
}

/// Opens a web address (see [`web_address`]) in the system's browser. Not
/// to be called on the GUI thread: Windows returns once the browser has
/// been started, which can take a while.
#[cfg(windows)]
pub fn open_in_browser(uri: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    if !is_web_address(uri) {
        return Err("not a web address".into());
    }
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
    let (verb, target) = (wide("open"), wide(uri));
    let result = unsafe {
        let com = CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
        let result = ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
        if com >= 0 {
            CoUninitialize();
        }
        result
    };
    // Above 32 it went well; below, the value is an error code.
    if result as isize > 32 {
        Ok(())
    } else {
        Err(format!(
            "Windows could not open it (error {})",
            result as isize
        ))
    }
}

#[cfg(not(windows))]
pub fn open_in_browser(uri: &str) -> Result<(), String> {
    if !is_web_address(uri) {
        return Err("not a web address".into());
    }
    start_opener(&[uri.as_ref()])
}

/// The program that opens things the way the desktop does.
#[cfg(not(windows))]
fn start_opener(args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|mut child| {
            // Reap it when it is done, without waiting here.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        })
        .map_err(|e| format!("{opener}: {e}"))
}

/// Shows `file` in the system's file manager: its folder, with the file
/// selected where the file manager can do that. If the file is gone, as a
/// PDF is while it is compiled, the folder alone.
///
/// May take a while, on a network drive that does not answer: not to be
/// called on the GUI thread.
#[cfg(windows)]
pub fn show_in_folder(file: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::UI::Shell::{
        ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems, ShellExecuteW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let folder = folder_of(file)?;
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    let (item, dir) = (wide(file), wide(folder));
    unsafe {
        let com = CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        );
        let id = ILCreateFromPathW(item.as_ptr());
        let mut shown = false;
        if !id.is_null() {
            // Without a list of items, the one given is selected in its
            // folder. A window that shows the folder already is used.
            shown = SHOpenFolderAndSelectItems(id, 0, std::ptr::null(), 0) >= 0;
            ILFree(id);
        }
        let mut result = Ok(());
        if !shown {
            let verb = wide(Path::new("open"));
            let code = ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                dir.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            ) as isize;
            if code <= 32 {
                result = Err(format!(
                    "Windows could not open {} (error {code})",
                    folder.display()
                ));
            }
        }
        if com >= 0 {
            CoUninitialize();
        }
        result
    }
}

#[cfg(not(windows))]
pub fn show_in_folder(file: &Path) -> Result<(), String> {
    let folder = folder_of(file)?;
    if cfg!(target_os = "macos") && file.exists() {
        start_opener(&["-R".as_ref(), file.as_os_str()])
    } else {
        start_opener(&[folder.as_os_str()])
    }
}

/// The folder a file is in, if it is there. Only a folder is ever opened,
/// not a program that has taken its place.
fn folder_of(file: &Path) -> Result<&Path, String> {
    let folder = file
        .parent()
        .filter(|f| !f.as_os_str().is_empty())
        .ok_or("the file is in no folder")?;
    if folder.is_dir() {
        Ok(folder)
    } else {
        Err(format!("the folder {} was not found", folder.display()))
    }
}

/// Whether this process dies with the program that started it, but may
/// leave it by starting itself again. Node.js (libuv) puts the programs it
/// starts without detaching them into a job that is killed when it exits,
/// and lets them start others outside it: LaTeX Workshop runs its SyncTeX
/// command that way, so a texpeek window it opened would close whenever
/// VS Code reloads its window.
#[cfg(windows)]
pub fn killed_with_launcher() -> bool {
    job_breakaway().is_some()
}

#[cfg(not(windows))]
pub fn killed_with_launcher() -> bool {
    false
}

/// The process creation flags that leave this process's job, if it is
/// killed with its job and allows that.
#[cfg(windows)]
fn job_breakaway() -> Option<u32> {
    use windows_sys::Win32::System::JobObjects::{
        IsProcessInJob, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, QueryInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{CREATE_BREAKAWAY_FROM_JOB, GetCurrentProcess};
    unsafe {
        let mut in_job = 0;
        if IsProcessInJob(GetCurrentProcess(), std::ptr::null_mut(), &mut in_job) == 0
            || in_job == 0
        {
            return None;
        }
        // With no job handle, the job this process is in.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        let ok = QueryInformationJobObject(
            std::ptr::null_mut(),
            JobObjectExtendedLimitInformation,
            (&raw mut info).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            std::ptr::null_mut(),
        );
        let limits = info.BasicLimitInformation.LimitFlags;
        if ok == 0 || limits & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE == 0 {
            None
        } else if limits & JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK != 0 {
            Some(0)
        } else if limits & JOB_OBJECT_LIMIT_BREAKAWAY_OK != 0 {
            Some(CREATE_BREAKAWAY_FROM_JOB)
        } else {
            None
        }
    }
}

/// Starts this program again, with arguments `args`, outside the job of the
/// program that started this one (see [`killed_with_launcher`]).
#[cfg(windows)]
pub fn start_again(args: Vec<std::ffi::OsString>) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    let flags = job_breakaway().ok_or("texpeek cannot leave its job")?;
    // The new process must not hold on to the pipes this one was given:
    // whoever started it may wait for them to close.
    for std in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        unsafe {
            let h = GetStdHandle(std);
            if !h.is_null() && h != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
                SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(flags)
        .spawn()
        .map(drop)
        .map_err(|e| format!("could not start texpeek again: {e}"))
}

#[cfg(not(windows))]
pub fn start_again(_args: Vec<std::ffi::OsString>) -> Result<(), String> {
    Err("not needed here".into())
}

/// The integrity level of the programs the user runs, and of objects that
/// have no label.
#[cfg(windows)]
pub const MEDIUM_INTEGRITY: u32 = 0x2000;

/// Whether this process was started with more rights than the user's
/// programs have: run as administrator, through UAC. Then nothing those
/// programs can change (the user's registry, folders, environment and VS
/// Code extensions) may choose a program for it to run. Not so where UAC is
/// off, or for the built-in Administrator: all their programs run alike.
/// If it cannot be read, it is taken to be so.
#[cfg(windows)]
pub fn elevated() -> bool {
    use windows_sys::Win32::Security::{
        TOKEN_ELEVATION_TYPE, TokenElevationType, TokenElevationTypeDefault,
        TokenElevationTypeLimited,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let Ok(buf) = token_info(unsafe { GetCurrentProcess() }, TokenElevationType) else {
        return true;
    };
    let kind = unsafe { *buf.as_ptr().cast::<TOKEN_ELEVATION_TYPE>() };
    kind != TokenElevationTypeDefault && kind != TokenElevationTypeLimited
}

#[cfg(not(windows))]
pub fn elevated() -> bool {
    false
}

/// What the token of `process` says about `class`: the structure, in a
/// buffer aligned for it. `process` needs `PROCESS_QUERY_LIMITED_INFORMATION`.
#[cfg(windows)]
pub(crate) fn token_info(
    process: windows_sys::Win32::Foundation::HANDLE,
    class: windows_sys::Win32::Security::TOKEN_INFORMATION_CLASS,
) -> std::io::Result<Vec<u64>> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::OpenProcessToken;
    let mut token = std::ptr::null_mut();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut len = 0u32;
    unsafe { GetTokenInformation(token, class, std::ptr::null_mut(), 0, &mut len) };
    let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
    let size = (buf.len() * 8) as u32;
    let ok = unsafe { GetTokenInformation(token, class, buf.as_mut_ptr().cast(), size, &mut len) };
    let result = if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(buf)
    };
    unsafe { CloseHandle(token) };
    result
}

/// The integrity level of `process`: [`MEDIUM_INTEGRITY`] for the programs
/// the user runs, 0x3000 for those run as administrator, 0x1000 in
/// sandboxes.
#[cfg(windows)]
pub fn integrity_of(process: windows_sys::Win32::Foundation::HANDLE) -> Option<u32> {
    use windows_sys::Win32::Security::{TOKEN_MANDATORY_LABEL, TokenIntegrityLevel};
    let buf = token_info(process, TokenIntegrityLevel).ok()?;
    let label = unsafe { &*buf.as_ptr().cast::<TOKEN_MANDATORY_LABEL>() };
    Some(unsafe { last_rid(label.Label.Sid) })
}

/// The last part of a SID: in an integrity label, the level.
///
/// # Safety
/// `sid` must point to a valid SID.
#[cfg(windows)]
pub unsafe fn last_rid(sid: windows_sys::Win32::Security::PSID) -> u32 {
    use windows_sys::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount};
    unsafe {
        let count = *GetSidSubAuthorityCount(sid);
        if count == 0 {
            return 0;
        }
        *GetSidSubAuthority(sid, u32::from(count) - 1)
    }
}

/// Text in the ANSI code page of Windows (GBK on Chinese Windows), if it is
/// valid there.
#[cfg(windows)]
pub fn from_ansi(bytes: &[u8]) -> Option<String> {
    use windows_sys::Win32::Globalization::{CP_ACP, MB_ERR_INVALID_CHARS, MultiByteToWideChar};
    let len = i32::try_from(bytes.len()).ok().filter(|&n| n > 0)?;
    let convert = |out: &mut [u16]| unsafe {
        let size = i32::try_from(out.len()).unwrap_or(i32::MAX);
        let out = if out.is_empty() {
            std::ptr::null_mut()
        } else {
            out.as_mut_ptr()
        };
        MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, bytes.as_ptr(), len, out, size)
    };
    let needed = usize::try_from(convert(&mut [])).ok().filter(|&n| n > 0)?;
    let mut wide = vec![0; needed];
    let written = usize::try_from(convert(&mut wide))
        .ok()
        .filter(|&n| n > 0)?;
    wide.truncate(written);
    Some(String::from_utf16_lossy(&wide))
}

#[cfg(not(windows))]
pub fn from_ansi(_bytes: &[u8]) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_in_addresses_are_written_as_they_should_be() {
        assert_eq!(
            web_address("mailto:me@uni.edu?subject=A \"new\" question ").as_deref(),
            Some("mailto:me@uni.edu?subject=A%20%22new%22%20question")
        );
        assert_eq!(
            web_address("https://example.com/a%20b").as_deref(),
            Some("https://example.com/a%20b")
        );
        assert_eq!(web_address("file:///C:/a b.exe"), None);
        assert_eq!(web_address("https://example.com/a\tb"), None);
    }

    #[test]
    fn only_the_folder_of_a_file_is_opened() {
        let dir = std::env::temp_dir();
        // The file itself may be gone.
        assert_eq!(folder_of(&dir.join("gone.pdf")), Ok(dir.as_path()));
        assert!(folder_of(&dir.join("no-such-folder").join("a.pdf")).is_err());
        assert!(folder_of(Path::new("a.pdf")).is_err());
        let file = std::env::current_exe().unwrap();
        assert!(folder_of(&file.join("a.pdf")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn dot_dot_after_a_link_leads_where_the_system_says() {
        let root = std::env::temp_dir().join(format!("texpeek-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("real/sub")).unwrap();
        std::fs::create_dir_all(root.join("proj")).unwrap();
        std::os::unix::fs::symlink("../real/sub", root.join("proj/link")).unwrap();
        let real = std::fs::canonicalize(root.join("real")).unwrap();
        assert_eq!(
            full_path(&root.join("proj/link/../doc.pdf")),
            real.join("doc.pdf")
        );
        // A folder that does not exist (yet) is left as it is.
        let missing = root.join("nothere/../doc.pdf");
        assert_eq!(full_path(&missing), missing);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn only_web_and_mail_addresses_are_opened() {
        assert!(is_web_address("https://example.com/a?b=c&d=%20#e"));
        assert!(is_web_address("HTTP://example.com"));
        assert!(is_web_address("mailto:someone@example.com"));
        for bad in [
            "",
            "https://",
            "file:///C:/Windows/System32/calc.exe",
            "C:\\Windows\\System32\\calc.exe",
            "javascript:alert(1)",
            "ms-settings:",
            "run:calc.exe",
            "https://example.com/a b",
            "https://example.com/\u{0}",
            " https://example.com/",
        ] {
            assert!(!is_web_address(bad), "{bad}");
        }
        assert!(!is_web_address(&format!(
            "https://example.com/{}",
            "a".repeat(2100)
        )));
        assert!(open_in_browser("file:///etc/passwd").is_err());
    }

    #[test]
    fn relative_paths_become_full_ones() {
        assert!(full_path(Path::new("doc.pdf")).is_absolute());
    }

    /// Where the pointer is said to be when it comes back to where it left.
    #[cfg(windows)]
    #[test]
    fn a_pointer_that_comes_back_is_reported() {
        use std::cell::RefCell;
        use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
        use windows_sys::Win32::UI::Shell::SetWindowSubclass;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_MESSAGE, SendMessageW,
            WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
        };
        thread_local!(static SEEN: RefCell<Vec<(u32, isize)>> = const { RefCell::new(Vec::new()) });
        // In place of winit: the first one set gets what the last one leaves.
        unsafe extern "system" fn note(
            hwnd: HWND,
            message: u32,
            wparam: WPARAM,
            lparam: LPARAM,
            _: usize,
            _: usize,
        ) -> LRESULT {
            SEEN.with_borrow_mut(|s| s.push((message, lparam)));
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let null = std::ptr::null_mut;
        unsafe {
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null(),
                null(),
                std::ptr::null(),
            );
            assert!(!hwnd.is_null());
            assert_ne!(SetWindowSubclass(hwnd, Some(note), 7, 0), 0);
            assert_ne!(SetWindowSubclass(hwnd, Some(on_pointer), 1, HERE), 0);
            let at = (300 << 16) | 200;
            for message in [
                WM_MOUSEMOVE,
                WM_MOUSEMOVE,
                0x02A3,
                WM_MOUSEMOVE,
                WM_MOUSEMOVE,
            ] {
                SendMessageW(hwnd, message, 0, if message == 0x02A3 { 0 } else { at });
            }
            let seen = SEEN.take();
            // A button before the move that led to it: 1 is the left one, held.
            SendMessageW(hwnd, WM_LBUTTONDOWN, 1, at + 9);
            SendMessageW(hwnd, WM_LBUTTONUP, 0, at + 9);
            let pressed = SEEN.take();
            DestroyWindow(hwnd);
            let moved = |at| (WM_MOUSEMOVE, at);
            let back = [moved(at + 1), moved(at), moved(at)];
            assert_eq!(seen[..3], [moved(at), moved(at), (0x02A3, 0)]);
            assert_eq!(seen[3..], back);
            assert_eq!(pressed[..2], [moved(at + 9), (WM_LBUTTONDOWN, at + 9)]);
            assert_eq!(pressed[2..], [moved(at + 9), (WM_LBUTTONUP, at + 9)]);
        }
    }
}
