//! The menu bar of macOS. The system calls are in `labtether-agent-macos-sys`.

pub mod admin;
mod place;

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gpui::{App, Bounds, KeyBinding, Pixels, Size, actions};
use labtether_agent_macos_sys::tray::{self, Act, Entry, Icon};
use tokio::sync::mpsc::UnboundedSender;

use super::{Anchor, Command, Look, Setup, TrayEvent};
use crate::core;
use crate::model::Agent;
use crate::window::Page;

/// What a second start of the app says to the first one.
const OPEN_PANEL: &str = "com.labtether.agent.app.open";
const INSTALLER: &str = "install-agent.sh";
/// The service as the installer writes it. Only an administrator can change it.
const SERVICE: &str = "/Library/LaunchDaemons/com.labtether.agent.plist";
const AGENT: &str = "labtether-agent-rs";

const MENU: [(Entry, TrayEvent); 3] = [
    (entry("Open Hub", ""), TrayEvent::OpenHub),
    (
        Entry {
            opens_window: true,
            ..entry("Settings\u{2026}", ",")
        },
        TrayEvent::Settings,
    ),
    (entry("Quit LabTether", "q"), TrayEvent::Quit),
];

const fn entry(title: &'static str, key: &'static str) -> Entry {
    Entry {
        title,
        key,
        opens_window: false,
    }
}

pub struct Tray(tray::Tray);

impl Tray {
    pub fn new(events: UnboundedSender<TrayEvent>) -> Result<Self, String> {
        let entries = MENU.map(|(entry, _)| entry);
        let tray = tray::Tray::new(&entries, OPEN_PANEL, move |act| {
            let event = match act {
                Act::Pressed(place) => Some(TrayEvent::Panel(Some(anchor(place)))),
                Act::Chosen(number) => MENU.get(number).map(|(_, event)| *event),
                Act::Called => Some(TrayEvent::Panel(None)),
            };
            if let Some(event) = event {
                // Nobody listens any more when the app ends.
                let _ = events.send(event);
            }
        });
        tray.map(Self)
            .ok_or_else(|| "macOS gives no place in the menu bar.".to_owned())
    }

    pub fn show(&self, look: Look, words: &str) {
        let icon = match look {
            Look::Connected => Icon::Face,
            Look::Waiting => Icon::Dots,
            Look::Problem => Icon::Alarm,
        };
        self.0.show(icon, words);
    }
}

fn anchor(place: tray::Place) -> Anchor {
    Anchor {
        x: place.x as f32,
        y: place.y as f32,
        width: place.width as f32,
        height: place.height as f32,
    }
}

/// The start with the session of the person is quiet, so it does not ask the other one to show
/// itself.
pub fn only_one() -> bool {
    static LOCK: OnceLock<File> = OnceLock::new();
    let Some(file) = lock_file() else { return true };
    match file.try_lock() {
        Err(std::fs::TryLockError::WouldBlock) => {
            if !std::env::args().any(|arg| arg == crate::IN_BACKGROUND) {
                open_panel();
            }
            false
        }
        // The lock is gone with the process, whatever ends it.
        _ => LOCK.set(file).is_ok(),
    }
}

/// Opens the panel of the app that has the icon, once the icon is at its place.
pub fn open_panel() {
    tray::call(OPEN_PANEL);
}

fn lock_file() -> Option<File> {
    let folder = std::env::home_dir()?.join("Library/Application Support/LabTether");
    std::fs::create_dir_all(&folder).ok()?;
    let path = folder.join("agent-app.lock");
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .ok()
}

pub fn place(anchor: Option<Anchor>, size: Size<Pixels>, cx: &App) -> Bounds<Pixels> {
    let anchor = anchor.or_else(|| tray::icon_place().map(self::anchor));
    place::under(anchor, size, &tray::screens()).unwrap_or_else(|| Bounds::centered(None, size, cx))
}

pub fn setup_command(setup: &Setup) -> Result<Command, String> {
    let program = std::env::current_exe().map_err(|error| error.to_string())?;
    let folder = setup_folder(&program)
        .filter(|folder| folder.join(INSTALLER).is_file())
        .ok_or("The installer is missing. Download LabTether Agent again.")?;
    Ok(installer(&folder, setup))
}

