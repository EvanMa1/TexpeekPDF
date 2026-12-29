//! What texpeek says to the user where it shows a PDF. Another program can
//! have it in another language: see [`crate::reader::Reader::set_words`].
//!
//! Only what that program can come to show is here. What is said in the rest
//! of texpeek's own window is written where it is said.

use std::path::PathBuf;

/// The words in one language. See [`Words::ENGLISH`] for what each is for.
///
/// Where a key is named, it is the one for the same thing, and is always this.
#[derive(Clone, Copy, Debug)]
pub struct Words {
    // On the buttons, while the pointer rests on them.
    pub show_outline: &'static str,
    pub back: &'static str,
    pub forward: &'static str,
    pub find: &'static str,
    pub fit_width: &'static str,
    pub zoom_in: &'static str,
    pub zoom_out: &'static str,
    pub go_to_page: &'static str,
    pub page_colors: &'static str,

    // The search bar.
    /// In the empty box.
    pub find_what: &'static str,
    pub previous_match: &'static str,
    pub next_match: &'static str,
    pub close_find: &'static str,
    pub no_matches: &'static str,

    // The outline.
    pub outline: &'static str,
    pub no_outline: &'static str,
    /// Below that, how to get one. It can be empty.
    pub outline_advice: &'static str,

    // The menu of the page colors.
    pub colors: &'static str,
    pub white: &'static str,
    pub green: &'static str,
    pub sepia: &'static str,
    pub night: &'static str,
    /// The color that the user sets.
    pub custom: &'static str,

    // The menu of a right click.
    pub copy: &'static str,
    /// These two are in that of the search box.
    pub cut: &'static str,
    pub paste: &'static str,
    pub open_folder: &'static str,

    // The card that shows where a link leads.
    /// The number of the page, from 1 on.
    pub page: fn(usize) -> String,
    pub pin: &'static str,
    pub close_card: &'static str,
    /// Beside a link to an address that is not for the browser: the address
    /// and the program.
    pub not_opened: fn(&str, &str) -> String,

    // In place of the pages.
    pub loading: &'static str,
    /// The name of the file. Why follows below.
    pub could_not_open: fn(&str) -> String,
    pub shown_when_ready: &'static str,

    // In the bar over the pages.
    /// What: a file, an address, or [`Words::the_folder`]. And why.
    pub could_not_open_as: fn(&str, &str) -> String,
    pub the_folder: &'static str,
    /// After F5: the file, and why, which begins with a space or a new line.
    pub could_not_reload: fn(&str, &str) -> String,
    /// The address and the program.
    pub only_addresses: fn(&str, &str) -> String,

    // Why. What the system or MuPDF says is passed on as it is.
    pub empty_file: &'static str,
    pub password: &'static str,
    pub no_pages: &'static str,
    /// The number of the page, from 1 on.
    pub page_size: fn(usize) -> String,
    pub no_address: &'static str,
    pub no_folder: &'static str,
    /// The folder.
    pub folder_gone: fn(&str) -> String,
    /// The folder, if it is about one, and the number that Windows gives the
    /// error.
    pub windows_error: fn(Option<&str>, isize) -> String,
}

impl Words {
    /// What texpeek itself says.
    pub const ENGLISH: Words = Words {
        show_outline: "Show the outline (F9)",
        back: "Back (Alt+Left)",
        forward: "Forward (Alt+Right)",
        find: "Find in the document (Ctrl+F)",
        fit_width: "Fit the page width to the window (Ctrl+0)",
        zoom_in: "Zoom in (Ctrl++)",
        zoom_out: "Zoom out (Ctrl+-)",
        go_to_page: "Go to page (Ctrl+G)",
        page_colors: "Page colors",

        find_what: "Find in the document",
        previous_match: "Previous match (Shift+Enter)",
        next_match: "Next match (Enter)",
        close_find: "Close (Esc)",
        no_matches: "No matches",

        outline: "OUTLINE",
        no_outline: "This PDF has no outline.",
        outline_advice: "LaTeX adds one with \\usepackage{hyperref}.",

        colors: "PAGE COLORS",
        white: "White",
        green: "Green",
        sepia: "Sepia",
        night: "Night",
        custom: "Custom",

        copy: "Copy",
        cut: "Cut",
        paste: "Paste",
        open_folder: "Open containing folder",

        page: |page| format!("Page {page}"),
        pin: "Pin: keep this card beside the text",
        close_card: "Close",
        not_opened: |uri, program| format!("{uri} ({program} does not open this kind of address)"),

        loading: "Loading…",
        could_not_open: |file| format!("Could not open {file}"),
        shown_when_ready: "It is shown here as soon as it can be opened.",

        could_not_open_as: |what, why| format!("Could not open {what}: {why}"),
        the_folder: "the folder",
        could_not_reload: |file, why| format!("Could not reload {file}:{why}"),
        only_addresses: |uri, program| {
            format!("Could not open {uri}: {program} only opens web and mail addresses")
        },

        empty_file: "the file is empty",
        password: "the PDF is password protected",
        no_pages: "the PDF has no pages",
        page_size: |page| format!("page {page} has an invalid size"),
        no_address: "not a web address",
        no_folder: "the file is in no folder",
        folder_gone: |folder| format!("the folder {folder} was not found"),
        windows_error: |folder, code| {
            let what = folder.unwrap_or("it");
            format!("Windows could not open {what} (error {code})")
        },
    };
}

/// Why something could not be opened. It comes from threads that do not know
/// in which language to say it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    EmptyFile,
    Password,
    NoPages,
    /// The page, from 0 on.
    PageSize(usize),
    NoAddress,
    NoFolder,
    FolderGone(PathBuf),
    /// The folder that Windows did not open, or None: an address.
    Windows(Option<PathBuf>, isize),
    /// In the words of the system or of MuPDF.
    Other(String),
}

impl Trouble {
    pub fn say(&self, words: &Words) -> String {
        match self {
            Trouble::EmptyFile => words.empty_file.into(),
            Trouble::Password => words.password.into(),
            Trouble::NoPages => words.no_pages.into(),
            Trouble::PageSize(page) => (words.page_size)(page + 1),
            Trouble::NoAddress => words.no_address.into(),
            Trouble::NoFolder => words.no_folder.into(),
            Trouble::FolderGone(folder) => (words.folder_gone)(&folder.display().to_string()),
            Trouble::Windows(folder, code) => {
                let folder = folder.as_ref().map(|f| f.display().to_string());
                (words.windows_error)(folder.as_deref(), *code)
            }
            Trouble::Other(text) => text.clone(),
        }
    }
}

impl From<String> for Trouble {
    fn from(text: String) -> Trouble {
        Trouble::Other(text)
    }
}
