//! Messages from the command-line part of texpeek: help, version and errors
//! that stop it from starting.
//!
//! Release builds on Windows are GUI programs without a console of their own,
//! so text printed to stdout or stderr is lost unless it is redirected. There
//! the text goes to the console of the terminal texpeek was started from, if
//! any, and otherwise into a message box.

/// Shows help or version text.
pub fn info(text: &str) {
    match sink(Stream::Out) {
        Sink::Console | Sink::Redirected => print!("{text}"),
        Sink::Nowhere => dialog(rfd::MessageLevel::Info, text),
    }
}

/// Shows an error. When the output is redirected, for example by an editor
/// that launched the viewer, a message box is shown as well: the editor's
/// log is easy to miss.
pub fn error(text: &str) {
    match sink(Stream::Err) {
        Sink::Console => eprintln!("{text}"),
        Sink::Redirected => {
            eprintln!("{text}");
            dialog(rfd::MessageLevel::Error, text);
        }
        Sink::Nowhere => dialog(rfd::MessageLevel::Error, text),
    }
}

#[derive(Clone, Copy)]
enum Stream {
    Out,
    Err,
}

// Only Windows tells the cases apart.
#[cfg_attr(not(windows), allow(dead_code))]
enum Sink {
    /// A terminal shows the text.
    Console,
    /// The text goes to a file or a pipe.
    Redirected,
    /// Nothing would show the text.
    Nowhere,
}

fn dialog(level: rfd::MessageLevel, text: &str) {
    rfd::MessageDialog::new()
        .set_level(level)
        .set_title("texpeek")
        .set_description(text.trim_end())
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

#[cfg(not(windows))]
fn sink(_stream: Stream) -> Sink {
    Sink::Console
}

#[cfg(windows)]
fn sink(stream: Stream) -> Sink {
    use std::ffi::c_void;

    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(std_handle: u32) -> *mut c_void;
        fn GetConsoleMode(console: *mut c_void, mode: *mut u32) -> i32;
        fn AttachConsole(process_id: u32) -> i32;
    }

    let which = match stream {
        Stream::Out => STD_OUTPUT_HANDLE,
        Stream::Err => STD_ERROR_HANDLE,
    };
    // SAFETY: plain Win32 calls; `mode` outlives the call that writes it.
    unsafe {
        let handle = GetStdHandle(which);
        if !handle.is_null() && handle as isize != -1 {
            let mut mode = 0;
            return if GetConsoleMode(handle, &mut mode) != 0 {
                Sink::Console
            } else {
                Sink::Redirected
            };
        }
        // No standard handle: a GUI program started from a terminal or from
        // Explorer. Attaching to the parent's console also sets the standard
        // handles, which Rust looks up on every write.
        if AttachConsole(ATTACH_PARENT_PROCESS) != 0 {
            Sink::Console
        } else {
            Sink::Nowhere
        }
    }
}
