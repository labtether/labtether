use std::path::PathBuf;

use gpui::{App, Bounds, Pixels, Size};
use tokio::sync::mpsc::UnboundedSender;

use super::{Anchor, Command, Look, Setup, TrayEvent};

pub struct Tray;

impl Tray {
    pub fn new(_events: UnboundedSender<TrayEvent>) -> Result<Self, String> {
        Err("There is no tray here yet.".to_owned())
    }

    pub fn show(&self, _look: Look, _words: &str) {}
}

pub fn only_one() -> bool {
    true
}

pub fn place(_anchor: Option<Anchor>, size: Size<Pixels>, cx: &App) -> Bounds<Pixels> {
    Bounds::centered(None, size, cx)
}

pub fn setup_command(_setup: &Setup) -> Result<Command, String> {
    Err("The installer is missing.".to_owned())
}

/// The agent that is installed on this device.
pub fn agent_program() -> Option<PathBuf> {
    None
}

pub mod admin {
    use std::path::Path;

    use super::super::AdminError;

    pub fn run(_program: &Path, _args: &[String]) -> Result<String, AdminError> {
        Err(AdminError::Cancelled)
    }

    pub fn log() -> Result<Option<String>, AdminError> {
        Err(AdminError::Cancelled)
    }
}