/// `LabTether Agent.app/Contents/Resources/setup`, seen from the program in `Contents/MacOS`.
fn setup_folder(program: &Path) -> Option<PathBuf> {
    let contents = program.parent()?.parent()?;
    Some(contents.join("Resources/setup"))
}

fn installer(folder: &Path, setup: &Setup) -> Command {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let mut args = vec![
        text(&folder.join(INSTALLER)),
        "--from".to_owned(),
        text(folder),
        "--hub-url".to_owned(),
        setup.hub_url.clone(),
        "--token-file".to_owned(),
        text(&setup.token_file),
    ];
    if !setup.fingerprint.is_empty() {
        args.extend(["--ca-fingerprint".to_owned(), setup.fingerprint.clone()]);
    }
    (PathBuf::from("/bin/bash"), args)
}

/// The agent that is installed on this device. The installer chooses between two folders, and a
/// person can name a third, so the service says which one it is.
pub fn agent_program() -> Option<PathBuf> {
    let service = std::fs::read_to_string(SERVICE).ok()?;
    program_in(&service).filter(|program| program.is_file())
}

fn program_in(service: &str) -> Option<PathBuf> {
    let (_, rest) = service.rsplit_once("exec ")?;
    let (program, _) = rest.split_once('<')?;
    let program = PathBuf::from(program.trim());
    (program.is_absolute() && program.ends_with(AGENT)).then_some(program)
}

actions!(labtether_agent, [Quit, CloseWindow, ShowSettings]);

/// An app without a menu bar of its own gets none of these from macOS.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-,", ShowSettings, None),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &ShowSettings, cx| {
        let is_missing = core::core(cx).read(cx).agent == Agent::Missing;
        let page = if is_missing {
            Page::Setup
        } else {
            Page::Settings
        };
        // The window is busy until the key is dealt with.
        cx.defer(move |cx| core::open_window(page, cx));
    });
    cx.on_action(|_: &CloseWindow, cx| {
        cx.defer(|cx| match cx.active_window() {
            Some(window) => {
                let _ = window.update(cx, |_, window, _| window.remove_window());
            }
            None => tray::close_panel(),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: the app asks for a password and then runs an old program from another folder as
    /// root, or none.
    #[test]
    fn the_service_names_the_program() {
        let service = include_str!("../../../../deploy/launchd/com.labtether.agent.plist");
        let found = program_in(service);
        assert_eq!(
            found,
            Some(PathBuf::from("/usr/local/bin/labtether-agent-rs"))
        );
        let moved = service.replace("/usr/local/bin", "/opt/labtether/bin");
        let found = program_in(&moved);
        assert_eq!(
            found,
            Some(PathBuf::from("/opt/labtether/bin/labtether-agent-rs"))
        );
        assert_eq!(program_in("exec relative/labtether-agent-rs<"), None);
        assert_eq!(program_in("exec /bin/sh<"), None);
    }

    /// Risk: the installer gets an empty fingerprint and refuses, or the token itself, which
    /// every program on the device could read from the list of processes.
    #[test]
    fn the_installer_gets_a_file_and_no_token() {
        let program = Path::new("/Applications/LabTether Agent.app/Contents/MacOS/app");
        let folder = setup_folder(program).unwrap();
        let mut setup = Setup {
            hub_url: "https://192.0.2.10:8443".to_owned(),
            token_file: PathBuf::from("/private/tmp/token"),
            fingerprint: String::new(),
        };
        let inside = "/Applications/LabTether Agent.app/Contents/Resources/setup";
        let (program, args) = installer(&folder, &setup);
        assert_eq!(program, Path::new("/bin/bash"));
        let wanted = [
            &format!("{inside}/install-agent.sh"),
            "--from",
            inside,
            "--hub-url",
            "https://192.0.2.10:8443",
            "--token-file",
            "/private/tmp/token",
        ];
        assert_eq!(args, wanted);
        setup.fingerprint = "ab".repeat(32);
        let (_, args) = installer(&folder, &setup);
        assert_eq!(args[7..], ["--ca-fingerprint".to_owned(), "ab".repeat(32)]);
    }
}
