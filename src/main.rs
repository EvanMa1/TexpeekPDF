// texpeek: a lightweight PDF viewer for LaTeX previews.
// Copyright (C) 2026 EvanMa1 and texpeek contributors
//
// This program is free software: you can redistribute it and/or modify it
// under the terms of the GNU Affero General Public License as published by the
// Free Software Foundation, either version 3 of the License, or (at your
// option) any later version. See the LICENSE file.

// Release builds on Windows are GUI programs: no console window pops up when
// an editor launches the viewer.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod cache;
mod chrome;
mod editor;
mod find;
mod fonts;
#[cfg(windows)]
mod frame;
mod home;
mod instance;
mod layout;
mod mention;
mod names;
mod outline;
mod output;
mod paper;
mod platform;
mod recent;
mod refer;
mod render;
mod state;
mod strip;
mod synctex;
mod tab;
mod text;
mod tiles;
mod top;
mod watch;
mod wheel;

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Instant;

use editor::Editor;
use instance::{Claim, Message, Request};
use platform::full_path;

const USAGE: &str = "\
texpeek - a lightweight PDF viewer for LaTeX previews

Usage:
  texpeek [OPTIONS] [FILE.pdf...]

Options:
  --forward-search TEX LINE   Show where line LINE of TEX is in FILE.pdf
                              (SyncTeX: compile with -synctex=1)
  --inverse-search COMMAND    The editor to open when a place in the PDF is
                              double-clicked: %f is the file, %l the line,
                              %c the column. By default the VS Code that
                              started texpeek, or else the one installed
  --new-window                Open a window of its own instead of handing
                              the file to the texpeek already running
  -h, --help                  Show this help
  -V, --version               Show the version

A running texpeek takes over what later ones are asked to do, so an editor
can run `texpeek FILE.pdf --forward-search TEX LINE` for every jump.
SumatraPDF's -forward-search, -inverse-search and -reuse-instance options
are accepted too.
";

/// The options a texpeek that starts itself again gives the new process.
const RESTARTED: &str = "--restarted";
const LAUNCHED_BY: &str = "--launched-by";
const LAUNCH_ARG: &str = "--launch-arg";

#[derive(Clone, Debug, Default, PartialEq)]
struct RunArgs {
    /// The first is shown, the others are in tabs behind it.
    files: Vec<PathBuf>,
    /// Source file and 1-based line for a forward search.
    forward: Option<(PathBuf, u32)>,
    /// The editor command for inverse search.
    inverse: Option<OsString>,
    new_window: bool,
    /// Set by a texpeek that started this one again (see `main`), so that
    /// this one does not: it gives the editor that started the first one and
    /// its arguments, which this one cannot find out for itself.
    restarted: bool,
    launched_by: Option<PathBuf>,
    launch_args: Vec<OsString>,
}

#[derive(Debug, PartialEq)]
enum Cli {
    Run(RunArgs),
    Help,
    Version,
    Error(String),
}

fn parse_args(args: impl IntoIterator<Item = OsString>) -> Cli {
    let mut run = RunArgs::default();
    let mut args = args.into_iter();
    let mut only_files = false;
    while let Some(arg) = args.next() {
        let s = arg.to_string_lossy();
        if only_files || !s.starts_with('-') || s.len() == 1 {
            run.files.push(PathBuf::from(arg));
            continue;
        }
        match s.as_ref() {
            "-h" | "--help" => return Cli::Help,
            "-V" | "--version" => return Cli::Version,
            "--" => only_files = true,
            "--new-window" => run.new_window = true,
            // SumatraPDF's: texpeek always reuses its window.
            "-reuse-instance" | "--reuse-instance" => {}
            "--forward-search" | "-forward-search" => {
                let (Some(tex), Some(line)) = (args.next(), args.next()) else {
                    return Cli::Error(format!("{s} needs a source file and a line number"));
                };
                let line = match line.to_string_lossy().trim().parse::<u32>() {
                    Ok(n) => n.max(1),
                    Err(_) => {
                        return Cli::Error(format!(
                            "{s}: {} is not a line number",
                            line.to_string_lossy()
                        ));
                    }
                };
                run.forward = Some((PathBuf::from(tex), line));
            }
            "--inverse-search" | "-inverse-search" => {
                let Some(command) = args.next() else {
                    return Cli::Error(format!("{s} needs a command"));
                };
                run.inverse = Some(command).filter(|c| !c.is_empty());
            }
            // Only for texpeek itself: not in the help.
            RESTARTED => run.restarted = true,
            LAUNCHED_BY => {
                let Some(exe) = args.next() else {
                    return Cli::Error(format!("{s} needs a program"));
                };
                run.launched_by = Some(PathBuf::from(exe)).filter(|p| p.is_absolute());
            }
            LAUNCH_ARG => {
                let Some(arg) = args.next() else {
                    return Cli::Error(format!("{s} needs an argument"));
                };
                run.launch_args.push(arg);
            }
            _ => return Cli::Error(format!("unknown option: {s}")),
        }
    }
    if run.forward.is_some() && run.files.len() != 1 {
        return Cli::Error("--forward-search needs one PDF file too".into());
    }
    Cli::Run(run)
}

