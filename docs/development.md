# Development

## What is where

| File | What it does |
| ---- | ------------ |
| `src/main.rs` | the command line; makes the first window |
| `src/lib.rs` | everything else, as a library that `main.rs` and other programs use |
| `src/reader.rs` | PDFs in the window of another program |
| `src/app.rs` | the windows and their tabs, a tab dragged out to a window of its own, requests of other processes, results of SyncTeX, the menu of colors, and what the tabs share |
| `src/top.rs` | the row at the top: the menu with its dialogs, the room for the tabs, and on Windows the icon and the buttons of the window |
| `src/frame.rs` | Windows only: has that row take the place of the title bar of each window, and gives the window its icon |
| `src/home.rs` | which window a tab is in: the one to draw again when its other thread is done |
| `src/tab.rs` | one tab: toolbar, page view, search bar, marks on the scroll bar, keyboard and mouse, asking for pages to be rendered |
| `src/tab/preview.rs` | the card of a link or a number: when it comes and goes, how large it is, and where |
| `src/tab/pins.rs` | cards that were pinned: where they are, and how they go on to a new version of the PDF |
| `src/tab/overlay.rs` | what another program has on the pages; texpeek has nothing there |
| `src/refer.rs` | what a link refers to: finds the equation, the figure or table with its caption, or the entry, from the text and drawings of the page (no I/O) |
| `src/mention.rs` | numbers in the text that are not links: which are those of an entry of the references or of an equation, and where these are (no I/O) |
| `src/strip.rs` | the strip of tabs, and the titles of files of the same name |
| `src/words.rs` | what is said on and around the pages, which another program can have in its own language |
| `src/chrome.rs` | the look: light and dark colors, icons, small widgets |
| `src/paper.rs` | page colors: the presets, the user's own, dark or light ink |
| `src/text.rs` | text and links of a page: the letter and the word under the pointer, the selection, the text copied |
| `src/find.rs` | search results: how many, which one, next and previous |
| `src/wheel.rs` | how far a turn of the mouse wheel goes: further the faster it turns; a touchpad is left alone (no I/O) |
| `src/layout.rs` | where pages are, what is visible, keeping a place while zooming (no I/O) |
| `src/tiles.rs` | dividing pages into tiles |
| `src/render.rs` | MuPDF, on a thread of its own: rendering (also the dark colors), text and links, search |
| `src/outline.rs` | bookmarks, the sidebar |
| `src/state.rs` | reading positions, open tabs and settings: `state.txt`, written on a thread of its own |
| `src/recent.rs` | the list of the files read last: which of them are still there, looked up on threads of their own |
| `src/cache.rs` | textures; the least recently used go first |
| `src/watch.rs` | notices a rewritten PDF: loaded once it no longer changes and ends with `%%EOF` |
| `src/fonts.rs` | the font of the interface (Segoe UI on Windows), and a Chinese one of the system when needed |
| `src/output.rs` | help and errors of the command line (a dialog on Windows if there is no console) |
| `src/synctex.rs` | SyncTeX: asks the C parser, turns TeX's coordinates into those of the page as shown, finds sources on this computer; on a thread of its own |
| `src/names.rs` | names of sources that TeX wrote with `?` (Chinese names on an English Windows) |
| `src/editor.rs` | which editor a double click opens, and how |
| `src/instance.rs` | hands requests to the window that is open: a named pipe on Windows, a Unix socket elsewhere |
| `src/platform.rs` | what differs between systems: raising the window without taking the keyboard, opening web addresses and folders |
| `build.rs` | compiles the SyncTeX parser; puts the icon and the version into `texpeek.exe` |
| `assets/` | the icon in all sizes, made by `scripts/icon.py` |
| `third_party/synctex/` | the parser by the author of SyncTeX (MIT), with two memory errors fixed and queries by tag added; see its README |
| `csrc/zlib.h` | lets that parser do without zlib: `.gz` files are unpacked in Rust (flate2) |

## Several windows

All windows belong to one process: the one that other processes hand their requests to. So a
search of the editor finds the tab of a file in whatever window it is.

To egui the first window is the *root*, and the others are its *deferred viewports*, each drawn by
itself. This has some consequences, all of them in `src/app.rs`:

- eframe ends the program with the root. If the first window is closed while there are others, it
  is only hidden, and is closed with the last of them.
- egui makes a window for any viewport it hears of, by `request_repaint_of` as well. Nothing may
  name a window that has not been drawn yet or that is closed (`Core::wake`, `src/home.rs`). The
  tests notice it.
- egui keeps a window as long as the one it belongs to says in each of its frames that it is there
  (`Core::show_others`). A new window belongs to the one its tab was dragged out of, and the root
  takes it over with its next frame.
- No window may wait for a frame of another one while it is drawn again and again itself. Windows
  has the window on top drawn first, so the others may never get a frame. In 0.3.0 only the root
  could bring up a new window, and a tab dragged out of any other one was gone, with everything
  standing still. `top_first_until` in the tests draws windows in that order.
- The first frame of a new window is drawn within the one its tab was dragged out in and before it
  is seen, so that it never shows a title bar. Windows does not keep what is drawn in a hidden
  window, though: until something is drawn in it while it is up, it is kept out of sight in another
  way (`Window::unveil`).
- A window that is minimized is not drawn, nor is anything of it called. The root looks after its
  tabs meanwhile.
- If the root is not drawn for a quarter of a second, eframe hands what has come for it to whichever
  window is drawn next. `Core::before` gives each its own.
