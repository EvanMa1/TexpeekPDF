//! Inverse search: showing a source line in the editor.
//!
//! The editor is, in this order:
//!
//! 1. the command set in the window's menu, or else the one given with
//!    `--inverse-search`, written as for SumatraPDF: `%f` is the file, `%l`
//!    the line, `%c` the column and `%%` a percent sign;
//! 2. the VS Code (or a fork of it: Insiders, VSCodium, Cursor, ...) that
//!    started texpeek, as LaTeX Workshop does;
//! 3. VS Code as installed.
//!
//! VS Code is asked with `-r -g FILE:LINE`. On Windows its executable is
//! started directly rather than `code.cmd`: no console window comes up, and
//! no cmd.exe reads `&` or `%` in file names.
//!
//! A texpeek run as administrator on Windows runs only what it was given:
//! its own command line, what another one run as administrator handed it,
//! or the editor run as administrator that started it. It does not look
//! for VS Code: found there or not, an editor started as administrator runs
//! extensions that the user's programs can change.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// What a texpeek process knows about the editor to use.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Editor {
    /// The command for inverse search, as given.
    pub command: Option<OsString>,
    /// The editor that started texpeek, if it is VS Code or a fork of it.
    pub launched_by: Option<PathBuf>,
    /// Arguments that editor was started with and needs again: to start at
    /// all (`--no-sandbox`, as snap and AppImage builds run it on Linux), to
    /// find its window (`--user-data-dir`), and to have the same extensions
    /// and language if it was closed since (`--extensions-dir`, `--locale`).
    pub launch_args: Vec<OsString>,
}

/// The command that shows a source line, as long as none is set in the
/// window's menu: written as it could be set there.
#[derive(Clone, Debug, PartialEq)]
pub struct InUse {
    pub command: String,
    pub origin: Origin,
}

/// Where a command comes from that is not set in the window's menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Origin {
    /// From `--inverse-search`.
    CommandLine,
    /// It is the VS Code that started texpeek.
    Opener,
    /// It is the VS Code found on the computer.
    Installed,
}

/// An editor that ends in error this soon after it started has likely not
/// shown the file. One that ends later was shown and closed by the user.
const QUICK_EXIT: Duration = Duration::from_secs(10);

impl Editor {
    /// What this process knows: its `--inverse-search` command, if any, and
    /// the editor that started it: `launched_by` with its `launch_args` if a
    /// texpeek that started this one again says so, or else the process that
    /// started this one.
    pub fn of_this_process(
        command: Option<OsString>,
        launched_by: Option<PathBuf>,
        launch_args: Vec<OsString>,
    ) -> Editor {
        let given = launched_by.filter(|p| p.is_absolute());
        let (launched_by, launch_args) = match given {
            Some(exe) => (Some(exe), launch_args),
            None => match parent() {
                Some((exe, args)) if exe.is_file() && is_vscode_like(&exe) => (Some(exe), args),
                _ => (None, Vec::new()),
            },
        };
        Editor {
            command: command.filter(|c| !c.is_empty()),
            launched_by,
            launch_args,
        }
    }

    /// Takes in what a texpeek started later knows: the latest command, and
    /// the editor that asked last.
    pub fn update(&mut self, newer: Editor) {
        if newer.command.is_some() {
            self.command = newer.command;
        }
        if newer.launched_by.is_some() {
            self.launched_by = newer.launched_by;
            self.launch_args = newer.launch_args;
        }
    }

    /// What shows a source line now, or why nothing does. Finding VS Code
    /// can take a moment.
    pub fn in_use(&self) -> Result<InUse, String> {
        if let Some(command) = &self.command {
            return Ok(InUse {
                command: command.to_string_lossy().into_owned(),
                origin: Origin::CommandLine,
            });
        }
        let (exe, args, origin) = self.vscode().map_err(|(why, _)| why.to_owned())?;
        let percent = Unit::from(b'%');
        // `%` stands for something in the arguments of a command.
        let literal = |a: &OsString| {
            let twice = |u| std::iter::repeat_n(u, if u == percent { 2 } else { 1 });
            from_units(to_units(a).into_iter().flat_map(twice).collect())
        };
        let args = args.iter().map(literal);
        let argv: Vec<OsString> = std::iter::once(exe.into_os_string())
            .chain(args)
            .chain(goto("%f:%l".into()))
            .collect();
        Ok(InUse {
            command: write_command(&argv, cfg!(windows))
                .to_string_lossy()
                .into_owned(),
            origin,
        })
    }

    /// The VS Code to use when no command is given, and what it is to be
    /// started with; or why there is none, and what to do about it.
    fn vscode(&self) -> Result<(PathBuf, Vec<OsString>, Origin), (&'static str, &'static str)> {
        // The editor that started texpeek may have been uninstalled since,
        // or moved by an upgrade.
        if let Some(exe) = self.launched_by.clone().filter(|p| p.is_file()) {
            return Ok((exe, self.launch_args.clone(), Origin::Opener));
        }
        if crate::platform::elevated() {
            return Err((
                "texpeek runs as administrator",
                "name the editor with --inverse-search, or start texpeek from VS Code run as administrator",
            ));
        }
        let exe = find_vscode().ok_or((
            "VS Code was not found",
            "start texpeek from VS Code, or name the editor in the menu, under Settings",
        ))?;
        Ok((exe, Vec::new(), Origin::Installed))
    }

    /// Opens `file` at `line` (1-based) in the editor, on a thread of its
    /// own: finding and starting the editor can take a moment. `column` is
    /// SyncTeX's, if it recorded one. `report` hears once whether the editor
    /// started, and again if it then ends in error soon after.
    pub fn open(
        &self,
        file: PathBuf,
        line: u32,
        column: Option<u32>,
        report: impl Fn(Result<(), String>) + Send + 'static,
    ) -> Result<(), String> {
        let editor = self.clone();
        std::thread::Builder::new()
            .name("texpeek-editor".into())
            .spawn(move || match editor.start(&file, line, column) {
                Ok((child, name)) => {
                    report(Ok(()));
                    if let Some(e) = watch(child, &name) {
                        report(Err(e));
                    }
                }
                Err(e) => report(Err(e)),
            })
            .map(drop)
            .map_err(|e| e.to_string())
    }

