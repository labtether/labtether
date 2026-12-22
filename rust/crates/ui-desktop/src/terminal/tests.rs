//! Terminals with a stand-in for the Hub: what a person sees, types and clicks.

use std::sync::{Arc, Mutex};

use alacritty_terminal::term::TermMode;
use gpui::{ClipboardItem, Entity, Keystroke, Modifiers, TestAppContext, VisualTestContext};
use labtether_client_core::NodeSummary;
use labtether_ui_kit::{terminal_color, theme};
use labtether_ui_state::forms::FormRequest;
use labtether_ui_state::{DesktopState, HubAction, NodeRecord, Page};
use tokio::sync::mpsc;

use super::TerminalRequest;
use super::keys::{self, Mouse};
use super::screen::{GridSize, Phase, Picture, Screen, SelectionType, Spot};
use crate::keybindings::register_keybindings;
use crate::{DesktopShell, PlatformServices, Watch};

fn screen(columns: u16, rows: u16) -> (Screen, mpsc::Sender<Vec<u8>>, mpsc::Receiver<Vec<u8>>) {
    let (input, typed) = mpsc::channel(8);
    let mut screen = Screen::new(GridSize::new(columns, rows), input.downgrade());
    screen.phase = Phase::Open;
    (screen, input, typed)
}

fn at(column: u16, row: u16, right_half: bool) -> Spot {
    Spot {
        column,
        row,
        right_half,
    }
}

/// Risk: a program that asks the terminal something waits for ever, or one on a device reads or
/// changes the clipboard of the person.
#[test]
fn programs_get_answers_but_not_the_clipboard() {
    let (mut screen, _input, mut typed) = screen(20, 4);
    screen.feed(b"ab\x1b[6n");
    assert_eq!(typed.try_recv().unwrap(), b"\x1b[1;3R");
    screen.feed(b"\x1b]52;c;c2VjcmV0\x07\x1b]52;c;?\x07");
    assert!(typed.try_recv().is_err());
}

/// Risk: colours are wrong, letters land in the wrong cell after a wide character, or a
/// selection copies something else than it shows.
#[test]
fn a_picture_shows_colours_wide_characters_and_the_selection() {
    let (mut screen, _input, _typed) = screen(20, 4);
    screen.feed("\x1b[31mred\x1b[0m \x1b[7m\u{65e5}x\x1b[0m\r\nplain".as_bytes());
    let mut picture = Picture::default();
    screen.draw(true, &mut picture);
    let letters: Vec<_> = picture
        .letters
        .iter()
        .take(5)
        .map(|letter| (letter.character, letter.at.column, letter.color))
        .collect();
    let (red, below) = (terminal_color(1), theme().sunk);
    let expected = [
        ('r', 0, red),
        ('e', 1, red),
        ('d', 2, red),
        ('\u{65e5}', 4, below),
        ('x', 6, below),
    ];
    assert_eq!(letters, expected);
    // The three reversed cells are one block.
    let (area, color) = picture.fills[0];
    assert_eq!((area.column, area.width, color), (4, 3, theme().text));

    screen.select_from(SelectionType::Simple, at(1, 0, false));
    screen.select_to(at(2, 1, true));
    assert_eq!(screen.selected_text().unwrap(), "ed \u{65e5}x\npla");
}

/// Risk: arrows, Ctrl keys or Tab do nothing in a shell or in full-screen programs.
#[test]
fn keys_become_what_programs_expect() {
    let key =
        |name: &'static str, mode| keys::encode(&Keystroke::parse(name).unwrap(), mode, false);
    let plain = TermMode::empty();
    for (name, bytes) in [
        ("ctrl-c", &b"\x03"[..]),
        ("ctrl-r", b"\x12"),
        ("ctrl-space", b"\0"),
        ("tab", b"\t"),
        ("shift-tab", b"\x1b[Z"),
        ("escape", b"\x1b"),
        ("enter", b"\r"),
        ("backspace", b"\x7f"),
        ("up", b"\x1b[A"),
        ("ctrl-right", b"\x1b[1;5C"),
        ("delete", b"\x1b[3~"),
        ("f1", b"\x1bOP"),
        ("f12", b"\x1b[24~"),
    ] {
        assert_eq!(key(name, plain).as_deref(), Some(bytes), "{name}");
    }
    let up = key("up", TermMode::APP_CURSOR);
    assert_eq!(up.as_deref(), Some(&b"\x1bOA"[..]));
    // Text comes from the system's text input, which knows the keyboard.
    assert_eq!(key("a", plain), None);
    assert_eq!(key("cmd-c", plain), None);
}