- The window a tab was dragged out of may never hear that the button was let go of, since the new
  one is in the way. It is told so (`Window::let_go`).

## Tabs that come back

`state.txt` has a line for each open tab, written whenever they change, so that they are there
again even if the program was killed. Only the first texpeek, which the others hand their requests
to, writes and reads them, and not one that runs as an administrator.

At the next start each file gets its tab, but only the one that is shown is opened
(`Tab::put_off`). A file whose first page has not been drawn yet is not written down while the
program runs (`Core::keep_tabs`): should it bring the program down, it does so once and not at
every start.

## Use in another program

The package is a library too. [`src/reader.rs`](../src/reader.rs) shows PDFs in the window of
another program that is made with eframe, as in a tab of texpeek; an example is at its top. The
rest is texpeek itself, and can change with any version, so name the commit:

```toml
[dependencies]
texpeek = { git = "https://github.com/EvanMa1/TexpeekPDF", rev = "..." }
```

- To have something of its own on the pages, such as notes, the program has an `Overlay`. It
  draws on each page in view, over its picture, and hears of the mouse before texpeek does.
  Annotations of the PDF that it draws itself are left out with `Reader::hide_annotations`.
- `Reader::selected` is the text that is selected, with its place in the text of the page, and
  `Reader::text_between` the same for two places the program names. `PageText` has that text
  without a window, for a program that only reads a file.
- `Reader::ask_picture` draws a part of a page for the program, on the same thread as the pages
  and after those in view.
- With `Reader::set_words`, what is said to the user is in another language. What MuPDF and the
  system say about an error is passed on as it is. With `Reader::set_colors`, the parts around
  the pages have the colors of the program.
- With `Reader::set_sidebar(false)`, there is no outline beside the pages. `Reader::outline_ui`
  shows it where the program has room for it, and `Reader::set_bar_start` leaves room for a
  button of the program at the start of the toolbar.
- eframe and egui have to be of the version that texpeek has.
- The program gives a name of its own to what it takes from `texpeek::state` and
  `texpeek::instance`. With the one of texpeek, they would share their settings, and one would
  get the files that the other is to open.
- Cargo takes some things only from the program that is built: copy `.cargo/config.toml` for one
  that needs no Visual C++ runtime, and `[profile.dev.package.mupdf-sys]` from `Cargo.toml` for
  fast debug builds. The icon and the version that `build.rs` makes are for `texpeek.exe` alone.
- The license is the AGPL, as for MuPDF: it holds for the whole program.

## Building on Windows

With Visual Studio 2026, also if it is beside 2022, the build of MuPDF asks for the tools of
2019: tick its optional component "MSVC v142 - VS 2019 C++ x64/x86 build tools".

`.cargo/config.toml` makes Rust, MuPDF and the SyncTeX parser link the C
runtime statically (`/MT`).

## Making a release

1. Set `version` in `Cargo.toml`, run `cargo build` so that `Cargo.lock` has it too, and push
   both to `main`.
2. Under Actions, choose CI, "Run workflow", and tick "Make a draft of the release". What is
   new can be written there already, or later in the draft.
3. CI tests and builds it, and makes a draft under Releases with the installer,
   `texpeek-windows-x64-setup.exe`, and `texpeek-windows-x64.zip`: `texpeek.exe`, `LICENSE.txt`,
   and `THIRD-PARTY.txt`, which `scripts/licenses.py` makes from the licenses of all
   dependencies. Try them, write what is new, and publish: this makes the tag, such as
   `v0.1.0`, on the commit that was built. To do it over, delete the draft first.

Keep the names of the two files: the README links to them as the newest version.

`installer/texpeek.iss` is the source of the installer, for
[Inno Setup 6.7](https://jrsoftware.org/isinfo.php). Never change its `AppId`: Windows would take
the new version for another program.

## A search after each build

LaTeX Workshop can be told to search after each build
(`latex-workshop.synctex.afterBuild.enabled`). It runs the same command then as for
`Ctrl+Alt+J`: texpeek cannot tell the two apart and does what it is asked. It is off unless it is
set, and the settings that the installer shows leave it out, so that a build leaves the PDF where
it is.

## Test documents

The PDFs in `tests/fixtures/` and `tests/fixtures/sync/` are made from the `.tex` files
beside them. Tests compare coordinates with them, so commit the PDF, and the `.synctex.gz` if
there is one, together with the source:

```sh
cd tests/fixtures
pdflatex -synctex=1 -interaction=nonstopmode sample.tex
pdflatex -interaction=nonstopmode slides.tex
for i in 1 2; do pdflatex -interaction=nonstopmode outline.tex; done
for f in links nolinks refs report beamer; do
  for i in 1 2 3; do pdflatex -interaction=nonstopmode $f.tex; done
done
for f in chinese mixed; do
  for i in 1 2; do xelatex -interaction=nonstopmode $f.tex; done
done
cd sync
for f in main crop turned rotated forms beside words; do
  pdflatex -synctex=1 -interaction=nonstopmode $f.tex
done
for f in longtable celltable; do
  for i in 1 2; do pdflatex -synctex=1 -interaction=nonstopmode $f.tex; done
done
cd ../pages                                    # only the .synctex.gz are committed
pdflatex -synctex=1 -interaction=nonstopmode -jobname=pdf pages.tex
lualatex -synctex=1 -interaction=nonstopmode -jobname=lua pages.tex
```

The files in `tests/fixtures/codepage/` were made on an English Windows, where TeX writes
Chinese file names as `???.tex`; they have no source here. `two-squares.ttf` is a font of our own
with the letters 论 and 文, both of them squares.