    /// Starts the editor on `file`: the process, and its name for messages.
    fn start(
        &self,
        file: &Path,
        line: u32,
        column: Option<u32>,
    ) -> Result<(Child, String), String> {
        check_source(file)?;
        let (program, args, run_as_node) = self.program(file, line, column)?;
        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // Not the folder of the source, which can come with the PDF from
        // anywhere: Windows looks for programs in the current folder first
        // (cmd.exe does, for a command it is given by name).
        if let Some(dir) = neutral_dir() {
            cmd.current_dir(dir);
        }
        // LaTeX Workshop starts texpeek with this set, from VS Code's
        // extension host: passed on, VS Code would run as Node.js instead.
        for var in [
            "ELECTRON_RUN_AS_NODE",
            "VSCODE_DEV",
            "VSCODE_ESM_ENTRYPOINT",
            "VSCODE_HANDLES_UNCAUGHT_ERRORS",
            "VSCODE_PARENT_PID",
            "VSCODE_CRASH_REPORTER_PROCESS_TYPE",
        ] {
            cmd.env_remove(var);
        }
        if run_as_node {
            cmd.env("ELECTRON_RUN_AS_NODE", "1");
        }
        cmd.env("ELECTRON_NO_ATTACH_CONSOLE", "1");
        #[cfg(windows)]
        prepare_windows(&mut cmd, &program);
        let name = program
            .file_name()
            .unwrap_or(program.as_os_str())
            .display()
            .to_string();
        match cmd.spawn() {
            Ok(child) => Ok((child, name)),
            Err(e) => Err(format!("could not start {name}: {e}")),
        }
    }

    /// The program that shows `file`, its arguments, and whether it is VS
    /// Code run as Node.js.
    fn program(
        &self,
        file: &Path,
        line: u32,
        column: Option<u32>,
    ) -> Result<(PathBuf, Vec<OsString>, bool), String> {
        Ok(match &self.command {
            Some(command) => {
                let mut argv = split_command(command, cfg!(windows)).into_iter();
                let program = argv.next().ok_or("the inverse search command is empty")?;
                let template: Vec<OsString> = argv.collect();
                // The scripts named as written: not a source file.
                let scripts = || {
                    template
                        .iter()
                        .filter(|a| !to_units(a).contains(&Unit::from(b'%')))
                        .map(Path::new)
                        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("js")))
                };
                // VS Code would show one that is not there, as a mistyped
                // cli.js, as a new file, and no error.
                if let Some(p) = scripts().find(|p| p.is_absolute() && !p.is_file()) {
                    return Err(format!(
                        "{}, named in the inverse search command, was not found",
                        p.display()
                    ));
                }
                // `Code.exe cli.js ...`, as code.cmd runs it, needs this.
                let cli_js = scripts().any(|p| {
                    p.file_name()
                        .is_some_and(|n| n.eq_ignore_ascii_case("cli.js"))
                });
                let column = column.unwrap_or(0);
                let args = template
                    .iter()
                    .map(|a| substitute(a, file.as_os_str(), line, column))
                    .collect();
                let program = PathBuf::from(program);
                #[cfg(windows)]
                let program = windows_program(program);
                (program, args, cli_js)
            }
            None => {
                let missing = |(why, advice)| format!("{why}: {advice}");
                let (code, mut args, _) = self.vscode().map_err(missing)?;
                let mut place = file.as_os_str().to_owned();
                place.push(format!(":{line}"));
                args.extend(goto(place));
                (code, args, false)
            }
        })
    }
}

/// What VS Code is asked with to show `place`, a file and a line.
fn goto(place: OsString) -> [OsString; 3] {
    ["-r".into(), "-g".into(), place]
}

/// Whether a command for inverse search can work, as far as that shows
/// before it is used; if not, what is wrong with it.
pub fn check_command(command: &str) -> Result<(), String> {
    let argv = split_command(OsStr::new(command), cfg!(windows));
    let Some((program, args)) = argv.split_first() else {
        return Err("The command is empty.".into());
    };
    let path = Path::new(program);
    if path.is_absolute() && !path.is_file() {
        let name = path.display();
        return Err(format!(
            "{name} was not found. A path with spaces needs quotes around it."
        ));
    }
    // `%%f` is a percent sign and an f.
    let file = OsStr::new("\u{1}");
    let named = |a: &OsString| to_units(&substitute(a, file, 0, 0)).contains(&1);
    if !args.iter().any(named) {
        return Err("The command has no %f, which stands for the source file.".into());
    }
    Ok(())
}

/// The folder the editor starts in: the user's, or for a texpeek run as
/// administrator on Windows, the system folder, which only administrators
/// change.
fn neutral_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let (home, fallback) = (
        (!crate::platform::elevated())
            .then(|| std::env::var_os("USERPROFILE"))
            .flatten(),
        system_dir(),
    );
    #[cfg(not(windows))]
    let (home, fallback) = (std::env::var_os("HOME"), Some(PathBuf::from("/")));
    home.map(PathBuf::from)
        .filter(|d| d.is_absolute() && d.is_dir())
        .or(fallback)
}

/// Windows' system folder.
#[cfg(windows)]
fn system_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = vec![0u16; 1024];
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    (len > 0 && len < buf.len()).then(|| PathBuf::from(OsString::from_wide(&buf[..len])))
}

/// Waits for the editor to end, and says how it failed if it ended in error
/// soon after it started.
fn watch(mut child: Child, name: &str) -> Option<String> {
    let started = Instant::now();
    let mut pause = Duration::from_millis(10);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return None,
            Ok(Some(status)) => return Some(format!("{name} failed ({status})")),
            Ok(None) if started.elapsed() < QUICK_EXIT => {
                std::thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(200));
            }
            // Still running: the file was shown. Collect the exit status
            // when it ends, or it lingers as a zombie on Unix.
            Ok(None) => {
                let _ = child.wait();
                return None;
            }
            Err(_) => return None,
        }
    }
}

#[cfg(windows)]
fn prepare_windows(cmd: &mut Command, program: &Path) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    // A batch file runs in a console: keep it out of sight. texpeek has no
    // console to share, but its standard handles are NUL, so a console
    // editor (vim) would get a window it cannot be used in: such an editor
    // is started through a terminal, as `wt vim +%l %f` does.
    let batch = program
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if batch {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    // The user just double-clicked here, so this process may bring a window
    // to the front: let the editor do so.
    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
    }
}

/// Refuses source paths that are not worth opening or that an editor might
/// take for something else than a file to show.
fn check_source(file: &Path) -> Result<(), String> {
    let shown = file.display();
    if !file.is_absolute() {
        return Err(format!("the source path {shown} is not a full path"));
    }
    // As SumatraPDF does: characters that no real file name has but that
    // could break a command line.
    let text = file.as_os_str().to_string_lossy();
    if text.chars().any(|c| c.is_control() || "\"<>|".contains(c)) {
        return Err(format!(
            "the source path {shown} has characters texpeek does not pass on"
        ));
    }
    // VS Code opens a workspace file as a workspace, with its settings.
    if file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("code-workspace"))
    {
        return Err(format!("{shown} is a workspace, not a source file"));
    }
    if !file.is_file() {
        return Err(format!("the source file {shown} was not found"));
    }
    Ok(())
}

