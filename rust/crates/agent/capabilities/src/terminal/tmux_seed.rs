//! Rebuilds a browser terminal's scroll-back, screen, alternate screen, cursor,
//! and terminal modes from tmux `capture-pane` + `display-message` replies.
//!
//! Ported from Go's `internal/agentcore/remoteaccess/tmux_control_seed.go`.

use std::collections::HashMap;
use std::io::Write;

use super::tmux_client::TmuxReply;
use super::tmux_protocol::tmux_quote;

/// History lines kept for sessions started here and seeded on re-attach.
pub const TMUX_HISTORY_LINES: usize = 10_000;
/// Maximum byte size of a single redrawn screen + history seed (8 MiB).
pub const TMUX_SEED_MAX_BYTES: usize = 8 << 20;
/// Number of commands chained in [`tmux_seed_command`].
pub const TMUX_SEED_COMMANDS: usize = 7;
/// Session user option marking a session started by LabTether (`TERM=xterm-256color`).
pub const TMUX_TERM_OPTION: &str = "@labtether-term";

const TMUX_PANE_FORMAT: &str = "w=#{pane_width} h=#{pane_height} cx=#{cursor_x} cy=#{cursor_y} hist=#{history_size} \
alt=#{alternate_on} sx=#{alternate_saved_x} sy=#{alternate_saved_y} cur=#{cursor_flag} ins=#{insert_flag} \
kc=#{keypad_cursor_flag} kp=#{keypad_flag} wrap=#{wrap_flag} m0=#{mouse_standard_flag} m2=#{mouse_button_flag} \
m3=#{mouse_all_flag} msgr=#{mouse_sgr_flag} mutf=#{mouse_utf8_flag} top=#{scroll_region_upper} \
bot=#{scroll_region_lower} bp=#{bracket_paste_flag} term=#{@labtether-term} cmd=#{pane_current_command}";

const SEED_START: &[u8] = b"\x18\x1bc\x1b[3J";

/// Builds the atomic 7-command line that resumes, resizes, inspects, and
/// captures a tmux pane without interleaving pane output.
pub fn tmux_seed_command(pane: &str, cols: usize, rows: usize) -> String {
    let history = TMUX_HISTORY_LINES.to_string();
    [
        format!(
            "refresh-client -A {}",
            tmux_quote(&format!("{pane}:continue"))
        ),
        format!("refresh-client -C {cols}x{rows}"),
        format!(
            "display-message -p -t {pane} {}",
            tmux_quote(TMUX_PANE_FORMAT)
        ),
        format!("capture-pane -p -e -J -t {pane} -S -{history} -E -"),
        format!("capture-pane -p -e -t {pane} -S 0 -E -"),
        format!("capture-pane -p -e -J -t {pane} -S -{history} -E -1"),
        format!("capture-pane -p -e -J -a -q -t {pane} -S - -E -"),
    ]
    .join(" ; ")
}

#[derive(Debug, Clone, Default)]
pub struct TmuxPaneState {
    pub height: i32,
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub history: i32,
    pub alternate: bool,
    pub saved_x: i32,
    pub saved_y: i32,
    pub cursor_shown: bool,
    pub insert: bool,
    pub keypad_cursor: bool,
    pub keypad: bool,
    pub wrap: bool,
    pub mouse_standard: bool,
    pub mouse_button: bool,
    pub mouse_all: bool,
    pub mouse_sgr: bool,
    pub mouse_utf8: bool,
    pub region_top: i32,
    pub region_bottom: i32,
    pub bracket_paste: String,
    pub term: String,
    pub command: String,
}

impl TmuxPaneState {
    pub fn paste_bracketed(&self) -> bool {
        if !self.bracket_paste.is_empty() {
            return self.bracket_paste == "1";
        }
        if self.alternate {
            return false;
        }
        let cmd = self.command.strip_prefix('-').unwrap_or(&self.command);
        matches!(cmd, "zsh" | "fish" | "bash")
    }

    pub fn modes(&self) -> String {
        let mut out = String::new();
        let mut add = |on: bool, seq: &str| {
            if on {
                out.push_str(seq);
            }
        };
        add(!self.cursor_shown, "\x1b[?25l");
        add(self.insert, "\x1b[4h");
        add(self.keypad_cursor, "\x1b[?1h");
        add(self.keypad, "\x1b=");
        add(!self.wrap, "\x1b[?7l");
        add(self.mouse_standard, "\x1b[?1000h");
        add(self.mouse_button, "\x1b[?1002h");
        add(self.mouse_all, "\x1b[?1003h");
        add(self.mouse_utf8, "\x1b[?1005h");
        add(self.mouse_sgr, "\x1b[?1006h");
        add(self.paste_bracketed(), "\x1b[?2004h");
        out
    }
}

