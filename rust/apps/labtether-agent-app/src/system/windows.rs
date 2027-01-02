//! Windows: an icon beside the clock, a panel that opens at it, and the question of Windows
//! before something needs an administrator.

pub mod admin;
mod picture;
mod place;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use gpui::{App, Bounds, Pixels, Size};
use labtether_agent_windows_sys::elevated::{OnlyOne, system_directory};
use labtether_agent_windows_sys::query_service_bin_path;
use labtether_agent_windows_sys::tray::{IconEvent, IconPlace, IconSetup, TrayIcon, open_other};
use tokio::sync::mpsc::UnboundedSender;

use super::{Anchor, Command, Look, Setup, TrayEvent};

/// The name of the app in the session: of its icon, its claim to be the only one, its mailbox.
const NAME: &str = "LabTetherAgentApp";
const TITLE: &str = "LabTether";
const MENU: [&str; 3] = ["Open &Hub", "&Settings", "&Quit"];

const SERVICE: &str = "LabTetherAgent";
const AGENT: &str = "labtether-agent-rs.exe";
/// The agent puts the program that it can go back to in here, and runs that one for a while.
const UPDATE_FOLDER: &str = ".labtether-update";
const INSTALLER: &str = "install-agent.ps1";

/// How long a second start waits for the icon of the first one, which may have just begun.
const WAIT_FOR_ICON: Duration = Duration::from_millis(100);
const WAITS: usize = 50;

pub struct Tray(TrayIcon);

impl Tray {
    pub fn new(events: UnboundedSender<TrayEvent>) -> Result<Self, String> {
        let tell = move |event| {
            let _ = events.send(match event {
                IconEvent::Open(at) => TrayEvent::Panel(at.map(anchor)),
                IconEvent::Chosen(0) => TrayEvent::OpenHub,
                IconEvent::Chosen(1) => TrayEvent::Settings,
                IconEvent::Chosen(_) | IconEvent::Close => TrayEvent::Quit,
            });
        };
        let setup = IconSetup {
            name: NAME,
            title: TITLE,
            menu: &MENU,
            paint: picture::paint,
            tell: Box::new(tell),
        };
        TrayIcon::start(setup)
            .map(Self)
            .map_err(|error| error.to_string())
    }

    pub fn show(&self, look: Look, words: &str) {
        self.0.show(picture::number(look), words);
    }
}

/// From the pixels of Windows to the units of GPUI, which are larger where the scaling is.
fn anchor(at: IconPlace) -> Anchor {
    let scaled = |pixels: i32| pixels as f32 * 96.0 / at.dpi as f32;
    Anchor {
        x: scaled(at.left),
        y: scaled(at.top),
        width: scaled(at.right - at.left),
        height: scaled(at.bottom - at.top),
    }
}

/// The part that has the rights of an administrator is this program once more, and it ends in
/// here: see [`admin`].
pub fn only_one() -> bool {
    static CLAIM: OnceLock<OnlyOne> = OnceLock::new();
    if let Some(code) = admin::errand() {
        std::process::exit(code);
    }
    match OnlyOne::claim(NAME) {
        Ok(Some(claim)) => {
            let _ = CLAIM.set(claim);
            true
        }
        Ok(None) => {
            // The start with the session of the person shows nothing by itself.
            if !std::env::args().any(|arg| arg == crate::IN_BACKGROUND) {
                for _ in 0..WAITS {
                    if open_other(NAME) {
                        break;
                    }
                    std::thread::sleep(WAIT_FOR_ICON);
                }
            }
            false
        }
        Err(error) => {
            eprintln!("cannot see whether the app runs already: {error}");
            true
        }
    }
}

pub fn place(anchor: Option<Anchor>, size: Size<Pixels>, cx: &App) -> Bounds<Pixels> {
    // The icons are on the taskbar of the main display only.
    match cx.primary_display() {
        Some(display) => place::beside(anchor, display.bounds(), display.visible_bounds(), size),
        None => Bounds::centered(None, size, cx),
    }
}

pub fn setup_command(setup: &Setup) -> Result<Command, String> {
    let folder = setup_folder().filter(|folder| folder.join(INSTALLER).is_file());
    let folder = folder.ok_or("The installer is missing. Install the app again.")?;
    let (program, mut args) = installer(&folder)?;
    args.extend(["-HubUrl".to_owned(), setup.hub_url.clone()]);
    args.extend(["-TokenFile".to_owned(), text(&setup.token_file)?]);
    if !setup.fingerprint.is_empty() {
        args.extend(["-CaFingerprint".to_owned(), setup.fingerprint.clone()]);
    }
    Ok((program, args))
}

/// What came with the app, beside it.
fn setup_folder() -> Option<PathBuf> {
    let app = std::env::current_exe().ok()?;
    Some(app.parent()?.join("setup"))
}

/// The part of the command that is the same for everybody.
fn installer(folder: &Path) -> Result<Command, String> {
    let powershell = r"WindowsPowerShell\v1.0\powershell.exe";
    let powershell = windows_program(powershell)?;
    // Nobody sees the window, so a question in it would wait for ever.
    let start = [
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
    ];
    let mut args: Vec<String> = start.iter().map(|&it| it.to_owned()).collect();
    args.push(text(&folder.join(INSTALLER))?);
    args.extend(["-From".to_owned(), text(folder)?]);
    Ok((powershell, args))
}

fn windows_program(name: &str) -> Result<PathBuf, String> {
    let folder = system_directory().map_err(|error| error.to_string())?;
    Ok(folder.join(name))
}

fn text(path: &Path) -> Result<String, String> {
    let text = path.to_str().map(str::to_owned);
    text.ok_or_else(|| "The path has letters that Windows cannot pass on.".to_owned())
}

/// The agent that is installed on this device: the program of its service.
pub fn agent_program() -> Option<PathBuf> {
    let program = agent_of(&query_service_bin_path(SERVICE).ok()?)?;
    program.is_file().then_some(program)
}

fn agent_of(command: &str) -> Option<PathBuf> {
    let command = command.trim();
    let program = match command.strip_prefix('"') {
        Some(rest) => rest.split_once('"')?.0,
        None => command.split_once(" service ").map_or(command, |it| it.0),
    };
    let mut folder = Path::new(program).parent()?;
    if folder.ends_with(UPDATE_FOLDER) {
        folder = folder.parent()?;
    }
    folder.is_absolute().then(|| folder.join(AGENT))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: while an update is on trial the app changes the settings with the old program, or
    /// it finds no agent at all.
    #[test]
    fn the_agent_is_found_in_the_command_of_its_service() {
        let own = Path::new(r"C:\Program Files\LabTether\labtether-agent-rs.exe");
        for command in [
            r#""C:\Program Files\LabTether\labtether-agent-rs.exe" service run"#,
            r#""C:\Program Files\LabTether\.labtether-update\previous.exe" service run"#,
            r"C:\Program Files\LabTether\labtether-agent-rs.exe service run",
        ] {
            assert_eq!(agent_of(command).as_deref(), Some(own), "{command}");
        }
        assert_eq!(agent_of("labtether-agent-rs.exe"), None);
    }

    /// Risk: at 150 % the panel opens beside the wrong icon or off the screen.
    #[test]
    fn the_place_of_the_icon_is_scaled() {
        let at = IconPlace {
            left: 2400,
            top: 1380,
            right: 2436,
            bottom: 1440,
            dpi: 144,
        };
        let scaled = anchor(at);
        assert_eq!((scaled.x, scaled.y), (1600.0, 920.0));
        assert_eq!((scaled.width, scaled.height), (24.0, 40.0));
    }
}