/// The arguments of a command line: Windows' rules (those of the Microsoft
/// C runtime since 2008, as Rust and most programs read their own command
/// line) or a shell's quoting (without its expansions).
fn split_command(command: &OsStr, windows: bool) -> Vec<OsString> {
    let units = to_units(command);
    let quote = Unit::from(b'"');
    let single = Unit::from(b'\'');
    let backslash = Unit::from(b'\\');
    let is_space = |u: Unit| u == Unit::from(b' ') || u == Unit::from(b'\t');
    let mut args = Vec::new();
    let mut cur: Vec<Unit> = Vec::new();
    let mut in_arg = false;
    let mut i = 0;
    if windows {
        let mut in_quotes = false;
        while i < units.len() {
            let u = units[i];
            if u == backslash {
                let n = units[i..].iter().take_while(|&&c| c == backslash).count();
                i += n;
                in_arg = true;
                if units.get(i) == Some(&quote) {
                    cur.extend(std::iter::repeat_n(backslash, n / 2));
                    if n % 2 == 1 {
                        cur.push(quote);
                        i += 1;
                    }
                } else {
                    cur.extend(std::iter::repeat_n(backslash, n));
                }
                continue;
            }
            if u == quote {
                // `""` inside quotes is a quote.
                if in_quotes && units.get(i + 1) == Some(&quote) {
                    cur.push(quote);
                    i += 2;
                    continue;
                }
                in_quotes = !in_quotes;
                in_arg = true;
            } else if is_space(u) && !in_quotes {
                if in_arg {
                    args.push(from_units(std::mem::take(&mut cur)));
                    in_arg = false;
                }
            } else {
                cur.push(u);
                in_arg = true;
            }
            i += 1;
        }
    } else {
        while i < units.len() {
            let u = units[i];
            if u == single {
                in_arg = true;
                i += 1;
                while i < units.len() && units[i] != single {
                    cur.push(units[i]);
                    i += 1;
                }
            } else if u == quote {
                in_arg = true;
                i += 1;
                while i < units.len() && units[i] != quote {
                    let escaped = [quote, backslash, Unit::from(b'$'), Unit::from(b'`')];
                    if units[i] == backslash
                        && units.get(i + 1).is_some_and(|n| escaped.contains(n))
                    {
                        i += 1;
                    }
                    cur.push(units[i]);
                    i += 1;
                }
            } else if u == backslash {
                in_arg = true;
                if let Some(&next) = units.get(i + 1) {
                    cur.push(next);
                    i += 1;
                }
            } else if is_space(u) {
                if in_arg {
                    args.push(from_units(std::mem::take(&mut cur)));
                    in_arg = false;
                }
            } else {
                cur.push(u);
                in_arg = true;
            }
            i += 1;
        }
    }
    if in_arg {
        args.push(from_units(cur));
    }
    args
}

/// The command line that [`split_command`] takes apart into `argv`.
fn write_command(argv: &[OsString], windows: bool) -> OsString {
    let quote = Unit::from(b'"');
    let backslash = Unit::from(b'\\');
    let mut line: Vec<Unit> = Vec::new();
    for arg in argv {
        if !line.is_empty() {
            line.push(Unit::from(b' '));
        }
        let units = to_units(arg);
        let special: &[u8] = if windows { b" \t\"" } else { b" \t\n\"'\\$`" };
        // The place to show in quotes too, as in all examples.
        let plain = |u: &Unit| !special.iter().any(|&s| Unit::from(s) == *u);
        let is_place = units.contains(&Unit::from(b'%'));
        if !units.is_empty() && !is_place && units.iter().all(plain) {
            line.extend(units);
            continue;
        }
        line.push(quote);
        // On Windows, backslashes count only in front of a quote.
        let mut before = 0;
        for u in units {
            let escaped = match windows {
                true => u == quote,
                false => b"\"\\$`".iter().any(|&s| Unit::from(s) == u),
            };
            if escaped {
                line.extend(std::iter::repeat_n(backslash, before + 1));
            }
            before = if windows && u == backslash {
                before + 1
            } else {
                0
            };
            line.push(u);
        }
        line.extend(std::iter::repeat_n(backslash, before));
        line.push(quote);
    }
    from_units(line)
}

/// `arg` with SumatraPDF's placeholders filled in.
fn substitute(arg: &OsStr, file: &OsStr, line: u32, column: u32) -> OsString {
    let units = to_units(arg);
    let percent = Unit::from(b'%');
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        if units[i] == percent
            && let Some(&next) = units.get(i + 1)
        {
            let insert: Option<Vec<Unit>> = if next == Unit::from(b'f') {
                Some(to_units(file))
            } else if next == Unit::from(b'l') {
                Some(to_units(OsStr::new(&line.to_string())))
            } else if next == Unit::from(b'c') {
                Some(to_units(OsStr::new(&column.to_string())))
            } else if next == percent {
                Some(vec![percent])
            } else {
                None
            };
            if let Some(insert) = insert {
                out.extend(insert);
                i += 2;
                continue;
            }
        }
        out.push(units[i]);
        i += 1;
    }
    from_units(out)
}

/// Text units of the system's strings: UTF-16 on Windows, bytes elsewhere.
#[cfg(windows)]
type Unit = u16;
#[cfg(not(windows))]
type Unit = u8;

#[cfg(windows)]
fn to_units(s: &OsStr) -> Vec<Unit> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().collect()
}

#[cfg(windows)]
fn from_units(u: Vec<Unit>) -> OsString {
    use std::os::windows::ffi::OsStringExt;
    OsString::from_wide(&u)
}

#[cfg(not(windows))]
fn to_units(s: &OsStr) -> Vec<Unit> {
    use std::os::unix::ffi::OsStrExt;
    s.as_bytes().to_vec()
}

#[cfg(not(windows))]
fn from_units(u: Vec<Unit>) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(u)
}

/// Whether `exe` is VS Code or an editor built from it: its folder has a
/// command line launcher that runs VS Code's `cli.js`.
fn is_vscode_like(exe: &Path) -> bool {
    let Some(dir) = exe.parent() else {
        return false;
    };
    // Cursor keeps its launchers inside its resources.
    [dir.join("bin"), dir.join("resources/app/bin")]
        .iter()
        .filter_map(|bin| std::fs::read_dir(bin).ok())
        .flat_map(|entries| entries.flatten().take(16))
        .filter(|e| {
            e.metadata()
                .is_ok_and(|m| m.is_file() && m.len() < 64 * 1024)
        })
        .any(|e| std::fs::read(e.path()).is_ok_and(|text| text.windows(6).any(|w| w == b"cli.js")))
}