/// Risk: a shell runs a pasted line before a person has read it, although it asked to be told
/// where the text ends, because the text itself says that it ends.
#[test]
fn pasted_text_cannot_end_the_paste() {
    let mode = TermMode::BRACKETED_PASTE;
    assert_eq!(
        keys::pasted("a\r\nb\x1b[201~\nrm", mode),
        b"\x1b[200~a\rb[201~\rrm\x1b[201~"
    );
    assert_eq!(keys::pasted("a\nb", TermMode::empty()), b"a\rb");
}

/// Risk: a click in a program such as `htop` lands one cell off, or the mouse sends text to a
/// shell that did not ask for it.
#[test]
fn the_mouse_speaks_only_to_programs_that_ask() {
    let click = |mode| keys::mouse(Mouse::Down(0), at(4, 2, false), Modifiers::none(), mode);
    let asked = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
    assert_eq!(click(asked).as_deref(), Some(&b"\x1b[<0;5;3M"[..]));
    assert_eq!(click(TermMode::empty()), None);
}

#[derive(Default)]
struct FakeHub {
    opened: Mutex<Vec<TerminalRequest>>,
}

impl PlatformServices for FakeHub {
    fn request_refresh(&self) {}
    fn run(&self, _: HubAction) {}
    fn submit(&self, _: u64, _: FormRequest) {}
    fn watch(&self, _: Watch) {}

    fn open_terminal(&self, request: TerminalRequest) {
        request.shared.screen().phase = Phase::Open;
        self.opened.lock().unwrap().push(request);
    }
}

fn device(name: &str, connected: bool, feature: &str) -> NodeRecord {
    let summary = NodeSummary {
        asset_id: format!("node-{name}"),
        name: name.to_owned(),
        status: "online".to_owned(),
        platform: "linux".to_owned(),
        capabilities: vec![feature.to_owned()],
        last_seen_unix: 1_797_781_735,
    };
    NodeRecord {
        connected,
        ..NodeRecord::from(summary)
    }
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("nothing on screen is called `{selector}`"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn mount(cx: &mut TestAppContext) -> (Entity<DesktopShell>, Arc<FakeHub>, &mut VisualTestContext) {
    cx.update(register_keybindings);
    let mut state = DesktopState::default();
    assert!(state.configure_settings("https://hub01:8443", true));
    state.mark_connected(1_797_781_740);
    state.lists_loaded = true;
    state.set_nodes(vec![
        device("nas01", true, "terminal"),
        device("nas02", false, "terminal"),
        device("nas03", true, "files"),
    ]);
    let hub = Arc::new(FakeHub::default());
    let services = Arc::clone(&hub);
    let (_, updates) = mpsc::unbounded_channel();
    let (view, cx) = cx.add_window_view(|window, cx| {
        DesktopShell::with_services(state, services, updates, window, cx)
    });
    // Focus moves only in an active window.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    click(cx, "nav-terminal");
    (view, hub, cx)
}

/// Everything that was typed into the first terminal since the last look.
fn typed(hub: &FakeHub) -> Vec<u8> {
    let input = &mut hub.opened.lock().unwrap()[0].input;
    std::iter::from_fn(|| input.try_recv().ok())
        .flatten()
        .collect()
}

/// Risk: a device is offered that cannot open a terminal, or keys that are shortcuts of the
/// window elsewhere never reach the shell.
#[gpui::test]
fn a_person_opens_a_terminal_and_every_key_goes_to_the_shell(cx: &mut TestAppContext) {
    let (view, hub, cx) = mount(cx);
    assert!(cx.debug_bounds("terminal-on-node-nas02").is_none());
    assert!(cx.debug_bounds("terminal-on-node-nas03").is_none());
    click(cx, "terminal-on-node-nas01");
    assert_eq!(hub.opened.lock().unwrap()[0].asset_id, "node-nas01");

    cx.simulate_input("ls -l");
    cx.simulate_keystrokes("enter ctrl-r ctrl-k ctrl-1 ctrl-f tab shift-tab escape");
    assert_eq!(typed(&hub), b"ls -l\r\x12\x0b\x06\t\x1b[Z\x1b");
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.state().active_page, Page::Terminal);
        assert!(!shell.state().palette.open);
    });

    cx.write_to_clipboard(ClipboardItem::new_string("uptime\n".to_owned()));
    let mac = cfg!(target_os = "macos");
    cx.simulate_keystrokes(if mac { "cmd-v" } else { "ctrl-shift-v" });
    assert_eq!(typed(&hub), b"uptime\r");
    // Copying works with a selection, and does not interrupt the program.
    let request = |run: fn(&TerminalRequest)| run(&hub.opened.lock().unwrap()[0]);
    request(|request| {
        let mut screen = request.shared.screen();
        screen.feed(b"nas01:~#");
        screen.select_from(SelectionType::Simple, at(0, 0, false));
        screen.select_to(at(4, 0, true));
    });
    cx.simulate_keystrokes(if mac { "cmd-c" } else { "ctrl-shift-c" });
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("nas01"));
    assert!(typed(&hub).is_empty());

    // The search opens above the terminal, and the keyboard comes back.
    cx.simulate_keystrokes(if mac { "cmd-k" } else { "ctrl-shift-k" });
    view.read_with(cx, |shell, _| assert!(shell.state().palette.open));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.simulate_input("w");
    assert_eq!(typed(&hub), b"w");
    // The same after another page.
    click(cx, "nav-devices");
    cx.simulate_input("x");
    click(cx, "nav-terminal");
    cx.simulate_input("y");
    assert_eq!(typed(&hub), b"y");
}

