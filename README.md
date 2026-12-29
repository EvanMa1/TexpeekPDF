<p align="center"><img src="docs/media/logo.svg" alt="" width="96"></p>
<h1 align="center">TexpeekPDF</h1>
<p align="center">A lightweight PDF viewer with conventional controls.<br>LaTeX support: reloads after each build, SyncTeX forward and inverse search.</p>

<p align="center">
  <img alt="Windows, Linux" src="https://img.shields.io/badge/Windows%20·%20Linux-2459c9">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-1f2328?logo=rust">
  <img alt="MuPDF" src="https://img.shields.io/badge/MuPDF-1f2328">
  <a href="LICENSE"><img alt="AGPL-3.0-or-later" src="https://img.shields.io/badge/license-AGPL--3.0--or--later-59626d"></a>
</p>

<p align="center"><b>English</b> &nbsp;·&nbsp; <a href="README.zh-CN.md">简体中文</a></p>
<p align="center"><a href="#installation">Installation</a> &nbsp;·&nbsp; <a href="#features">Features</a> &nbsp;·&nbsp; <a href="#latex">LaTeX</a> &nbsp;·&nbsp; <a href="#mouse-and-keyboard">Mouse and keyboard</a> &nbsp;·&nbsp; <a href="#building-from-source">Building from source</a></p>

## Installation