pub fn parse_tmux_pane_state(line: &str) -> Result<TmuxPaneState, String> {
    let (head, command) = match line.split_once(" cmd=") {
        Some((h, c)) => (h, c),
        None => (line, ""),
    };
    let mut values: HashMap<&str, &str> = HashMap::new();
    for field in head.split_whitespace() {
        let (k, v) = field.split_once('=').unwrap_or((field, ""));
        values.insert(k, v);
    }
    let number = |key: &str| -> i32 {
        values
            .get(key)
            .and_then(|v| v.parse::<u32>().ok())
            .and_then(|n| i32::try_from(n).ok())
            .unwrap_or(-1)
    };
    let on = |key: &str| values.get(key).copied() == Some("1");
    let width = number("w");
    let height = number("h");
    let cursor_x = number("cx");
    let cursor_y = number("cy");
    let history = number("hist");
    if width <= 0 || height <= 0 || cursor_x < 0 || cursor_y < 0 || history < 0 {
        return Err(format!("unreadable tmux pane state {line:?}"));
    }
    Ok(TmuxPaneState {
        height,
        cursor_x,
        cursor_y,
        history,
        alternate: on("alt"),
        saved_x: number("sx"),
        saved_y: number("sy"),
        cursor_shown: values.get("cur").copied() != Some("0"),
        insert: on("ins"),
        keypad_cursor: on("kc"),
        keypad: on("kp"),
        wrap: values.get("wrap").copied() != Some("0"),
        mouse_standard: on("m0"),
        mouse_button: on("m2"),
        mouse_all: on("m3"),
        mouse_sgr: on("msgr"),
        mouse_utf8: on("mutf"),
        region_top: number("top"),
        region_bottom: number("bot"),
        bracket_paste: values.get("bp").copied().unwrap_or("").to_owned(),
        term: values.get("term").copied().unwrap_or("").to_owned(),
        command: command.to_owned(),
    })
}

/// The four `capture-pane` views produced by [`tmux_seed_command`].
#[derive(Debug, Default)]
pub struct TmuxSeedViews {
    pub flow: Vec<Vec<u8>>,
    pub rows: Vec<Vec<u8>>,
    pub history: Vec<Vec<u8>>,
    pub saved: Vec<Vec<u8>>,
}

/// Extracts pane state and capture views from the 7-block seed reply.
pub fn tmux_seed_views_from_reply(
    mut reply: TmuxReply,
) -> Result<(TmuxPaneState, TmuxSeedViews), String> {
    reply.err()?;
    if reply.blocks.len() != TMUX_SEED_COMMANDS {
        return Err(format!(
            "tmux answered {} of {} commands",
            reply.blocks.len(),
            TMUX_SEED_COMMANDS
        ));
    }
    let state = parse_tmux_pane_state(&reply.first(2))?;
    let saved = reply.blocks.pop().unwrap_or_default();
    let history = reply.blocks.pop().unwrap_or_default();
    let rows = reply.blocks.pop().unwrap_or_default();
    let flow = reply.blocks.pop().unwrap_or_default();
    Ok((
        state,
        TmuxSeedViews {
            flow,
            rows,
            history,
            saved,
        },
    ))
}

