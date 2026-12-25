// texpeek: a lightweight PDF viewer for LaTeX previews.
// Copyright (C) 2026 EvanMa1 and texpeek contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Compiles the SyncTeX parser (third_party/synctex), which texpeek calls for
//! forward and inverse search. For Windows, gives texpeek.exe its icon and what
//! its properties say.

fn main() {
    // Directories are checked recursively.
    println!("cargo:rerun-if-changed=third_party/synctex");
    println!("cargo:rerun-if-changed=csrc");

    let mut build = cc::Build::new();
    build
        .file("third_party/synctex/synctex_parser.c")
        .file("third_party/synctex/synctex_parser_utils.c")
        // csrc first, so that its zlib.h is found instead of a system one.
        .include("csrc")
        .include("third_party/synctex")
        // Third-party code: its warnings are not ours to fix.
        .warnings(false);
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        build.flag("/w");
    } else {
        build.flag("-w");
    }
    build.compile("synctex");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // synctex_parser_utils.c calls PathFindFileNameA and friends.
        println!("cargo:rustc-link-lib=shlwapi");
    }

    // Microsoft's linker takes a compiled resource file as it is. That of
    // MinGW does not: texpeek.exe is without an icon there.
    println!("cargo:rerun-if-changed={ICON}");
    let env = |name| std::env::var(name).unwrap_or_default();
    if env("CARGO_CFG_TARGET_OS") == "windows" && env("CARGO_CFG_TARGET_ENV") == "msvc" {
        let icon = std::fs::read(ICON).expect(ICON);
        let file = std::path::Path::new(&env("OUT_DIR")).join("texpeek.res");
        std::fs::write(&file, resources(&icon, &env("CARGO_PKG_VERSION"))).expect("texpeek.res");
        println!("cargo:rustc-link-arg-bins={}", file.display());
    }
}

/// The icon, made by scripts/icon.py. It is resource 1, which the program
/// loads for its window (see `src/frame.rs`).
const ICON: &str = "assets/texpeek.ico";

/// A compiled resource file (.res) with the icon file `ico`, and what the
/// properties of the program and the list of "Open with" say of it.
fn resources(ico: &[u8], version: &str) -> Vec<u8> {
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    const RT_VERSION: u16 = 16;
    // English of the United States: for all languages, as there is no other.
    const LANGUAGE: u16 = 0x0409;
    // An empty resource says that it is such a file.
    let mut out = resource(0, 0, 0, 0, &[]);
    let word = |at: usize| u16::from_le_bytes([ico[at], ico[at + 1]]);
    let long = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize;
    let count = word(4);
    // The list of the images is the one of the icon file, but for where they
    // are: there it is a place in the file, here a number.
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        let entry = 6 + 16 * usize::from(i);
        group.extend(&ico[entry..entry + 12]);
        group.extend((i + 1).to_le_bytes());
        let (len, at) = (long(entry + 8), long(entry + 12));
        // 0x1010: it can be moved and thrown away, as rc.exe has it.
        let image = &ico[at..at + len];
        out.extend(resource(RT_ICON, i + 1, 0x1010, LANGUAGE, image));
    }
    out.extend(resource(RT_GROUP_ICON, 1, 0x1030, LANGUAGE, &group));
    out.extend(resource(RT_VERSION, 1, 0x30, LANGUAGE, &about(version)));
    out
}

fn resource(kind: u16, name: u16, flags: u16, language: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for id in [kind, name] {
        // A number, not a name.
        out.extend([0xFF, 0xFF]);
        out.extend(id.to_le_bytes());
    }
    out.extend(0u32.to_le_bytes());
    out.extend(flags.to_le_bytes());
    out.extend(language.to_le_bytes());
    out.extend([0; 8]);
    out.extend(data);
    pad(&mut out);
    out
}

fn pad(out: &mut Vec<u8>) {
    out.resize(out.len().next_multiple_of(4), 0);
}

fn utf16(s: &str) -> Vec<u8> {
    let units = s.encode_utf16().chain([0]);
    units.flat_map(u16::to_le_bytes).collect()
}

/// VS_VERSIONINFO.
fn about(version: &str) -> Vec<u8> {
    // Its length and that of its value, whether that is text, its name, the
    // value, and what is in it.
    let block = |name: &str, text: bool, value: &[u8], inner: &[Vec<u8>]| {
        let mut out = vec![0, 0];
        let len = if text { value.len() / 2 } else { value.len() };
        out.extend((len as u16).to_le_bytes());
        out.extend(u16::from(text).to_le_bytes());
        out.extend(utf16(name));
        pad(&mut out);
        out.extend(value);
        for b in inner {
            pad(&mut out);
            out.extend(b);
        }
        let len = out.len() as u16;
        out[..2].copy_from_slice(&len.to_le_bytes());
        out
    };
    let number = |name| {
        let part: u32 = std::env::var(name).unwrap().parse().unwrap();
        part
    };
    let high = number("CARGO_PKG_VERSION_MAJOR") << 16 | number("CARGO_PKG_VERSION_MINOR");
    let low = number("CARGO_PKG_VERSION_PATCH") << 16;
    let fixed: Vec<u8> = [
        0xFEEF_04BD, // what this is
        0x0001_0000,
        high, // of the file
        low,
        high, // of the product
        low,
        0x3F,
        0,
        0x0004_0004, // for Windows
        1,           // a program
        0,
        0,
        0,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", "EvanMa1"),
        // The name of the program under "Open with" and in the task manager.
        ("FileDescription", "texpeek"),
        ("FileVersion", version),
        ("InternalName", "texpeek"),
        (
            "LegalCopyright",
            "Copyright (C) 2026 EvanMa1 and texpeek contributors, AGPL-3.0-or-later",
        ),
        ("OriginalFilename", "texpeek.exe"),
        ("ProductName", "texpeek"),
        ("ProductVersion", version),
    ]
    .iter()
    .map(|(name, value)| block(name, true, &utf16(value), &[]))
    .collect();
    // Of the language above, in Unicode.
    let table = block("040904B0", true, &[], &strings);
    let translation = block("Translation", false, &[0x09, 0x04, 0xB0, 0x04], &[]);
    block(
        "VS_VERSION_INFO",
        false,
        &fixed,
        &[
            block("StringFileInfo", true, &[], &[table]),
            block("VarFileInfo", true, &[], &[translation]),
        ],
    )
}