/// The executable of the process that started this one, and those of its
/// arguments that VS Code needs again (see [`Editor::launch_args`]).
#[cfg(target_os = "linux")]
fn parent() -> Option<(PathBuf, Vec<OsString>)> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    // If the parent is gone, this process belongs to init (or a subreaper)
    // now, not to a stranger with a reused id.
    let parent = std::os::unix::process::parent_id();
    let exe = std::fs::read_link(format!("/proc/{parent}/exe")).ok()?;
    // An upgrade replaced the file: the new one is where the old one was.
    let exe = match exe.as_os_str().as_bytes().strip_suffix(b" (deleted)") {
        Some(path) => PathBuf::from(OsString::from_vec(path.to_vec())),
        None => exe,
    };
    let cmdline = |pid: u32| std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let mut args = launch_args_of(&cmdline(parent), |p| p.is_dir());
    // VS Code's main process, above those it started, has them all. Their
    // executables are compared by what they are linked to, deleted or not.
    let linked = |pid: u32| std::fs::read_link(format!("/proc/{pid}/exe")).ok();
    let above = |pid: u32| -> Option<u32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // "pid (name) state parent ...", and the name can have anything.
        stat.rsplit_once(')')?
            .1
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()
    };
    let mut main = parent;
    for _ in 0..MOST_ABOVE {
        match above(main).filter(|&up| linked(up).is_some() && linked(up) == linked(parent)) {
            Some(up) => main = up,
            None => break,
        }
    }
    let given: Vec<OsString> = cmdline(main)
        .split(|&b| b == 0)
        .map(|a| OsString::from_vec(a.to_vec()))
        .collect();
    // It may say where its data is in a way of its own: what the process
    // below has is a full path.
    args.extend(
        own_switches(given)
            .into_iter()
            .filter(|a| !a.as_bytes().starts_with(b"--user-data-dir=")),
    );
    Some((exe, args))
}

/// How far above the process that started texpeek VS Code's main process is
/// looked for.
#[cfg(any(windows, target_os = "linux"))]
const MOST_ABOVE: usize = 8;

/// Of the arguments of VS Code's main process, those that make another start
/// of it the same VS Code: the folders of its data and of its extensions,
/// and its language. Folders that are not full paths are left out: what
/// they are relative to is not known here.
#[cfg(any(windows, target_os = "linux", test))]
fn own_switches(args: Vec<OsString>) -> Vec<OsString> {
    const SWITCHES: &[(&str, bool)] = &[
        ("--user-data-dir", true),
        ("--extensions-dir", true),
        ("--locale", false),
    ];
    let mut found: Vec<Option<OsString>> = vec![None; SWITCHES.len()];
    let mut args = args.into_iter().skip(1).peekable();
    while let Some(arg) = args.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text == "--" {
            break;
        }
        for ((name, folder), found) in SWITCHES.iter().zip(&mut found) {
            let value = match text.strip_prefix(name) {
                Some("") => args.next_if(|v| !v.to_string_lossy().starts_with('-')),
                Some(rest) => rest.strip_prefix('=').map(OsString::from),
                None => None,
            };
            if let Some(value) = value
                && !value.is_empty()
                && (!folder || Path::new(&value).is_absolute())
            {
                let mut switch = OsString::from(format!("{name}="));
                switch.push(value);
                *found = Some(switch);
            }
        }
    }
    found.into_iter().flatten().collect()
}

/// Of the command line of VS Code's process that started texpeek (as in
/// `/proc/PID/cmdline`), the switches it was started with that matter here:
/// its processes have those of the main process. `is_dir` tells folders,
/// which VS Code's data folder is, once it runs.
#[cfg(any(target_os = "linux", test))]
fn launch_args_of(cmdline: &[u8], is_dir: impl Fn(&Path) -> bool) -> Vec<OsString> {
    let to_os = |a: &[u8]| OsString::from(String::from_utf8_lossy(a).into_owned());
    let parts: Vec<&[u8]> = cmdline
        .split(|&b| b == 0)
        .filter(|a| !a.is_empty())
        .collect();
    if let [title] = parts[..]
        && title.contains(&b' ')
    {
        // Chromium writes the command line over its arguments, as one text
        // with spaces between them (VS Code's extension host does).
        let mut args = Vec::new();
        let switch = |name: &[u8]| {
            title
                .windows(name.len())
                .position(|w| w == name)
                .map(|at| &title[at + 1..])
        };
        if let Some(rest) = switch(b" --no-sandbox")
            && rest.get(b"--no-sandbox".len()).is_none_or(|&b| b == b' ')
        {
            args.push("--no-sandbox".into());
        }
        if let Some(rest) = switch(b" --user-data-dir=") {
            // The folder can have spaces, even " --": up to the switch
            // after which what comes before is a folder, else the first.
            let value = b"--user-data-dir=".len();
            let ends: Vec<usize> = (value..rest.len())
                .filter(|&i| rest[i..].starts_with(b" --"))
                .chain([rest.len()])
                .collect();
            let folder =
                |end: usize| is_dir(Path::new(&*String::from_utf8_lossy(&rest[value..end])));
            let end = ends
                .iter()
                .rev()
                .copied()
                .find(|&e| folder(e))
                .unwrap_or(ends[0]);
            args.push(to_os(&rest[..end]));
        }
        return args;
    }
    parts
        .iter()
        .skip(1)
        .filter(|a| **a == b"--no-sandbox" || a.starts_with(b"--user-data-dir="))
        .map(|a| to_os(a))
        .collect()
}

#[cfg(windows)]
fn parent() -> Option<(PathBuf, Vec<OsString>)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};
    let parents = parents()?;
    let (me, my_id) = unsafe { (GetCurrentProcess(), GetCurrentProcessId()) };
    let mut id = *parents.get(&my_id)?;
    let mut process = ancestor(id, me)?;
    let exe = exe_of(process.as_raw_handle())?;
    // VS Code's main process, above those it started, has the arguments it
    // was given.
    for _ in 0..MOST_ABOVE {
        let Some(&up) = parents.get(&id) else {
            break;
        };
        match ancestor(up, process.as_raw_handle()) {
            Some(p) if exe_of(p.as_raw_handle()).as_ref() == Some(&exe) => (id, process) = (up, p),
            _ => break,
        }
    }
    let args = command_line_of(process.as_raw_handle())
        .map(|line| own_switches(split_command(&line, true)))
        .unwrap_or_default();
    Some((exe, args))
}

/// The process that started each process there is.
#[cfg(windows)]
fn parents() -> Option<std::collections::HashMap<u32, u32>> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let mut parents = std::collections::HashMap::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    Some(parents)
}

