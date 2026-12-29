<p align="center"><img src="docs/media/logo.svg" alt="" width="96"></p>
<h1 align="center">TexpeekPDF</h1>
<p align="center">轻量的 PDF 阅读器，操作符合主流习惯。<br>支持 LaTeX：编译后自动刷新，支持 SyncTeX 正向和反向搜索。</p>

<p align="center">
  <img alt="Windows, Linux" src="https://img.shields.io/badge/Windows%20·%20Linux-2459c9">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-1f2328?logo=rust">
  <img alt="MuPDF" src="https://img.shields.io/badge/MuPDF-1f2328">
  <a href="LICENSE"><img alt="AGPL-3.0-or-later" src="https://img.shields.io/badge/license-AGPL--3.0--or--later-59626d"></a>
</p>

<p align="center"><a href="README.md">English</a> &nbsp;·&nbsp; <b>简体中文</b></p>
<p align="center"><a href="#安装">安装</a> &nbsp;·&nbsp; <a href="#功能">功能</a> &nbsp;·&nbsp; <a href="#latex">LaTeX</a> &nbsp;·&nbsp; <a href="#鼠标和快捷键">鼠标和快捷键</a> &nbsp;·&nbsp; <a href="#从源码构建">从源码构建</a></p>

## 安装

系统要求：64 位 Windows 10 或 11。Linux 需要[从源码构建](#从源码构建)。程序和命令的名字是 `texpeek`。

- **[安装版](https://github.com/EvanMa1/TexpeekPDF/releases/latest/download/texpeek-windows-x64-setup.exe)**：约 8 MB，不需要管理员权限。安装到 `%LOCALAPPDATA%\Programs\texpeek`，添加开始菜单和 PDF 的“打开方式”，不修改默认的 PDF 阅读器。更新时运行新的安装程序。
- **[免安装版](https://github.com/EvanMa1/TexpeekPDF/releases/latest/download/texpeek-windows-x64.zip)**：解压后运行 `texpeek.exe`。更新时先关闭程序，再替换这个文件。

两个链接始终指向最新版，所有版本和更新内容见 [Releases](https://github.com/EvanMa1/TexpeekPDF/releases)。

安装包和程序没有数字签名。浏览器提示文件不常下载时，选择保留；Windows 提示“Windows 已保护你的电脑”时，点“更多信息”，再点“仍要运行”。

## 功能

### 引用预览

鼠标停在文档内的链接上（公式、图、表、定理、章节、参考文献的编号），会弹出卡片，显示链接指向的内容。鼠标移进卡片可以滚动。

单击卡片右下角的图钉，卡片固定在页面一角，滚动和缩放时保持显示，可以固定多张。拖动卡片底栏移动位置，单击 × 关闭。PDF 更新后，卡片显示新内容。

单击链接跳到目标位置。鼠标侧键或 `Alt+←`、`Alt+→` 后退、前进。

<p align="center"><img src="docs/media/preview.gif" alt="依次预览定理、公式和图，再跳转、后退" width="830"></p>

没有内部链接的 PDF 里，正文中的这些编号同样可以预览：

- 文献：`[12]`、`[3, 5]`
- 公式：`(3)`、`Eq. 3`、`式(3)`
- 图、表、算法：`Fig. 3`、`Figs. 3 and 4`、`Table IV`、`图 3-2`、`表 2`、`算法 1`
- 定理、引理、命题、推论、定义、假设、例、性质等：`Theorem 2.1`、`Lemma 3`、`定理 1`

编号按前后文识别，不能确定指向哪里时不显示卡片，例如两处标题编号相同，或者指的是另一篇文献里的图。单击这类编号不会跳转。

章节的编号、“作者-年份”格式的引用和横排页面上的图表只有带链接时才能预览。LaTeX 文档加载 `hyperref` 宏包后包含这些链接。

### 标签页和窗口

- 一个窗口可以打开多个 PDF，每个标签单独保存位置、缩放和搜索。
- 左右拖动标签调整顺序，拖出标签栏则变成新窗口。
- 把标签拖到另一个窗口的标签栏上，松开鼠标后移到那个窗口，窗口里只有一个标签时也可以（仅 Windows）。用 `--new-window` 打开的窗口和其他窗口之间不能移动标签。
- 文件同名时，标题前加上所在的文件夹。
- 标签的右键菜单：打开所在文件夹、复制路径、关闭、关闭其他。
- 程序已经运行时，再打开的文件会加到现有窗口。命令行参数 `--new-window` 单独打开一个窗口。
- 启动时恢复上次关闭时的标签，切换到某个标签时才打开对应的文件。在最后一个窗口之前关掉的窗口、用 `--new-window` 打开的窗口不恢复。可以在 ☰ → Settings → Restore tabs at start 里关闭这项功能。
- 最近打开的文件列在 ☰ → Recent files 和没有打开文件的窗口里，已删除的文件不列出。

<p align="center"><img src="docs/media/new-window.gif" alt="把一个标签拖出标签栏，变成新窗口" width="830"></p>
<p align="center"><img src="docs/media/tabs.gif" alt="三个同名文件的标签：切换、调整顺序、右键菜单" width="600"></p>

### 目录

`F9` 显示或隐藏目录。目录来自 PDF 的书签，单击跳转，当前章节高亮。PDF 更新后，目录同步更新，展开和折叠的状态保留。

<p align="center"><img src="docs/media/outline.gif" alt="单击目录跳转，滚动时当前章节高亮" width="600"></p>

### 搜索和复制

- `Ctrl+F` 搜索，输入时即时查找，匹配项在页面和滚动条上标出。
- 可以匹配跨行的词组、行末断开的单词和中文。
- 拖动选中文字，`Ctrl+C` 复制。同一段落的各行合并为一段。
- 双击选中一个词，中文选中两个标点之间的一段。PDF 有 SyncTeX 文件时，双击是[反向搜索](#正向搜索和反向搜索)。

<p align="center"><img src="docs/media/search.gif" alt="搜索一个词，逐个查看，再选中一段文字" width="600"></p>

### 页面颜色

可选白色、绿色、米黄、夜间（`Ctrl+I`）和自定义颜色（R、G、B）。颜色只作用于页面，不影响工具栏。夜间模式反转明暗，保留色相。

<p align="center"><img src="docs/media/colors.gif" alt="切换页面颜色，再用滑块自定义" width="600"></p>

### 其他

- 缩放范围 10% 到 1600%，只渲染可见区域。
- 滚轮转动越快，每格滚动的距离越大。
- 保存最近 200 个文件的阅读位置和缩放，以及打开的标签。记录在 `%LOCALAPPDATA%\texpeek\state.txt`（Linux 上是 `~/.local/state/texpeek/state.txt`），删除这个文件即清空记录。
- 界面跟随系统的浅色或深色，语言为英文。
- 程序不访问网络。

不支持批注、填写表单、打印，也不支持需要密码的 PDF。

## LaTeX

### 自动刷新

PDF 重新生成后自动加载，保持当前的位置和缩放。文件没有写完或无法打开时，继续显示上一个版本。程序不锁定 PDF 文件。

<p align="center"><img src="docs/media/reload.gif" alt="修改源码并保存，PDF 在原位置更新" width="830"></p>

### 正向搜索和反向搜索

正向搜索从源码跳到 PDF 的对应位置并高亮。反向搜索在 PDF 上双击，打开源码的对应行。

<p align="center"><img src="docs/media/synctex.gif" alt="正向搜索跳到 PDF 的对应段落，双击 PDF 回到源码" width="830"></p>

- 编译时需要加 `-synctex=1`，生成的 `.synctex.gz` 和 PDF 放在同一个文件夹。
- 支持 `\input` 和 `\include` 的文件、横向和旋转的页面、单独的输出目录、中文文件名。
- 在 WSL 或 Docker 里编译时，会在本机查找对应的源文件。

### 配置 VS Code

1. 在 VS Code 里安装 [LaTeX Workshop](https://github.com/James-Yu/LaTeX-Workshop) 扩展。
2. 按 `Ctrl+Shift+P`，选“首选项: 打开用户设置(JSON)”（Preferences: Open User Settings (JSON)）。
3. 把下面的设置加到已有的 `{ }` 中间，和其他设置之间用逗号隔开。已有同名的设置时，先删除旧的。

`YOU` 换成 `C:\Users` 里你的文件夹的名字。安装文件夹的 `vscode-settings.txt` 里有同样的设置，路径已经填好；第一次安装时，安装程序的最后一页也可以打开它。

```jsonc
// 用 TexpeekPDF 显示 PDF
"latex-workshop.view.pdf.viewer": "external",
"latex-workshop.view.pdf.external.viewer.command": "C:/Users/YOU/AppData/Local/Programs/texpeek/texpeek.exe",
"latex-workshop.view.pdf.external.viewer.args": ["%PDF%"],

// 正向搜索
"latex-workshop.view.pdf.external.synctex.command": "C:/Users/YOU/AppData/Local/Programs/texpeek/texpeek.exe",
"latex-workshop.view.pdf.external.synctex.args": [
  "--forward-search", "%TEX%", "%LINE%", "%PDF%"
]
```

| 功能 | 在哪里 | 操作 | 效果 |
| ---- | ---- | ---- | ---- |
| 打开 PDF | VS&nbsp;Code | `Ctrl+Alt+V` | 用 TexpeekPDF 打开 |
| 正向搜索 | VS&nbsp;Code | `Ctrl+Alt+J` | PDF 跳到光标所在的行并高亮，键盘焦点留在 VS Code |
| 反向搜索 | TexpeekPDF | 双击 | VS Code 打开源文件的对应行 |

反向搜索不需要配置，默认使用打开这个 PDF 的 VS Code，也支持 VS Code Insiders、VSCodium 和 Cursor。

### 配置其他编辑器

**正向搜索**：在编辑器里执行下面的命令。Windows 上把 `texpeek` 换成完整路径。

```sh
texpeek main.pdf --forward-search chapter.tex 42
```

**反向搜索**：在 ☰ → Settings → Inverse search command… 里查看或修改双击时执行的命令。`%f` 是文件，`%l` 是行号，`%c` 是列号，路径里有空格时要加引号。例如：

```sh
code -r -g "%f:%l"
emacsclient --no-wait +%l "%f"
wt vim +%l "%f"            # Windows Terminal
xterm -e vim +%l "%f"      # Linux
```

也可以用启动参数 `--inverse-search` 指定。优先顺序：

1. ☰ → Settings 里设置的命令；
2. `--inverse-search` 指定的命令；
3. 打开这个 PDF 的 VS Code；
4. 电脑上安装的 VS Code。

也接受 SumatraPDF 的参数写法，如 `-forward-search`。全部参数见 `texpeek --help`。

### 故障排查

| 现象 | 处理 |
| ---- | ---- |
| 按 `Ctrl+Alt+V`，PDF 在 VS Code 的标签里打开 | 检查 `latex-workshop.view.pdf.viewer` 是不是 `external`，有没有被工作区的设置覆盖 |
| 按 `Ctrl+Alt+V` 或 `Ctrl+Alt+J` 没有反应 | 检查两项 `.command` 设置里的路径，路径错误时 LaTeX Workshop 不会提示。再检查这两组按键有没有被其他扩展占用 |
| 提示 `no SyncTeX file`，或者双击只选中一个词 | 编译时加 `-synctex=1`。LaTeX Workshop 默认的 recipe 已经包含；自定义的 recipe 需要在 `latex-workshop.latex.tools` 里给对应工具的 `args` 加上 |
| 每次编译后，PDF 跳到光标所在的行 | 删除 VS Code 设置里的 `latex-workshop.synctex.afterBuild.enabled` |
| 跳转的位置有偏差 | PDF 比源码旧，重新编译后再跳转 |
| VS Code 连接着 WSL、容器或 SSH，按键没有反应 | LaTeX Workshop 运行在远端，无法启动 `texpeek.exe`。在 Windows 本机的 VS Code 窗口里打开文件夹，LaTeX 仍然可以在 WSL 或 Docker 里运行 |

## 鼠标和快捷键

程序内查看：☰ → Help → Mouse and keys。

| 操作 | 作用 |
| ---- | ---- |
| `Ctrl+O`、把文件拖进窗口 | 打开 PDF |
| `Ctrl` + 滚轮、`Ctrl+=`、`Ctrl+-` | 缩放 |
| `Ctrl+0`、`Ctrl+1` | 适应宽度、100% |
| `空格`、`Shift+空格`、`PageDown`、`PageUp` | 向下、向上翻一屏 |
| `n`、`p`、`Home`、`End` | 下一页、上一页、开头、结尾 |
| 方向键、`h` `j` `k` `l` | 滚动 |
| `Ctrl+G` | 跳到指定页 |
| 单击链接、鼠标停在链接上 | 跳转、预览 |
| 鼠标侧键、`Alt+←`、`Alt+→` | 后退、前进 |
| `Ctrl+F` | 搜索；`Enter` 或 `F3` 到下一处，加 `Shift` 到上一处 |
| 拖动、`Ctrl+C` | 选中、复制 |
| `Ctrl+Tab`、`Ctrl+Shift+Tab` | 下一个、上一个标签 |
| `Ctrl+W`、中键单击标签 | 关闭标签 |
| `Ctrl+Shift+T` | 重新打开刚关闭的标签 |
| 拖动标签 | 调整顺序；拖出标签栏，变成新窗口；拖到另一个窗口的标签栏，移到那个窗口 |
| `F9` | 目录 |
| `Ctrl+I` | 夜间模式 |
| `F5` | 重新读取 PDF |
| 双击页面 | 反向搜索；PDF 没有 SyncTeX 文件时，选中一个词 |

## 从源码构建

依赖：[Rust](https://rustup.rs/)（stable）、C 编译器和 `libclang`。

- **Windows**：Visual Studio 2022 或 Build Tools，勾选“使用 C++ 的桌面开发”和其中的可选组件“适用于 Windows 的 C++ Clang 工具”。
- **Linux**：`gcc`、`g++`、`make` 和 `libclang`。运行时需要 `libxkbcommon-x11` 和 OpenGL，打开文件的对话框需要 `xdg-desktop-portal` 或 `zenity`。
- **macOS**：代码里有对应的部分，没有测试过。

```sh
cargo build --release      # 生成 target/release/texpeek(.exe)
cargo test
```

第一次构建需要编译 MuPDF，耗时几分钟。代码结构见 [docs/development.md](docs/development.md)。

## 许可证

[GNU AGPL v3.0 或更高版本](LICENSE)。TexpeekPDF 链接了 AGPL v3.0 授权的 MuPDF，分发本程序或修改版时，必须按同样的许可证提供完整源代码。

`third_party/synctex/` 里的 SyncTeX 解析器由 Jérôme Laurens 编写，使用 [MIT 许可证](third_party/synctex/LICENSE)。
