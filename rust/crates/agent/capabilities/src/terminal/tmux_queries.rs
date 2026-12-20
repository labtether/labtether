//! Strips terminal query escape sequences (cursor position, device attributes,
//! colors, mode state, DECRQSS, XTGETTCAP) from tmux control-mode output so
//! only tmux answers them and the browser terminal does not inject duplicate
//! responses as typed text.
//!
//! Ported from Go's `internal/agentcore/remoteaccess/tmux_control_queries.go`.

const ESC_BYTE: u8 = 0x1b;
const QUERY_MAX_CSI_BYTES: usize = 64;
const QUERY_MAX_STRING_BYTES: usize = 256;
const QUERY_MAX_REQUEST_BYTES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum QueryState {
    #[default]
    Ground,
    Escape,
    Csi,
    Osc,
    OscEscape,
    Dcs,
    Request,
    RequestEscape,
}

/// Stateful streaming escape-sequence filter that holds unfinished sequences
/// across read boundaries.
#[derive(Debug, Default)]
pub struct TerminalQueryFilter {
    state: QueryState,
    held: Vec<u8>,
}

impl TerminalQueryFilter {
    pub fn reset(&mut self) {
        self.state = QueryState::Ground;
        self.held.clear();
    }

    /// Appends `data` to `dst` with terminal query sequences removed.
    pub fn apply(&mut self, dst: &mut Vec<u8>, mut data: &[u8]) {
        while !data.is_empty() {
            if self.state == QueryState::Ground {
                let Some(esc) = data.iter().position(|&b| b == ESC_BYTE) else {
                    dst.extend_from_slice(data);
                    return;
                };
                dst.extend_from_slice(&data[..esc]);
                data = &data[esc + 1..];
                self.begin();
                continue;
            }
            let c = data[0];
            data = &data[1..];
            self.step(dst, c);
        }
    }

    fn begin(&mut self) {
        self.held.clear();
        self.held.push(ESC_BYTE);
        self.state = QueryState::Escape;
    }

    fn pass(&mut self, dst: &mut Vec<u8>) {
        dst.extend_from_slice(&self.held);
        self.reset();
    }

    fn step(&mut self, dst: &mut Vec<u8>, c: u8) {
        match self.state {
            QueryState::Ground => {}
            QueryState::Escape => match c {
                b'[' => {
                    self.state = QueryState::Csi;
                    self.held.push(c);
                }
                b']' => {
                    self.state = QueryState::Osc;
                    self.held.push(c);
                }
                b'P' => {
                    self.state = QueryState::Dcs;
                    self.held.push(c);
                }
                ESC_BYTE => {
                    dst.extend_from_slice(&self.held);
                    self.begin();
                }
                _ => {
                    self.held.push(c);
                    self.pass(dst);
                }
            },
            QueryState::Csi => {
                if c == ESC_BYTE {
                    dst.extend_from_slice(&self.held);
                    self.begin();
                } else if (0x40..=0x7e).contains(&c) {
                    self.held.push(c);
                    if is_terminal_query_csi(&self.held) {
                        self.reset();
                    } else {
                        self.pass(dst);
                    }
                } else if !(0x20..=0x7e).contains(&c) || self.held.len() >= QUERY_MAX_CSI_BYTES {
                    self.held.push(c);
                    self.pass(dst);
                } else {
                    self.held.push(c);
                }
            }
            QueryState::Osc => {
                if c == 0x07 {
                    self.end_osc(dst, &[c]);
                } else if c == ESC_BYTE {
                    self.state = QueryState::OscEscape;
                } else if self.held.len() >= QUERY_MAX_STRING_BYTES {
                    self.held.push(c);
                    self.pass(dst);
                } else {
                    self.held.push(c);
                }
            }
            QueryState::OscEscape => {
                if c == b'\\' {
                    self.end_osc(dst, &[ESC_BYTE, c]);
                } else {
                    dst.extend_from_slice(&self.held);
                    self.begin();
                    self.step(dst, c);
                }
            }
            QueryState::Dcs => {
                if c == ESC_BYTE {
                    dst.extend_from_slice(&self.held);
                    self.begin();
                    return;
                }
                self.held.push(c);
                if self.held.len() < 4 {
                    return;
                }
                // DECRQSS (ESC P $ q) and XTGETTCAP (ESC P + q) ask for a setting.
                if self.held[3] == b'q' && (self.held[2] == b'$' || self.held[2] == b'+') {
                    self.state = QueryState::Request;
                } else {
                    self.pass(dst);
                }
            }
            QueryState::Request => {
                if c == ESC_BYTE {
                    self.state = QueryState::RequestEscape;
                } else if self.held.len() >= QUERY_MAX_REQUEST_BYTES {
                    self.held.push(c);
                    self.pass(dst);
                } else {
                    self.held.push(c);
                }
            }
            QueryState::RequestEscape => {
                if c == b'\\' {
                    self.reset();
                } else {
                    self.begin();
                    self.step(dst, c);
                }
            }
        }
    }

    fn end_osc(&mut self, dst: &mut Vec<u8>, terminator: &[u8]) {
        if is_terminal_query_osc(&self.held[2..]) {
            self.reset();
            return;
        }
        self.held.extend_from_slice(terminator);
        self.pass(dst);
    }
}

/// Reports whether a complete CSI sequence asks the terminal for a report.
pub fn is_terminal_query_csi(seq: &[u8]) -> bool {
    if seq.len() < 3 {
        return false;
    }
    let final_byte = seq[seq.len() - 1];
    let mut body = &seq[2..seq.len() - 1];
    let prefix = if !body.is_empty() && (b'<'..=b'?').contains(&body[0]) {
        let p = body[0];
        body = &body[1..];
        p
    } else {
        0
    };
    let mut param_end = body.len();
    while param_end > 0 && (0x20..=0x2f).contains(&body[param_end - 1]) {
        param_end -= 1;
    }
    let params = &body[..param_end];
    let intermediates = &body[param_end..];

    match final_byte {
        b'c' => intermediates.is_empty(),
        b'n' => intermediates.is_empty() && prefix != b'>',
        b'p' => intermediates == b"$",
        b'q' => prefix == b'>' && intermediates.is_empty(),
        b'u' => prefix == b'?' && intermediates.is_empty(),
        b't' => {
            if prefix != 0 || !intermediates.is_empty() {
                return false;
            }
            let first = match params.iter().position(|&b| b == b';') {
                Some(idx) => &params[..idx],
                None => params,
            };
            matches!(
                first,
                b"11" | b"13" | b"14" | b"15" | b"16" | b"18" | b"19" | b"20" | b"21"
            )
        }
        _ => false,
    }
}

/// Reports whether an OSC payload asks for a color or clipboard value (`?`).
pub fn is_terminal_query_osc(payload: &[u8]) -> bool {
    let mut parts = payload.split(|&b| b == b';');
    let Some(first) = parts.next() else {
        return false;
    };
    let valid = matches!(
        first,
        b"4" | b"5"
            | b"10"
            | b"11"
            | b"12"
            | b"13"
            | b"14"
            | b"15"
            | b"16"
            | b"17"
            | b"18"
            | b"19"
            | b"52"
    );
    if !valid {
        return false;
    }
    parts.any(|field| field == b"?")
}