/// Renders the ANSI byte sequence to synchronize a `cols x rows` browser
/// terminal with `state` and `views`.
pub fn render_tmux_seed(
    state: &TmuxPaneState,
    views: &TmuxSeedViews,
    cols: i32,
    rows: i32,
) -> Vec<u8> {
    let mut out = SEED_START.to_vec();
    let history_rows = state.history.min(TMUX_HISTORY_LINES as i32);
    let mut top = history_rows - (history_rows + state.height - rows).max(0);
    let place = |top_val: i32, x: i32, y: i32, buf: &mut Vec<u8>| {
        let row = (top_val + y).max(0).min(rows - 1) + 1;
        let col = x.max(0).min(cols - 1) + 1;
        let _ = write!(buf, "\x1b[{row};{col}H");
    };

    if !state.alternate {
        append_seed_flow(&mut out, &views.flow);
    } else {
        if state.history > 0 {
            let combined: Vec<&[u8]> = views
                .history
                .iter()
                .chain(views.saved.iter())
                .map(Vec::as_slice)
                .collect();
            append_seed_flow_slices(&mut out, &combined);
        } else {
            append_seed_flow(&mut out, &views.saved);
        }
        if state.saved_x >= 0 && state.saved_y >= 0 && state.saved_y < state.height {
            place(top, state.saved_x, state.saved_y, &mut out);
        }
        out.extend_from_slice(b"\x1b[?1049h\x1b)0");
        top = 0;
        for (y, row) in views.rows.iter().enumerate() {
            if y as i32 >= rows {
                break;
            }
            let _ = write!(out, "\x1b[{};1H", y + 1);
            out.extend_from_slice(row);
        }
        out.push(0x0f);
    }
    out.extend_from_slice(b"\x1b[0m");
    if state.region_top >= 0
        && state.region_bottom > state.region_top
        && (state.region_top > 0 || state.region_bottom < state.height - 1)
    {
        let _ = write!(
            out,
            "\x1b[{};{}r",
            state.region_top + 1,
            state.region_bottom + 1
        );
    }
    place(top, state.cursor_x, state.cursor_y, &mut out);
    out.extend_from_slice(state.modes().as_bytes());
    out
}

fn append_seed_flow(out: &mut Vec<u8>, lines: &[Vec<u8>]) {
    let slices: Vec<&[u8]> = lines.iter().map(Vec::as_slice).collect();
    append_seed_flow_slices(out, &slices);
}

fn append_seed_flow_slices(out: &mut Vec<u8>, lines: &[&[u8]]) {
    let mut size = 0usize;
    let mut first = lines.len();
    while first > 0 && size + lines[first - 1].len() + 2 <= TMUX_SEED_MAX_BYTES {
        first -= 1;
        size += lines[first].len() + 2;
    }
    let mut background: Option<Vec<u8>> = None;
    for (i, line) in lines.iter().enumerate() {
        if i >= first {
            if i > first {
                if background.is_some() {
                    out.extend_from_slice(b"\x1b[49m");
                }
                out.extend_from_slice(b"\r\n");
            }
            if let Some(bg) = &background {
                out.extend_from_slice(bg);
            }
            out.extend_from_slice(line);
        }
        background = seed_background(background, line);
    }
}

fn seed_background(mut current: Option<Vec<u8>>, mut line: &[u8]) -> Option<Vec<u8>> {
    loop {
        let Some(start) = line.windows(2).position(|w| w == b"\x1b[") else {
            return current;
        };
        line = &line[start + 2..];
        let mut end = 0;
        while end < line.len() && !(0x40..=0x7e).contains(&line[end]) {
            end += 1;
        }
        if end == line.len() {
            return current;
        }
        if line[end] == b'm' {
            current = seed_background_after_sgr(current, &line[..end]);
        }
        line = &line[end + 1..];
    }
}

fn seed_background_after_sgr(mut current: Option<Vec<u8>>, params: &[u8]) -> Option<Vec<u8>> {
    if params.is_empty() {
        return None;
    }
    let fields: Vec<&[u8]> = params.split(|&b| b == b';').collect();
    let mut i = 0;
    while i < fields.len() {
        let code = match fields[i].iter().position(|&b| b == b':') {
            Some(pos) => &fields[i][..pos],
            None => fields[i],
        };
        let Ok(n) = std::str::from_utf8(code)
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or(())
        else {
            i += 1;
            continue;
        };
        let mut extended = 0usize;
        if matches!(n, 38 | 48 | 58) && code.len() == fields[i].len() && i + 1 < fields.len() {
            extended = match fields[i + 1] {
                b"5" => 2,
                b"2" => 4,
                _ => 0,
            };
            extended = extended.min(fields.len() - 1 - i);
        }
        if n == 0 || n == 49 {
            current = None;
        } else if (40..=47).contains(&n) || (100..=107).contains(&n) || n == 48 {
            let mut seq = Vec::from(&b"\x1b["[..]);
            for (offset, field) in fields[i..=i + extended].iter().enumerate() {
                if offset > 0 {
                    seq.push(b';');
                }
                seq.extend_from_slice(field);
            }
            seq.push(b'm');
            current = Some(seq);
        }
        i += 1 + extended;
    }
    current
}
