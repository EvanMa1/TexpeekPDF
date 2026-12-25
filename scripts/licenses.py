#!/usr/bin/env python3
# Copyright (C) 2026 EvanMa1 and texpeek contributors
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Collects the licenses of what is linked into texpeek.exe into one file.

    python scripts/licenses.py THIRD-PARTY.txt [target]

They come from the sources Cargo has downloaded, for the target given
(x86_64-pc-windows-msvc if none is). It fails if a part has no license text.
"""

import html
import json
import re
import subprocess
import sys
from pathlib import Path

# Parts of MuPDF with a license of their own. libjpeg comes without its text,
# and FreeType's asks for the sentence.
MUPDF_PARTS = [
    "brotli", "extract", "freetype", "gumbo-parser", "harfbuzz", "jbig2dec", "lcms2", "mujs",
    "openjpeg", "zlib",
]
FREETYPE = """Portions of this software are copyright (C) The FreeType Project
(www.freetype.org). All rights reserved. FreeType is used here under the
FreeType License."""
IJG = """This software is based in part on the work of the Independent JPEG Group.
libjpeg is copyright (C) 1991-2024, Thomas G. Lane, Guido Vollbeding.
The software is provided "AS IS", without any warranty; it may be used, copied,
modified and distributed for any purpose, without fee."""
RUST = """The Rust standard library is copyright the Rust Project Developers
(https://thanks.rust-lang.org), with parts copyright 2014 Alex Crichton,
2016 The Fuchsia Authors, 2019 The Crossbeam Project Developers and 2003-2019
University of Illinois at Urbana-Champaign. It is used here under the Apache
License, Version 2.0. Its tables of Unicode and the part from Fuchsia have
licenses of their own, which are in this file as well."""
HEAD = """What texpeek is made of

texpeek is under the GNU Affero General Public License, version 3 or later: see
LICENSE.txt. Its source code: https://github.com/EvanMa1/TexpeekPDF

It contains MuPDF, copyright (C) Artifex Software, Inc., with the URW fonts,
under the GNU Affero General Public License, version 3 (the same text). Its
source code is in the package mupdf-sys {mupdf}: https://crates.io/crates/mupdf-sys

The other parts and their licenses follow."""


def linked(target):
    """The packages that end up in the program: no build tools, no macros."""
    out = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
        check=True, stdout=subprocess.PIPE,
    ).stdout
    meta = json.loads(out)
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root, seen = meta["resolve"]["root"], set()
    todo = [root]
    while todo:
        at = todo.pop()
        if at in seen:
            continue
        seen.add(at)
        for dep in nodes[at]["deps"]:
            macro = any("proc-macro" in t["kind"] for t in packages[dep["pkg"]]["targets"])
            if not macro and any(k["kind"] is None for k in dep["dep_kinds"]):
                todo.append(dep["pkg"])
    return sorted((packages[i] for i in seen - {root}), key=lambda p: (p["name"], p["version"]))


def texts(folder):
    """The license files in a folder; one is enough where there is a choice."""
    names = ("LICEN", "COPYING", "COPYRIGHT", "NOTICE", "UNLICEN")
    files = sorted(f for f in folder.iterdir() if f.is_file() and f.name.upper().startswith(names))
    for chosen in ("MIT", "APACHE"):
        if any(f"LICENSE{sep}{chosen}" in f.name.upper() for f in files for sep in "-."):
            others = ("APACHE", "ZLIB", "0BSD", "BSD", "UNLICENSE", "GPL")
            files = [f for f in files if chosen in f.name.upper() or not any(o in f.name.upper() for o in others)]
            break
    return files


def tidy(text):
    return "\n".join(line.rstrip() for line in text.replace("\f", "\n").splitlines()).strip("\n")


def read(file):
    return tidy(file.read_text(encoding="utf-8", errors="replace"))


def comment(file, word):
    """The comment with `word` at the start of a C file."""
    found = next(c for c in re.findall(r"/\*(.*?)\*/", read(file), re.S) if word in c)
    return tidy("\n".join(re.sub(r"^(\t| \*(?: |$))", "", line) for line in found.splitlines()))


def main():
    out = Path(sys.argv[1])
    target = sys.argv[2] if len(sys.argv) > 2 else "x86_64-pc-windows-msvc"
    packages = linked(target)
    folder = {p["name"]: Path(p["manifest_path"]).parent for p in packages}
    # License text -> who has it. Texts that differ only in line breaks are one.
    parts, whole = {}, {}

    def add(name, text):
        key = " ".join(text.split())
        whole.setdefault(key, text)
        parts.setdefault(key, []).append(name)

    apache = next(read(f) for p in packages for f in texts(Path(p["manifest_path"]).parent)
                  if p["license"] == "Apache-2.0" and "END OF TERMS AND CONDITIONS" in read(f))
    missing = []
    for p in packages:
        name, license = f"{p['name']} {p['version']}", p["license"] or ""
        if p["name"] in ("mupdf", "mupdf-sys"):
            continue
        found = texts(Path(p["manifest_path"]).parent)
        for f in found:
            add(name, read(f))
        # The Boost license need not go with a program.
        if not found and "Apache-2.0" in license:
            add(name, apache)
        elif not found and license != "BSL-1.0":
            missing.append(f"{name} ({license})")

    fonts = folder["epaint_default_fonts"] / "fonts"
    for f in sorted(fonts.glob("*.txt")):
        add(f"font: {f.stem}", read(f))
    mupdf = folder["mupdf-sys"] / "mupdf" / "thirdparty"
    for part in MUPDF_PARTS:
        found = texts(mupdf / part)
        for f in found:
            add(f"{part} (in MuPDF)", read(f))
        if not found:
            missing.append(part)
    add("freetype (in MuPDF)", FREETYPE)
    add("libjpeg (in MuPDF)", IJG)
    fitz = mupdf.parent / "source" / "fitz"
    add("UCDN (in MuPDF)", comment(fitz / "ucdn.c", "Goronzy"))
    add("Grisu2 (in MuPDF)", comment(fitz / "ftoa.c", "Copyright"))

    # Rust comes with the licenses of its library.
    sysroot = subprocess.run(["rustc", "--print", "sysroot"], check=True, stdout=subprocess.PIPE, text=True).stdout
    docs = Path(sysroot.strip()) / "share" / "doc" / "rust"
    add("Rust standard library", RUST)
    add("Rust standard library", apache)
    add("Rust standard library", read(docs / "licenses" / "Unicode-3.0.txt"))
    bsd = read(docs / "licenses" / "BSD-2-Clause.txt")
    add("Rust standard library", bsd.replace("<year> <owner>", "2016 The Fuchsia Authors"))
    used = (docs / "COPYRIGHT-library.html").read_text(encoding="utf-8")
    used = used[used.index("rustc-demangle-"):]
    mit = re.search(r"<code>LICENSE-MIT</code></summary>\s*<pre>(.*?)</pre>", used, re.S)[1]
    add("rustc-demangle (in Rust's standard library)", tidy(html.unescape(mit)))
    add("SyncTeX parser", read(Path(__file__).parent.parent / "third_party/synctex/LICENSE"))
    if missing:
        sys.exit("no license text for " + ", ".join(missing))

    version = next(p["version"] for p in packages if p["name"] == "mupdf-sys")
    blocks = [HEAD.format(mupdf=version)]
    for key, names in sorted(parts.items(), key=lambda e: e[1][0].lower()):
        blocks.append("=" * 79 + "\n" + "\n".join(dict.fromkeys(names)) + "\n" + "-" * 79 + "\n\n" + whole[key])
    out.write_text("\n\n".join(blocks) + "\n", encoding="utf-8", newline="\r\n")
    print(f"{out}: {len(packages)} packages, {len(parts)} texts")


if __name__ == "__main__":
    main()