/// What the command line asks for, with paths made absolute: the working
/// directory may be another process's by the time they are used.
fn message_for(run: &RunArgs) -> Message {
    match (run.files.first(), &run.forward) {
        (Some(pdf), Some((tex, line))) => Message::Forward {
            pdf: full_path(pdf),
            tex: full_path(tex),
            line: *line,
        },
        (Some(pdf), None) => Message::Open {
            pdf: full_path(pdf),
        },
        (None, _) => Message::Activate,
    }
}

/// Starts texpeek again with the same arguments, out of the reach of what
/// started this process (see [`platform::killed_with_launcher`]), telling
/// the new process the editor that started this one.
fn restart(request: &Request) -> Result<(), String> {
    let args = restart_args(&request.editor, std::env::args_os().skip(1));
    platform::start_again(args)
}

/// The arguments of [`restart`]: before the given ones, which can end in
/// file names after `--`.
fn restart_args(editor: &Editor, args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let mut all: Vec<OsString> = vec![RESTARTED.into()];
    if let Some(exe) = &editor.launched_by {
        all.extend([LAUNCHED_BY.into(), exe.as_os_str().to_owned()]);
        for arg in &editor.launch_args {
            all.extend([LAUNCH_ARG.into(), arg.clone()]);
        }
    }
    all.extend(args);
    all
}

/// The icon of the window. On Windows it is a resource of the program, in all
/// sizes (see `frame`): with this empty one, eframe sets none.
fn icon() -> egui::IconData {
    if cfg!(windows) {
        return egui::IconData::default();
    }
    let png = include_bytes!("../assets/texpeek.png");
    eframe::icon_data::from_png_bytes(png).unwrap_or_default()
}