/// Risk: a closed tab leaves its shell running on the device, or an ended terminal still looks
/// open.
#[gpui::test]
fn a_closed_tab_ends_its_shell_and_an_ended_one_says_so(cx: &mut TestAppContext) {
    let (_view, hub, cx) = mount(cx);
    click(cx, "terminal-on-node-nas01");
    assert!(cx.debug_bounds("terminal-state").is_none());
    hub.opened.lock().unwrap()[0].end("The device disconnected.");
    cx.run_until_parked();
    assert!(cx.debug_bounds("terminal-state").is_some());
    cx.simulate_input("x");
    assert!(typed(&hub).is_empty());

    click(cx, "terminal-reopen");
    assert!(cx.debug_bounds("terminal-state").is_none());
    assert_eq!(hub.opened.lock().unwrap().len(), 2);
    let is_open = |place: usize| !hub.opened.lock().unwrap()[place].input.is_closed();
    assert!(!is_open(0) && is_open(1));
    click(cx, "terminal-close-1");
    assert!(!is_open(1));
    assert!(cx.debug_bounds("terminal-on-node-nas01").is_some());
}

/// Risk: a terminal draws all day although its shell does nothing, or output is not drawn.
#[gpui::test]
fn only_output_draws(cx: &mut TestAppContext) {
    let (view, hub, cx) = mount(cx);
    click(cx, "terminal-on-node-nas01");
    let terminal = view.read_with(cx, |shell, _| {
        shell.terminals.shown().map(|tab| tab.view.clone()).unwrap()
    });
    let draws = Arc::new(Mutex::new(0));
    let seen = Arc::clone(&draws);
    let _watch = cx.update(|_, cx| cx.observe(&terminal, move |_, _| *seen.lock().unwrap() += 1));
    let wait = |cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(30));
        cx.run_until_parked();
    };
    wait(cx);
    assert_eq!(*draws.lock().unwrap(), 0);
    for _ in 0..50 {
        let opened = hub.opened.lock().unwrap();
        opened[0].shared.screen().feed(b"line\r\n");
        opened[0].shared.changed.notify_one();
    }
    wait(cx);
    // Once at the first line, and once for what came while that was drawn.
    assert_eq!(*draws.lock().unwrap(), 2);
}