/// Opens the process with this id, said to have started `child`, if it has.
#[cfg(windows)]
fn ancestor(
    id: u32,
    child: windows_sys::Win32::Foundation::HANDLE,
) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if process.is_null() {
            return None;
        }
        let owned = OwnedHandle::from_raw_handle(process);
        let started = |h| {
            let mut times: [FILETIME; 4] = std::mem::zeroed();
            let [created, exited, kernel, user] = &mut times;
            (GetProcessTimes(h, created, exited, kernel, user) != 0).then(|| {
                (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime)
            })
        };
        // The parent may have exited and its id gone to a newer process.
        let still_parent = matches!(
            (started(process), started(child)),
            (Some(p), Some(c)) if p <= c
        );
        // Run as administrator, only an editor that runs so too: one that
        // does not is the user's programs' to start and choose.
        let level = crate::platform::integrity_of;
        let trusted = !crate::platform::elevated()
            || matches!(
                (level(process), level(GetCurrentProcess())),
                (Some(p), Some(me)) if p >= me
            );
        (still_parent && trusted).then_some(owned)
    }
}

/// The executable of a process.
#[cfg(windows)]
fn exe_of(process: windows_sys::Win32::Foundation::HANDLE) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Threading::{PROCESS_NAME_WIN32, QueryFullProcessImageNameW};
    let mut buf = vec![0u16; 32 * 1024];
    let mut len = buf.len() as u32;
    let found = unsafe {
        QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0
    };
    found.then(|| PathBuf::from(OsString::from_wide(&buf[..len as usize])))
}

/// The command line a process was started with (since Windows 8.1).
#[cfg(windows)]
fn command_line_of(process: windows_sys::Win32::Foundation::HANDLE) -> Option<OsString> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Wdk::System::Threading::{
        NtQueryInformationProcess, ProcessCommandLineInformation,
    };
    use windows_sys::Win32::Foundation::UNICODE_STRING;
    // The text comes after the UNICODE_STRING that points to it, and has at
    // most 64 KB. The numbers are u64 for the alignment.
    let mut buf = vec![0u64; 9 * 1024];
    let mut len = 0;
    unsafe {
        let status = NtQueryInformationProcess(
            process,
            ProcessCommandLineInformation,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf[..]) as u32,
            &mut len,
        );
        if status < 0 {
            return None;
        }
        let text = &*buf.as_ptr().cast::<UNICODE_STRING>();
        if text.Buffer.is_null() {
            return None;
        }
        let units = std::slice::from_raw_parts(text.Buffer, usize::from(text.Length) / 2);
        Some(OsString::from_wide(units))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn parent() -> Option<(PathBuf, Vec<OsString>)> {
    None
}

/// Where the VS Code installers put it, Stable first.
#[cfg(windows)]
fn find_vscode() -> Option<PathBuf> {
    // (App Paths key, folder, executable, launcher)
    const PRODUCTS: &[(&str, &str, &str, &str)] = &[
        ("code.exe", "Microsoft VS Code", "Code.exe", "code.cmd"),
        (
            "code-insiders.exe",
            "Microsoft VS Code Insiders",
            "Code - Insiders.exe",
            "code-insiders.cmd",
        ),
        ("codium.exe", "VSCodium", "VSCodium.exe", "codium.cmd"),
    ];
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    // The user installer's folder, then the system installer's.
    let folders: Vec<PathBuf> = [
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs")),
        std::env::var_os("ProgramFiles").map(PathBuf::from),
    ]
    .into_iter()
    .flatten()
    .collect();
    for &(key, folder, exe, launcher) in PRODUCTS {
        let found = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
            .into_iter()
            .filter_map(|root| app_path(root, key))
            .chain(folders.iter().map(|d| d.join(folder).join(exe)))
            // Only if needed: it reads the folders on the PATH.
            .chain(std::iter::once_with(|| exe_of_launcher(launcher)).flatten())
            .find(|p| p.is_file());
        if found.is_some() {
            return found;
        }
    }
    None
}

/// The default value of an `App Paths` key, which VS Code's installer sets
/// to its executable.
#[cfg(windows)]
fn app_path(root: windows_sys::Win32::System::Registry::HKEY, name: &str) -> Option<PathBuf> {
    let key = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{name}");
    let text = registry_text(root, &key, None)?;
    let path = PathBuf::from(text.trim_matches('"'));
    path.is_absolute().then_some(path)
}

/// A text value in the registry: `value` of `key`, or its default value.
#[cfg(windows)]
fn registry_text(
    root: windows_sys::Win32::System::Registry::HKEY,
    key: &str,
    value: Option<&str>,
) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let key = wide(key);
    let value = value.map(wide);
    let mut buf = vec![0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            value.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let len = (size as usize / 2).min(buf.len());
    let text = &buf[..len];
    let text = text.split(|&u| u == 0).next().unwrap_or(text);
    Some(String::from_utf16_lossy(text))
}

/// The executable that a launcher such as `code.cmd` on the PATH starts.
#[cfg(windows)]
fn exe_of_launcher(launcher: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| exe_started_by(&dir.join(launcher)))
}

/// The executable a VS Code launcher such as `code.cmd` starts: its line
/// `"%~dp0..\Code.exe" ...` names it, in the folder above the launcher's.
#[cfg(any(windows, test))]
fn exe_started_by(launcher: &Path) -> Option<PathBuf> {
    let small = std::fs::metadata(launcher).is_ok_and(|m| m.is_file() && m.len() < 64 * 1024);
    if !small {
        return None;
    }
    let text = std::fs::read(launcher).ok()?;
    let text = String::from_utf8_lossy(&text);
    for part in text.split('"') {
        let Some(rest) = part.strip_prefix(r"%~dp0..\") else {
            continue;
        };
        let is_exe = Path::new(rest)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
        if is_exe && !rest.contains(['%', '\\', '/']) {
            return launcher.parent()?.parent().map(|d| d.join(rest));
        }
    }
    None
}

/// Where Windows' shell finds a program named without a folder: the first
/// file `name` + one of `extensions` (`""` for `name` itself) in a folder
/// of `path`. Not in the current folder, which cmd.exe searches first.
#[cfg(any(windows, test))]
fn find_on_path(name: &OsStr, path: &OsStr, extensions: &[&str]) -> Option<PathBuf> {
    std::env::split_paths(path).find_map(|dir| {
        extensions.iter().find_map(|ext| {
            let mut file = name.to_owned();
            file.push(ext);
            let candidate = dir.join(file);
            candidate.is_file().then_some(candidate)
        })
    })
}

