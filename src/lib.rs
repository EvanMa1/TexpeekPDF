// texpeek: a lightweight PDF viewer for LaTeX previews.
// Copyright (C) 2026 EvanMa1 and texpeek contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

//! texpeek, a lightweight PDF viewer for LaTeX previews, as a library: another
//! program can show PDFs in its own window with [`reader`].
//!
//! The other modules are what texpeek itself is made of. They are public for
//! `main.rs`, and can be others in any version.

pub mod app;
mod cache;
mod chrome;
pub mod editor;
mod find;
mod fonts;
#[cfg(windows)]
mod frame;
mod home;
pub mod instance;
mod layout;
mod mention;
mod names;
mod outline;
pub mod output;
mod paper;
pub mod platform;
pub mod reader;
mod recent;
mod refer;
mod render;
pub mod state;
mod strip;
mod synctex;
mod tab;
mod text;
mod tiles;
mod top;
mod watch;
mod wheel;
mod words;

/// What texpeek is called where programs must not get into each other's way:
/// the channel to the one that is running, and the folder of its settings.
pub const NAME: &str = "texpeek";