fn main() {
    let run = match parse_args(std::env::args_os().skip(1)) {
        Cli::Run(run) => run,
        Cli::Help => {
            output::info(USAGE);
            return;
        }
        Cli::Version => {
            output::info(&format!("texpeek {}\n", env!("CARGO_PKG_VERSION")));
            return;
        }
        Cli::Error(msg) => {
            output::error(&format!("texpeek: {msg}\n\n{USAGE}"));
            std::process::exit(2);
        }
    };
    let more: Vec<PathBuf> = run.files.iter().skip(1).map(|p| full_path(p)).collect();
    let request = Request {
        message: message_for(&run),
        editor: Editor::of_this_process(
            run.inverse.clone(),
            run.launched_by.clone(),
            run.launch_args.clone(),
        ),
    };
    let inbox = if run.new_window {
        None
    } else {
        let claim = if !run.restarted && platform::killed_with_launcher() {
            // Whatever started this process ends it when it ends itself. If
            // no texpeek runs to take the request, start again out of its
            // reach and let the new process take over. This one never
            // listens: requests handed to it would end with it.
            match instance::hand_over(&request) {
                Some(claim) => claim,
                None => match restart(&request) {
                    Ok(()) => return,
                    Err(e) => {
                        eprintln!("texpeek: {e}");
                        instance::claim(&request)
                    }
                },
            }
        } else {
            instance::claim(&request)
        };
        match claim {
            Claim::Delivered => {
                for pdf in more {
                    // If this one is refused, the others would be too.
                    let request = Message::Open { pdf }.into();
                    let Some(Claim::Delivered) = instance::hand_over(&request) else {
                        break;
                    };
                }
                return;
            }
            Claim::First(server) => Some(server.serve()),
            Claim::Alone(why) => {
                eprintln!("texpeek: running without a shared window: {why}");
                None
            }
        }
    };

    // Requests are timed from here on: that of the command line too, or a
    // file opened while the window comes up would seem to belong to it.
    let came = Instant::now();
    // Only the texpeek that shows the window reads and writes what is
    // remembered between runs.
    let store = state::Store::open();
    // The tabs of a texpeek beside others are its own affair. And any
    // program of the user can write that file: one that runs as an
    // administrator does not open what it says.
    let keeps_tabs = inbox.is_some() && !platform::elevated();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("texpeek")
            .with_app_id("texpeek")
            .with_inner_size(app::SIZE)
            .with_min_inner_size(app::MIN_SIZE)
            .with_drag_and_drop(true)
            .with_icon(icon()),
        ..Default::default()
    };
    let result = eframe::run_native(
        "texpeek",
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::App::new(
                cc,
                (request, came),
                more,
                inbox,
                store,
                keeps_tabs,
            )))
        }),
    );
    if let Err(e) = result {
        output::error(&format!("texpeek could not start: {e}"));
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        parse_args(args.iter().map(OsString::from))
    }

    fn file(name: &str) -> Cli {
        Cli::Run(RunArgs {
            files: vec![name.into()],
            ..RunArgs::default()
        })
    }

    #[test]
    fn command_line() {
        assert_eq!(parse(&[]), Cli::Run(RunArgs::default()));
        assert_eq!(parse(&["a.pdf"]), file("a.pdf"));
        assert_eq!(parse(&["--help"]), Cli::Help);
        assert_eq!(parse(&["-V"]), Cli::Version);
        assert!(matches!(parse(&["--nope"]), Cli::Error(_)));
        assert_eq!(
            parse(&["a.pdf", "b.pdf"]),
            Cli::Run(RunArgs {
                files: vec!["a.pdf".into(), "b.pdf".into()],
                ..RunArgs::default()
            })
        );
        // `--` lets a file name start with a dash; a lone `-` is a file name.
        assert_eq!(parse(&["--", "-x.pdf"]), file("-x.pdf"));
        assert_eq!(parse(&["-"]), file("-"));
    }

    #[test]
    fn forward_search_options() {
        let mut want = RunArgs {
            files: vec!["doc.pdf".into()],
            forward: Some(("ch/intro.tex".into(), 42)),
            ..RunArgs::default()
        };
        assert_eq!(
            parse(&["doc.pdf", "--forward-search", "ch/intro.tex", "42"]),
            Cli::Run(RunArgs { ..want.clone() })
        );
        // SumatraPDF's spelling, as in LaTeX Workshop's examples.
        want.inverse = Some("code -g \"%f:%l\"".into());
        assert_eq!(
            parse(&[
                "-reuse-instance",
                "-forward-search",
                "ch/intro.tex",
                "42",
                "-inverse-search",
                "code -g \"%f:%l\"",
                "doc.pdf"
            ]),
            Cli::Run(want)
        );
        assert!(matches!(
            parse(&["a.pdf", "--inverse-search"]),
            Cli::Error(_)
        ));
        // An empty command leaves the choice to texpeek.
        assert_eq!(parse(&["--inverse-search", "", "a.pdf"]), file("a.pdf"));
        assert!(matches!(
            parse(&["doc.pdf", "--forward-search", "a.tex"]),
            Cli::Error(_)
        ));
        assert!(matches!(
            parse(&["a.pdf", "b.pdf", "--forward-search", "a.tex", "1"]),
            Cli::Error(_)
        ));
        assert!(matches!(
            parse(&["doc.pdf", "--forward-search", "a.tex", "x"]),
            Cli::Error(_)
        ));
        assert!(matches!(
            parse(&["--forward-search", "a.tex", "3"]),
            Cli::Error(_)
        ));
        assert_eq!(
            parse(&["--new-window", "a.pdf"]),
            Cli::Run(RunArgs {
                files: vec!["a.pdf".into()],
                new_window: true,
                ..RunArgs::default()
            })
        );
    }

    #[test]
    fn a_texpeek_started_again_knows_it() {
        let exe = if cfg!(windows) {
            r"C:\Program Files\Microsoft VS Code\Code.exe"
        } else {
            "/usr/share/code/code"
        };
        let given = ["--forward-search", "a.tex", "3", "--", "-doc.pdf"].map(OsString::from);
        let editor = Editor {
            launched_by: Some(exe.into()),
            launch_args: vec!["--locale=en".into(), "--user-data-dir=/a b".into()],
            ..Editor::default()
        };
        assert_eq!(
            parse_args(restart_args(&editor, given.clone())),
            Cli::Run(RunArgs {
                files: vec!["-doc.pdf".into()],
                forward: Some(("a.tex".into(), 3)),
                restarted: true,
                launched_by: Some(exe.into()),
                launch_args: editor.launch_args,
                ..RunArgs::default()
            })
        );
        assert_eq!(
            parse_args(restart_args(&Editor::default(), ["a.pdf".into()])),
            Cli::Run(RunArgs {
                files: vec!["a.pdf".into()],
                restarted: true,
                ..RunArgs::default()
            })
        );
        // Only a full path names an editor.
        assert_eq!(parse(&["--launched-by", "code", "a.pdf"]), file("a.pdf"));
        assert!(matches!(parse(&["--launched-by"]), Cli::Error(_)));
        assert!(matches!(parse(&["--launch-arg"]), Cli::Error(_)));
    }

    #[test]
    fn requests_use_absolute_paths() {
        let run = RunArgs {
            files: vec!["doc.pdf".into()],
            forward: Some(("main.tex".into(), 3)),
            ..RunArgs::default()
        };
        let Message::Forward { pdf, tex, line } = message_for(&run) else {
            panic!("expected a forward search");
        };
        assert!(pdf.is_absolute() && tex.is_absolute());
        assert_eq!(line, 3);
        // The same file, however it is named.
        let run = RunArgs {
            files: vec!["src/../doc.pdf".into()],
            ..RunArgs::default()
        };
        let Message::Open { pdf: same } = message_for(&run) else {
            panic!("expected an open request");
        };
        assert_eq!(same, pdf);
        assert_eq!(message_for(&RunArgs::default()), Message::Activate);
    }
}