/// The program of an `--inverse-search` command as Windows' shell finds it,
/// where Rust looks for `NAME.exe` only: `code` is VS Code's `code.cmd`. A
/// VS Code launcher gives way to the executable it starts, which takes the
/// same arguments, without a console window or cmd.exe reading `&` and `%`
/// in file names.
#[cfg(windows)]
fn windows_program(program: PathBuf) -> PathBuf {
    let bare = program.parent().is_some_and(|p| p.as_os_str().is_empty());
    let program = match std::env::var_os("PATH").filter(|_| bare) {
        Some(path) => {
            let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
            let extensions: Vec<&str> = match program.extension() {
                Some(_) => vec![""],
                None => pathext.split(';').filter(|e| e.starts_with('.')).collect(),
            };
            find_on_path(program.as_os_str(), &path, &extensions).unwrap_or(program)
        }
        None => program,
    };
    let is_cmd = program
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd"));
    match is_cmd.then(|| exe_started_by(&program)).flatten() {
        Some(exe) if exe.is_file() && is_vscode_like(&exe) => exe,
        _ => program,
    }
}

/// VS Code's launcher on the PATH, or where the macOS app keeps it.
#[cfg(not(windows))]
fn find_vscode() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for name in ["code", "code-insiders", "codium"] {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let mac = Path::new("/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code");
    mac.is_file().then(|| mac.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_that_cannot_work_are_told() {
        let here = std::env::current_exe().unwrap();
        let here = here.display();
        assert_eq!(check_command(&format!("\"{here}\" -g \"%f:%l\"")), Ok(()));
        assert_eq!(check_command("code -r -g %f:%l:%c"), Ok(()));
        let wrong = |command: &str| check_command(command).unwrap_err();
        assert!(wrong("  ").contains("empty"));
        assert!(wrong("code -g").contains("%f"));
        assert!(wrong("code -g %%f").contains("%f"));
        assert!(wrong("%f").contains("%f"));
        let gone = if cfg!(windows) {
            r"C:\No Such Folder\Code.exe -g %f"
        } else {
            "/no such folder/code -g %f"
        };
        assert!(wrong(gone).contains("quotes"));
    }

    fn split(s: &str, windows: bool) -> Vec<String> {
        split_command(OsStr::new(s), windows)
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect()
    }

    #[test]
    fn command_lines_are_split_as_their_system_does() {
        // SumatraPDF's example for VS Code.
        assert_eq!(
            split(
                r#""C:\Program Files\Microsoft VS Code\Code.exe" -r -g "%f:%l""#,
                true
            ),
            [
                r"C:\Program Files\Microsoft VS Code\Code.exe",
                "-r",
                "-g",
                "%f:%l"
            ]
        );
        // Backslashes are literal unless they come before a quote.
        assert_eq!(
            split(r#"a\\b "c d\\" e\"f """#, true),
            [r"a\\b", r"c d\", r#"e"f"#, ""]
        );
        assert_eq!(split(r#""say ""hi""" x"#, true), [r#"say "hi""#, "x"]);
        assert_eq!(split("  ", true), Vec::<String>::new());
        // A shell's quoting.
        assert_eq!(
            split(r#"code -r -g "%f:%l""#, false),
            ["code", "-r", "-g", "%f:%l"]
        );
        assert_eq!(
            split(r#"'/opt/my editor/ed' --line=%l "a \"b\" \x" c\ d"#, false),
            ["/opt/my editor/ed", "--line=%l", r#"a "b" \x"#, "c d"]
        );
        assert_eq!(split("emacsclient +%l:%c %f", false).len(), 3);
    }

    #[test]
    fn command_lines_are_written_as_they_are_split() {
        let vscode = [
            r"C:\Users\Zhang San\AppData\Local\Programs\Microsoft VS Code\Code.exe",
            "-r",
            "-g",
            "%f:%l",
        ];
        let written = |argv: &[&str], windows| {
            let argv: Vec<OsString> = argv.iter().map(OsString::from).collect();
            write_command(&argv, windows).into_string().unwrap()
        };
        assert_eq!(
            written(&vscode, true),
            r#""C:\Users\Zhang San\AppData\Local\Programs\Microsoft VS Code\Code.exe" -r -g "%f:%l""#
        );
        assert_eq!(
            written(&["/usr/bin/code", "-r", "-g", "%f:%l"], false),
            r#"/usr/bin/code -r -g "%f:%l""#
        );
        let odd = [
            "a",
            "",
            " ",
            "a b",
            r"a\b",
            r"a b\",
            r"a b\\",
            r#"a"b"#,
            r#"a\"b"#,
            r#"a \\"" b"#,
            "it's $HOME `x`",
            "%%f",
            "论文 一",
            "\t",
        ];
        for windows in [true, false] {
            assert_eq!(split(&written(&odd, windows), windows), odd);
            assert_eq!(split(&written(&vscode, windows), windows), vscode);
        }
    }

    /// What is shown as the command in use does the same when it is set.
    #[test]
    fn the_command_in_use_is_the_one_that_runs() {
        let dir = std::env::temp_dir().join(format!("texpeek-in use-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("Code 100%.exe");
        std::fs::write(&exe, "").unwrap();
        let opened = Editor {
            launched_by: Some(exe.clone()),
            launch_args: vec!["--user-data-dir=/my %f data".into(), "--locale=en".into()],
            ..Editor::default()
        };
        let shown = opened.in_use().unwrap();
        assert_eq!(shown.origin, Origin::Opener);
        assert!(shown.command.contains("%f:%l"), "{}", shown.command);
        assert_eq!(check_command(&shown.command), Ok(()));
        let set = Editor {
            command: Some(shown.command.into()),
            ..Editor::default()
        };
        let file = dir.join("my thesis.tex");
        let runs = |e: &Editor| e.program(&file, 12, None);
        assert_eq!(runs(&set), runs(&opened));
        let (program, args, _) = runs(&opened).unwrap();
        assert_eq!(program, exe);
        assert_eq!(args[0], "--user-data-dir=/my %f data");
        // One that is given is shown as it is, and comes first.
        let given = Editor {
            command: Some("vim  +%l %f".into()),
            ..opened
        };
        let shown = given.in_use().unwrap();
        assert_eq!(shown.command, "vim  +%l %f");
        assert_eq!(shown.origin, Origin::CommandLine);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn placeholders_are_filled_in() {
        let file = OsStr::new("/home/me/a 100%/main.tex");
        let s = |t: &str| {
            substitute(OsStr::new(t), file, 42, 0)
                .into_string()
                .unwrap()
        };
        assert_eq!(s("%f:%l"), "/home/me/a 100%/main.tex:42");
        assert_eq!(s("+%l:%c"), "+42:0");
        // Filled in once: a % in the file name is not read again.
        assert_eq!(s("%f%l"), "/home/me/a 100%/main.tex42");
        assert_eq!(s("100%% %x %"), "100% %x %");
    }

    #[test]
    fn only_real_source_files_are_opened() {
        let dir = std::env::temp_dir().join(format!("texpeek-editor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tex = dir.join("main.tex");
        std::fs::write(&tex, "x").unwrap();
        let workspace = dir.join("evil.code-workspace");
        std::fs::write(&workspace, "{}").unwrap();
        assert!(check_source(&tex).is_ok());
        assert!(check_source(Path::new("main.tex")).is_err());
        assert!(check_source(&dir).is_err());
        assert!(check_source(&dir.join("missing.tex")).is_err());
        assert!(check_source(&workspace).is_err());
        assert!(check_source(&dir.join("a\nb.tex")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vscode_is_known_by_its_launcher() {
        let root = std::env::temp_dir().join(format!("texpeek-vscode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let code = root.join("VS Code");
        std::fs::create_dir_all(code.join("bin")).unwrap();
        std::fs::write(
            code.join("bin/code.cmd"),
            "@echo off\r\nset ELECTRON_RUN_AS_NODE=1\r\n\"%~dp0..\\Code.exe\" \"%~dp0..\\0123456789\\resources\\app\\out\\cli.js\" %*\r\n",
        )
        .unwrap();
        let other = root.join("Other");
        std::fs::create_dir_all(other.join("bin")).unwrap();
        std::fs::write(other.join("bin/other.cmd"), "@echo off\r\n").unwrap();
        assert!(is_vscode_like(&code.join("Code.exe")));
        assert!(!is_vscode_like(&other.join("Other.exe")));
        assert!(!is_vscode_like(&root.join("nowhere/x.exe")));
        // The executable the launcher starts.
        assert_eq!(
            exe_started_by(&code.join("bin/code.cmd")),
            Some(code.join("Code.exe"))
        );
        assert_eq!(exe_started_by(&other.join("bin/other.cmd")), None);
        assert_eq!(exe_started_by(&root.join("nowhere/code.cmd")), None);
        // Found as the shell finds it: folders in order, and in each the
        // extensions in order.
        std::fs::write(other.join("bin/code.bat"), "@echo off\r\n").unwrap();
        let path = std::env::join_paths([other.join("bin"), code.join("bin")]).unwrap();
        let find = |name: &str, ext: &[&str]| find_on_path(OsStr::new(name), &path, ext);
        let pathext = [".com", ".exe", ".bat", ".cmd"];
        assert_eq!(find("code", &pathext), Some(other.join("bin/code.bat")));
        assert_eq!(find("code", &[".cmd"]), Some(code.join("bin/code.cmd")));
        assert_eq!(find("code.cmd", &[""]), Some(code.join("bin/code.cmd")));
        assert_eq!(find("codium", &pathext), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn later_texpeeks_update_what_is_known() {
        let mut e = Editor {
            command: Some("ed %f".into()),
            launched_by: Some("/old/code".into()),
            launch_args: vec!["--no-sandbox".into()],
        };
        e.update(Editor {
            command: None,
            launched_by: Some("/opt/code/code".into()),
            launch_args: Vec::new(),
        });
        assert_eq!(e.command.as_deref(), Some(OsStr::new("ed %f")));
        assert_eq!(e.launched_by.as_deref(), Some(Path::new("/opt/code/code")));
        // The arguments go with the editor they were for.
        assert!(e.launch_args.is_empty());
        e.update(Editor {
            command: Some("vim +%l %f".into()),
            ..Editor::default()
        });
        assert_eq!(e.command.as_deref(), Some(OsStr::new("vim +%l %f")));
        assert_eq!(e.launched_by.as_deref(), Some(Path::new("/opt/code/code")));
    }

    /// The command is run with the file and line filled in, without the
    /// variable that would make VS Code run as Node.js, and not in the
    /// folder of the source.
    #[cfg(unix)]
    #[test]
    fn the_command_is_run() {
        let dir = std::env::temp_dir().join(format!("texpeek-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tex = dir.join("main file.tex");
        std::fs::write(&tex, "x").unwrap();
        let out = dir.join("out.txt");
        let script = dir.join("ed.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nprintf '%s|' \"$@\" \"${{ELECTRON_RUN_AS_NODE-unset}}\" \"$(pwd -P)\" > '{}.tmp'\nmv '{0}.tmp' '{0}'\n",
                out.display()
            ),
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let report = move |r| tx.send(r).unwrap();
        let wait = Duration::from_secs(5);
        let run = |template: &str, file: &Path| {
            let _ = std::fs::remove_file(&out);
            let editor = Editor {
                command: Some(format!("sh '{}' {template}", script.display()).into()),
                ..Editor::default()
            };
            editor
                .open(file.to_path_buf(), 7, Some(3), report.clone())
                .unwrap();
            assert_eq!(rx.recv_timeout(wait), Ok(Ok(())));
            let deadline = Instant::now() + wait;
            while !out.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            std::fs::read_to_string(&out).unwrap()
        };
        let home = std::fs::canonicalize(neutral_dir().unwrap()).unwrap();
        assert_eq!(
            run("--goto %f:%l:%c", &tex),
            format!("--goto|{}:7:3|unset|{}|", tex.display(), home.display())
        );
        // Nothing more: it ended well.
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        // VS Code's own script, run as code.cmd runs it.
        let js = dir.join("cli.js");
        std::fs::write(&js, "x").unwrap();
        assert_eq!(
            run(&format!("'{}' -g %f:%l", js.display()), &tex),
            format!(
                "{}|-g|{}:7|1|{}|",
                js.display(),
                tex.display(),
                home.display()
            )
        );
        // But not a source file of that name.
        assert_eq!(
            run("%f", &js),
            format!("{}|unset|{}|", js.display(), home.display())
        );

        let missing = Editor {
            command: Some("/nonexistent/editor %f".into()),
            ..Editor::default()
        };
        missing.open(tex.clone(), 1, None, report.clone()).unwrap();
        assert!(matches!(rx.recv_timeout(wait), Ok(Err(_))));

        // A script that is not there is not taken for a file to show.
        let mistyped = Editor {
            command: Some("sh /opt/cly.js -g %f".into()),
            ..Editor::default()
        };
        mistyped.open(tex.clone(), 1, None, report.clone()).unwrap();
        let Ok(Err(e)) = rx.recv_timeout(wait) else {
            panic!("the missing script was not reported");
        };
        assert!(e.starts_with("/opt/cly.js"), "{e}");

        // One that starts but fails at once is reported too.
        let failing = Editor {
            command: Some("sh -c 'exit 3' %f".into()),
            ..Editor::default()
        };
        failing.open(tex.clone(), 1, None, report).unwrap();
        assert_eq!(rx.recv_timeout(wait), Ok(Ok(())));
        let Ok(Err(e)) = rx.recv_timeout(wait) else {
            panic!("the failure was not reported");
        };
        assert!(e.starts_with("sh failed") && e.contains('3'), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_vs_code_of_its_own_is_started_the_same() {
        let (data, extensions) = if cfg!(windows) {
            (r"C:\My data", r"C:\ext")
        } else {
            ("/my data", "/ext")
        };
        let of = |args: &[&str]| -> Vec<String> {
            own_switches(args.iter().map(OsString::from).collect())
                .into_iter()
                .map(|a| a.into_string().unwrap())
                .collect()
        };
        let all = [
            format!("--user-data-dir={data}"),
            format!("--extensions-dir={extensions}"),
            "--locale=en".into(),
        ];
        // As `code` takes them: with `=`, or in the next argument.
        assert_eq!(of(&["code", &all[2], &all[0], &all[1], "."]), all);
        assert_eq!(
            of(&[
                "code",
                "--extensions-dir",
                extensions,
                "--locale",
                "en",
                "-n",
                "--user-data-dir",
                data
            ]),
            all
        );
        assert_eq!(of(&["code", "--locale=de", "--locale=en"]), all[2..]);
        assert!(of(&["code", "."]).is_empty());
        assert!(of(&["--locale=en"]).is_empty());
        assert!(of(&["code", "--", "--locale=en"]).is_empty());
        assert!(
            of(&[
                "code",
                "--locale",
                "--new-window",
                "--locales=x",
                "--locale="
            ])
            .is_empty()
        );
        // Relative to a folder that is not known.
        assert!(of(&["code", "--extensions-dir=ext", "--user-data-dir", "."]).is_empty());
    }

    /// What the extension host of a snap or AppImage VS Code was started
    /// with is passed on, and a deleted executable is found where it was.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_parent_is_known_with_its_switches() {
        let dir = std::env::temp_dir().join(format!("texpeek-parent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The parent is this test's child: a copy of the shell that deletes
        // itself, as an upgrade replaces a program, and runs the test binary
        // again, which looks at its parent and writes what it found.
        let sh = dir.join("sh");
        // Copied by another process: a file this one has written cannot be
        // run while a process that another test starts just then still has it
        // open.
        let copied = Command::new("cp").args(["-L", "/bin/sh"]).arg(&sh).status();
        assert!(copied.unwrap().success());
        let out = dir.join("found.txt");
        let me = std::env::current_exe().unwrap();
        let status = Command::new(&sh)
            .args([
                "-c",
                r#"rm -f "$1"; "$0" --exact editor::tests::report_parent >/dev/null; :"#,
            ])
            .arg(&me)
            .arg(&sh)
            .arg("--no-sandbox")
            .arg("--user-data-dir=/tmp/x y")
            .arg("--type=utility")
            .arg("--locale=en")
            .env("TEXPEEK_TEST_PARENT_OUT", &out)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!sh.exists());
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            format!(
                "{}|--no-sandbox|--user-data-dir=/tmp/x y|--locale=en|",
                sh.display()
            )
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// On Windows the arguments are read from the parent itself.
    #[cfg(windows)]
    #[test]
    fn the_parent_is_known_with_its_switches() {
        use std::os::windows::process::CommandExt;
        let out = std::env::temp_dir().join(format!("texpeek-parent-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let me = std::env::current_exe().unwrap();
        // The parent is this test's child: cmd.exe, which runs the test
        // binary again, and takes the rest for a remark.
        let status = Command::new("cmd.exe")
            .raw_arg("/d /c")
            .raw_arg(format!(r".\{}", me.file_name().unwrap().display()))
            .raw_arg("--exact editor::tests::report_parent")
            .raw_arg(r#"& rem "--user-data-dir=C:\x y" --extensions-dir C:\ext --locale=en"#)
            .current_dir(me.parent().unwrap())
            .env("TEXPEEK_TEST_PARENT_OUT", &out)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let found = std::fs::read_to_string(&out).unwrap();
        let (exe, args) = found.split_once('|').unwrap();
        assert!(exe.to_lowercase().ends_with(r"\cmd.exe"), "{found}");
        assert_eq!(
            args,
            r"--user-data-dir=C:\x y|--extensions-dir=C:\ext|--locale=en|"
        );
        let _ = std::fs::remove_file(&out);
    }

    #[test]
    fn the_switches_of_vs_code_are_found_in_its_command_line() {
        let folders = ["/tmp/ud with space", "/a b", "/home/me/ud a --b"];
        let args = |cmdline: &[u8]| -> Vec<String> {
            launch_args_of(cmdline, |p| folders.iter().any(|f| Path::new(f) == p))
                .into_iter()
                .map(|a| a.into_string().unwrap())
                .collect()
        };
        // As the kernel keeps it.
        assert_eq!(
            args(b"/opt/code/code\0--type=utility\0--no-sandbox\0--user-data-dir=/tmp/u d\0--no-sandbox-x\0"),
            ["--no-sandbox", "--user-data-dir=/tmp/u d"]
        );
        assert!(args(b"/opt/code/code\0--no-sandboxes\0x --no-sandbox\0").is_empty());
        // As Electron's extension host writes it over its arguments, from
        // an Electron app started as root with a folder with a space.
        let title = b"/opt/electron/electron --type=utility --utility-sub-type=node.mojom.NodeService --lang=en-US --service-sandbox-type=none --no-sandbox --enable-crash-reporter=dbfb2398-5058-41c2-a47e-48c41450655a,no_channel --user-data-dir=/tmp/ud with space --shared-files=v8_context_snapshot_data:100 --field-trial-handle=3,i,2625300550128625251,6417204643968578194,262144 --disable-features=SpareRendererForSitePerProcess --variations-seed-version\0";
        assert_eq!(
            args(title),
            ["--no-sandbox", "--user-data-dir=/tmp/ud with space"]
        );
        assert_eq!(
            args(b"/opt/My Code/code --type=utility --user-data-dir=/a b --no-sandbox\0\0\0"),
            ["--no-sandbox", "--user-data-dir=/a b"]
        );
        assert!(
            args(b"/opt/code/code --type=utility --no-sandboxes --x-user-data-dir=/a\0").is_empty()
        );
        assert!(args(b"").is_empty());
        // A folder with " --" in its name, which exists.
        assert_eq!(
            args(b"/opt/code/code --user-data-dir=/home/me/ud a --b --shared-files=x --lang=en\0"),
            ["--user-data-dir=/home/me/ud a --b"]
        );
        // Not yet: up to the first switch.
        assert_eq!(
            args(b"/opt/code/code --user-data-dir=/new --x --shared-files=x\0"),
            ["--user-data-dir=/new"]
        );
    }

    /// Half of the test of the parent: run by it, not on its own.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn report_parent() {
        let Some(out) = std::env::var_os("TEXPEEK_TEST_PARENT_OUT") else {
            return;
        };
        let (exe, args) = parent().unwrap();
        let mut text = format!("{}|", exe.display());
        for a in args {
            text.push_str(&format!("{}|", a.to_string_lossy()));
        }
        std::fs::write(out, text).unwrap();
    }
}
