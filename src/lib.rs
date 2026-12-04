//! ranma: a tiling window manager for the terminal.
//!
//! The binary in `main.rs` is a thin CLI over this crate, so everything here is
//! testable without a terminal attached.

pub mod action;
pub mod app;
pub mod art;
pub mod bar;
pub mod chrome;
pub mod client;
pub mod config;
pub mod devtools;
pub mod export;
pub mod fetch;
pub mod graphics;
pub mod hako;
pub mod hints;
pub mod hostcolors;
pub mod input;
pub mod ipc;
pub mod jobs;
pub mod journal;
pub mod keys;
pub mod layout;
pub mod layouts;
pub mod linesearch;
pub mod luapane;
pub mod luascreen;
pub mod luaui;
pub mod man;
pub mod mouse;
pub mod nestbar;
pub mod options;
pub mod os;
pub mod osc;
pub mod pane;
pub mod panetext;
pub mod paste;
pub mod picker;
pub mod pickerview;
pub mod pipe;
pub mod placement;
pub mod proto;
pub mod pty;
pub mod renames;
pub mod render;
pub mod restore;
#[cfg(test)]
pub(crate) mod scratch;
pub mod screen;
pub mod settings;
pub mod snapshot;
pub mod splash;
pub mod store;
pub mod strip;
pub mod sysstat;
pub mod theme;
pub mod titlebar;
pub mod tmux;
pub mod toast;
pub mod toolbar;
pub mod update;
pub mod whichkey;
pub mod winch;
pub mod winclip;
pub mod workspace;
pub mod wslinterop;