Requires 64-bit Windows 10 or 11. On Linux, [build from source](#building-from-source). The program and its command are called `texpeek`.

- **[Installer](https://github.com/EvanMa1/TexpeekPDF/releases/latest/download/texpeek-windows-x64-setup.exe)**: about 8 MB, no administrator rights needed. Installs to `%LOCALAPPDATA%\Programs\texpeek` and adds the program to the Start menu and to "Open with" for PDF files. Does not change the default PDF viewer. To update, run the new installer.
- **[Portable version](https://github.com/EvanMa1/TexpeekPDF/releases/latest/download/texpeek-windows-x64.zip)**: unpack it and run `texpeek.exe`. To update, close the program and replace this file.

Both links always point to the newest version. All versions and their changes are listed under [Releases](https://github.com/EvanMa1/TexpeekPDF/releases).

The installer and the program are not digitally signed. If the browser warns that the file is not commonly downloaded, choose to keep it. If Windows shows "Windows protected your PC", choose "More info", then "Run anyway".

## Features

### Reference preview

When the pointer rests on a link inside the document (the number of an equation, figure, table, theorem, section or citation), a card shows what the link refers to. Move the pointer into the card to scroll it.

The pin at the lower right of a card keeps the card in a corner of the page view while the pages are scrolled or zoomed. Several cards can be pinned. Drag the bottom bar of a pinned card to move it, click × to close it. When the PDF changes, the card shows the new content.

A click on the link jumps to its target. The side buttons of the mouse, or `Alt+←` and `Alt+→`, go back and forward.

<p align="center"><img src="docs/media/preview.gif" alt="Previews of a theorem, an equation and a figure, then a jump and the way back" width="830"></p>

In a PDF without internal links, these numbers in the text have a card as well:

- citations: `[12]`, `[3, 5]`
- equations: `(3)`, `Eq. 3`, `式(3)`
- figures, tables and algorithms: `Fig. 3`, `Figs. 3 and 4`, `Table IV`, `图 3-2`, `表 2`, `算法 1`
- theorems, lemmas, propositions, corollaries, definitions, assumptions, examples, properties and the like: `Theorem 2.1`, `Lemma 3`, `定理 1`

They are recognized by the words around them. If it is not certain what a number refers to, no card is shown: for example, if two captions have the same number, or if the figure is one of another paper. A click on such a number does not jump.

Numbers of sections, citations by author and year, and figures and tables that are turned on their side have a card only if they are links. LaTeX documents contain these links if they load the `hyperref` package.

### Tabs and windows

- One window can hold several PDFs. Each tab has its own position, zoom and search.
- Drag a tab sideways to reorder it, or out of the tab bar to make it a new window.
- Drag a tab to the tab bar of another window and release the button to move it there, also if it is the only tab of its window (Windows only). Tabs cannot be moved between a window opened with `--new-window` and the others.
- If files have the same name, the folder is shown in front of the title.
- Context menu of a tab: open containing folder, copy path, close, close others.
- If the program is already running, further files open in the existing window. The command line option `--new-window` opens a separate one.
- At start, the tabs that were open when the program was last closed are restored. A file is opened when its tab is shown. Windows closed before the last one, and windows opened with `--new-window`, are not restored. To switch this off, use ☰ → Settings → Restore tabs at start.
- The files opened last are listed under ☰ → Recent files and in a window without a file. Deleted files are left out.

<p align="center"><img src="docs/media/new-window.gif" alt="A tab dragged out of the tab bar becomes a new window" width="830"></p>
<p align="center"><img src="docs/media/tabs.gif" alt="Tabs of three files with the same name: switching, reordering, context menu" width="600"></p>

### Outline

`F9` shows or hides the outline. It is made from the bookmarks of the PDF. A click jumps to the entry, and the current section is highlighted. When the PDF changes, the outline is updated and keeps which entries are expanded or collapsed.

<p align="center"><img src="docs/media/outline.gif" alt="Jumps from the outline; the current section is highlighted while scrolling" width="600"></p>

### Search and copy

- `Ctrl+F` searches while you type. Matches are marked on the page and on the scroll bar.
- Finds phrases across lines, words hyphenated at the end of a line, and Chinese text.
- Drag to select text, `Ctrl+C` to copy. The lines of a paragraph are joined.
- A double click selects a word; in Chinese text, what is between two punctuation marks. If the PDF has a SyncTeX file, a double click is an [inverse search](#forward-and-inverse-search).

<p align="center"><img src="docs/media/search.gif" alt="Searching for a word, going through the matches, then selecting text" width="600"></p>

### Page colors

White, green, sepia, night (`Ctrl+I`) and a custom color (R, G, B). The color applies to the pages only, not to the toolbar. Night mode inverts lightness and keeps the hue.

<p align="center"><img src="docs/media/colors.gif" alt="Switching between page colors, then setting a custom one with the sliders" width="600"></p>

### Other

- Zoom from 10% to 1600%. Only the visible area is rendered.
- The faster the mouse wheel turns, the further each notch scrolls.
- The position and zoom of the last 200 files, and the open tabs, are saved in `%LOCALAPPDATA%\texpeek\state.txt` (`~/.local/state/texpeek/state.txt` on Linux). Delete this file to clear them.
- The interface is in English and follows the light or dark mode of the system.
- The program does not access the network.

Annotations, filling in forms, printing and password-protected PDFs are not supported.

## LaTeX

### Automatic reload

When the PDF is rebuilt, it is reloaded at the same position and zoom. While the file is incomplete or cannot be opened, the previous version stays on screen. The PDF file is not locked.

<p align="center"><img src="docs/media/reload.gif" alt="The source is edited and saved, and the PDF is updated in place" width="830"></p>

### Forward and inverse search

Forward search goes from the source to the matching place in the PDF and highlights it. Inverse search opens the source at the matching line after a double click on the PDF.

<p align="center"><img src="docs/media/synctex.gif" alt="Forward search to a paragraph of the PDF, and a double click back to the source" width="830"></p>

- Compile with `-synctex=1`. The resulting `.synctex.gz` must be in the same folder as the PDF.
- Files included with `\input` and `\include`, landscape and rotated pages, separate output folders and Chinese file names are supported.
- If the document was compiled in WSL or Docker, the matching source files are looked up on the local computer.

### Setting up VS Code

1. Install the [LaTeX Workshop](https://github.com/James-Yu/LaTeX-Workshop) extension in VS Code.
2. Press `Ctrl+Shift+P` and choose "Preferences: Open User Settings (JSON)".
3. Add the settings below inside the existing `{ }`, separated from other settings by a comma. If there are settings of the same names, delete the old ones first.

Replace `YOU` with the name of your folder in `C:\Users`. The file `vscode-settings.txt` in the installation folder has the same settings with the path filled in. On a first installation, the last page of the installer can open it too.

```jsonc
// Show PDFs in TexpeekPDF
"latex-workshop.view.pdf.viewer": "external",
"latex-workshop.view.pdf.external.viewer.command": "C:/Users/YOU/AppData/Local/Programs/texpeek/texpeek.exe",
"latex-workshop.view.pdf.external.viewer.args": ["%PDF%"],

// Forward search
"latex-workshop.view.pdf.external.synctex.command": "C:/Users/YOU/AppData/Local/Programs/texpeek/texpeek.exe",
"latex-workshop.view.pdf.external.synctex.args": [
  "--forward-search", "%TEX%", "%LINE%", "%PDF%"
]
```

| Function | In | Action | Result |
| ---- | ---- | ---- | ---- |
| Open the PDF | VS&nbsp;Code | `Ctrl+Alt+V` | The PDF opens in TexpeekPDF |
| Forward search | VS&nbsp;Code | `Ctrl+Alt+J` | The PDF goes to the line of the cursor and highlights it; the keyboard focus stays in VS Code |
| Inverse search | TexpeekPDF | Double click | VS Code opens the source file at the matching line |

Inverse search needs no setup. By default it uses the VS Code that opened the PDF. VS Code Insiders, VSCodium and Cursor are supported too.

### Setting up other editors

**Forward search**: have the editor run the command below. On Windows, replace `texpeek` with the full path.

```sh
texpeek main.pdf --forward-search chapter.tex 42
```

**Inverse search**: the command that a double click runs is shown, and can be changed, under ☰ → Settings → Inverse search command…. `%f` is the file, `%l` the line and `%c` the column. Put quotes around a path that contains spaces. Examples:

```sh
code -r -g "%f:%l"
emacsclient --no-wait +%l "%f"
wt vim +%l "%f"            # Windows Terminal
xterm -e vim +%l "%f"      # Linux
```

The command can also be given with the option `--inverse-search`. Order of precedence:

1. the command set under ☰ → Settings;
2. the command given with `--inverse-search`;
3. the VS Code that opened the PDF;
4. the VS Code installed on the computer.

Options written the way SumatraPDF does, such as `-forward-search`, are accepted too. `texpeek --help` lists all options.

### Troubleshooting

| Problem | Solution |
| ---- | ---- |
| `Ctrl+Alt+V` opens the PDF in a tab of VS Code | Check that `latex-workshop.view.pdf.viewer` is `external` and is not overridden by the settings of the workspace |
| `Ctrl+Alt+V` or `Ctrl+Alt+J` does nothing | Check the paths in the two `.command` settings; LaTeX Workshop shows no message if a path is wrong. Then check whether another extension uses the same keys |
| Message `no SyncTeX file`, or a double click only selects a word | Compile with `-synctex=1`. The default recipe of LaTeX Workshop includes it; for a custom recipe, add it to the `args` of the tool in `latex-workshop.latex.tools` |
| The PDF jumps to the line of the cursor after each build | Delete `latex-workshop.synctex.afterBuild.enabled` from the settings of VS Code |
| A jump lands slightly off | The PDF is older than the source. Compile again, then jump |
| VS Code is connected to WSL, a container or SSH, and the keys do nothing | LaTeX Workshop runs on the remote side and cannot start `texpeek.exe`. Open the folder in a local VS Code window on Windows; LaTeX can still run in WSL or Docker |

## Mouse and keyboard

In the program: ☰ → Help → Mouse and keys.

| Input | Action |
| ---- | ---- |
| `Ctrl+O`, drop files on the window | Open PDFs |
| `Ctrl` + wheel, `Ctrl+=`, `Ctrl+-` | Zoom |
| `Ctrl+0`, `Ctrl+1` | Fit width, 100% |
| `Space`, `Shift+Space`, `PageDown`, `PageUp` | One screen down, up |
| `n`, `p`, `Home`, `End` | Next page, previous page, start, end |
| Arrow keys, `h` `j` `k` `l` | Scroll |
| `Ctrl+G` | Go to a page |
| Click a link, rest the pointer on a link | Jump, preview |
| Side buttons of the mouse, `Alt+←`, `Alt+→` | Back, forward |
| `Ctrl+F` | Search; `Enter` or `F3` for the next match, with `Shift` for the previous one |
| Drag, `Ctrl+C` | Select, copy |
| `Ctrl+Tab`, `Ctrl+Shift+Tab` | Next tab, previous tab |
| `Ctrl+W`, middle click on a tab | Close the tab |
| `Ctrl+Shift+T` | Reopen the tab closed last |
| Drag a tab | Reorder; out of the tab bar, make it a new window; to the tab bar of another window, move it there |
| `F9` | Outline |
| `Ctrl+I` | Night mode |
| `F5` | Reload the PDF |
| Double click on the page | Inverse search; if the PDF has no SyncTeX file, select a word |

## Building from source

Requirements: [Rust](https://rustup.rs/) (stable), a C compiler and `libclang`.

- **Windows**: Visual Studio 2022 or its Build Tools, with "Desktop development with C++" and its optional component "C++ Clang tools for Windows".
- **Linux**: `gcc`, `g++`, `make` and `libclang`. Running it needs `libxkbcommon-x11` and OpenGL; the dialog for opening files needs `xdg-desktop-portal` or `zenity`.
- **macOS**: there is code for it, but it has not been tested.

```sh
cargo build --release      # makes target/release/texpeek(.exe)
cargo test
```

The first build compiles MuPDF and takes a few minutes. The structure of the code is described in [docs/development.md](docs/development.md).

## License

[GNU AGPL v3.0 or later](LICENSE). TexpeekPDF links MuPDF, which is licensed under the AGPL v3.0. Anyone who distributes this program or a modified version must provide the complete source code under the same license.

The SyncTeX parser in `third_party/synctex/` is by Jérôme Laurens and is under the [MIT license](third_party/synctex/LICENSE).
