//! Pure GPUI-free state models for Terminal and Remote View.

use std::collections::VecDeque;

use crate::files::FilesState;
use crate::logs::LogStreamState;

pub const DEFAULT_TERMINAL_MAX_LINES: usize = 2_000;

fn push_bounded<T>(buf: &mut VecDeque<T>, max: usize, item: T) -> bool {
    if max == 0 {
        return false;
    }
    if buf.len() >= max {
        buf.pop_front();
    }
    buf.push_back(item);
    true
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalSessionSummary {
    pub session_id: String,
    pub asset_id: String,
    pub asset_name: String,
    pub shell: String,
    pub status: String,
    pub started_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalBuffer {
    pub sessions: Vec<TerminalSessionSummary>,
    pub active_session_id: Option<String>,
    lines: VecDeque<String>,
    max_lines: usize,
}

impl Default for TerminalBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_TERMINAL_MAX_LINES)
    }
}

impl TerminalBuffer {
    pub fn new(max_lines: usize) -> Self {
        Self {
            sessions: Vec::new(),
            active_session_id: None,
            lines: VecDeque::new(),
            max_lines,
        }
    }

    pub fn lines(&self) -> &VecDeque<String> {
        &self.lines
    }

    pub fn set_sessions(&mut self, mut sessions: Vec<TerminalSessionSummary>) {
        sessions
            .sort_by(|a, b| (&a.asset_name, &a.session_id).cmp(&(&b.asset_name, &b.session_id)));
        self.sessions = sessions;
        if self.active_session().is_none() {
            self.active_session_id = None;
            self.clear();
        }
    }

    /// Selects an existing session, clearing buffered output when switching to a different one.
    pub fn select_session(&mut self, session_id: Option<String>) -> bool {
        let Some(id) = session_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
        else {
            self.active_session_id = None;
            self.clear();
            return true;
        };
        if !self.sessions.iter().any(|s| s.session_id == id) {
            return false;
        }
        if self.active_session_id.as_deref() != Some(id.as_str()) {
            self.active_session_id = Some(id);
            self.clear();
        }
        true
    }

    pub fn active_session(&self) -> Option<&TerminalSessionSummary> {
        let id = self.active_session_id.as_deref()?;
        self.sessions.iter().find(|s| s.session_id == id)
    }

    pub fn append_line(&mut self, line: impl Into<String>) {
        push_bounded(&mut self.lines, self.max_lines, line.into());
    }

    pub fn append_chunk(&mut self, chunk: &str) {
        chunk.lines().for_each(|l| self.append_line(l));
    }

    pub fn clear(&mut self) {
        self.lines.clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RemoteProtocol {
    Vnc,
    Rdp,
    Spice,
}

impl RemoteProtocol {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Vnc => "VNC",
            Self::Rdp => "RDP",
            Self::Spice => "SPICE",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSessionSummary {
    pub asset_id: String,
    pub asset_name: String,
    pub protocol: RemoteProtocol,
    pub status: String,
    pub resolution: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteViewState {
    pub sessions: Vec<RemoteSessionSummary>,
    pub active_asset_id: Option<String>,
    pub active_protocol: Option<RemoteProtocol>,
}

impl RemoteViewState {
    pub fn set_sessions(&mut self, mut sessions: Vec<RemoteSessionSummary>) {
        sessions.sort_by(|a, b| {
            (&a.asset_name, &a.asset_id, a.protocol).cmp(&(&b.asset_name, &b.asset_id, b.protocol))
        });
        self.sessions = sessions;
        if self.active_session().is_none() {
            self.disconnect();
        }
    }

    pub fn active_session(&self) -> Option<&RemoteSessionSummary> {
        let (id, p) = self.active_asset_id.as_deref().zip(self.active_protocol)?;
        self.sessions
            .iter()
            .find(|s| s.asset_id == id && s.protocol == p)
    }

    pub fn open_console(&mut self, asset_id: &str, protocol: RemoteProtocol) -> bool {
        let ok = self
            .sessions
            .iter()
            .any(|s| s.asset_id == asset_id && s.protocol == protocol);
        if ok {
            self.active_asset_id = Some(asset_id.into());
            self.active_protocol = Some(protocol);
        }
        ok
    }

    pub fn disconnect(&mut self) -> bool {
        self.active_protocol = None;
        self.active_asset_id.take().is_some()
    }

    pub fn is_connected(&self) -> bool {
        self.active_session().is_some_and(|s| {
            matches!(
                s.status.trim().to_ascii_lowercase().as_str(),
                "connected" | "online" | "active"
            )
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessState {
    pub terminal: TerminalBuffer,
    pub files: FilesState,
    pub remote: RemoteViewState,
    pub logs: LogStreamState,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: unbounded terminal history exhausts memory or leaks output across sessions.
    #[test]
    fn terminal_bounds_and_isolates_sessions() {
        let mk = |id: &str, name: &str| TerminalSessionSummary {
            session_id: id.into(),
            asset_name: name.into(),
            ..Default::default()
        };
        let mut b = TerminalBuffer::new(3);
        b.set_sessions(vec![mk("s2", "pve01"), mk("s1", "nas01")]);
        assert!(!b.select_session(Some("x".into())) && b.select_session(Some("s1".into())));
        b.append_chunk("a\r\nb\nc\nd\n");
        assert!(b.lines().iter().eq(["b", "c", "d"]));
        assert!(b.select_session(Some("s1".into())) && b.lines().len() == 3);
        assert!(b.select_session(Some("s2".into())) && b.lines().is_empty());
        b.set_sessions(vec![mk("s1", "nas01")]);
        assert!(b.active_session().is_none() && TerminalBuffer::new(0).lines().is_empty());
    }

    /// Risk: stale remote consoles stay active after their device is gone.
    #[test]
    fn remote_console_closes_when_its_device_is_gone() {
        let mut remote = RemoteViewState::default();
        remote.set_sessions(vec![RemoteSessionSummary {
            asset_id: "pve01".into(),
            asset_name: "pve01".into(),
            protocol: RemoteProtocol::Spice,
            status: "connected".into(),
            resolution: "1920x1080".into(),
        }]);
        assert!(!remote.open_console("pve01", RemoteProtocol::Vnc));
        assert!(remote.open_console("pve01", RemoteProtocol::Spice) && remote.is_connected());
        remote.set_sessions(Vec::new());
        assert!(remote.active_session().is_none());
    }
}
