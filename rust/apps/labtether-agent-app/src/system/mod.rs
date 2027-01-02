//! What each system does in its own way. Each of them has the same names:
//!
//! - `Tray::new(sender)` puts the icon into the menu bar, the tray or the top bar. `show` changes
//!   its look and the words that appear under the pointer.
//! - `admin::run(program, args)` asks the person for the rights of an administrator, runs the
//!   program and returns what it printed.
//! - `admin::log()` shows the log of the agent, or returns its last lines for the app to show.
//! - `agent_program()` is the agent that is installed here.
//! - `place(anchor, size, cx)` is where the panel opens.
//! - `setup_command(setup)` is the installer that came with the app.
//! - `only_one()` is false when the app runs already for this person; that one opens its panel.
//!
//! Linux has three more. Its desktops do not know panels: `as_panel(options, anchor, cx)` makes
//! the window one, and `hold(window, cx)` gives it the keyboard. And `title_bar(window)` is the
//! bar of the other window where the desktop draws none.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{
    Tray, admin, agent_program, as_panel, hold, only_one, place, setup_command, title_bar,
};
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{
    Tray, admin, agent_program, bind_keys, only_one, open_panel, place, setup_command,
};
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{Tray, admin, agent_program, only_one, place, setup_command};

use std::path::PathBuf;

/// Where the icon is on the screen, in the units that windows are placed with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// What the person did with the icon or its menu.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrayEvent {
    /// A click on the icon, with its place when the system tells it.
    Panel(Option<Anchor>),
    OpenHub,
    Settings,
    Quit,
}

/// How the icon looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Connected,
    /// Connecting, or not set up yet.
    Waiting,
    /// Offline, stopped or refused.
    Problem,
}

/// What the first-start form asks for.
pub struct Setup {
    pub hub_url: String,
    /// The token is in this file, which only this person can read. The app removes it.
    pub token_file: PathBuf,
    /// Empty when this device trusts the certificate of the Hub already.
    pub fingerprint: String,
}

/// Why something did not happen that needs an administrator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminError {
    /// The person closed the question of the system. The app says nothing about it.
    Cancelled,
    /// The last thing that the program said, for the person.
    Failed(String),
}

/// A program with what it is started with.
pub type Command = (PathBuf, Vec<String>);
