//! Pure GPUI-free state models for Terminal, Files, Remote View, and Logs.

use std::collections::VecDeque;

pub const DEFAULT_TERMINAL_MAX_LINES: usize = 2_000;
pub const DEFAULT_LOG_MAX_ROWS: usize = 2_000;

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub modified_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileBreadcrumb {
    pub label: String,
    pub path: String,
}

/// Normalizes a POSIX path rooted at `/`, clamping `..` at `/` and failing closed on NUL bytes.
pub fn normalize_posix_path(raw: &str) -> String {
    if raw.contains('\0') {
        return "/".into();
    }
    let mut parts = Vec::new();
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let _ = parts.pop();
            }
            name => parts.push(name),
        }
    }
    if parts.is_empty() {
        "/".into()
    } else {
        format!("/{}", parts.join("/"))
    }
}

/// Returns the normalized parent directory of `path`, clamped at `/`.
pub fn safe_parent_path(path: &str) -> String {
    match normalize_posix_path(path).rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((parent, _)) => parent.into(),
    }
}

pub fn format_byte_size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 30 => format!("{:.1} GiB", b as f64 / (1_u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.1} MiB", b as f64 / (1_u64 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.1} KiB", b as f64 / (1_u64 << 10) as f64),
        b => format!("{b} B"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileBrowserState {
    pub asset_id: Option<String>,
    pub current_path: String,
    pub entries: Vec<FileEntry>,
    pub selected_path: Option<String>,
}

impl Default for FileBrowserState {
    fn default() -> Self {
        Self {
            asset_id: None,
            current_path: "/".into(),
            entries: Vec::new(),
            selected_path: None,
        }
    }
}

impl FileBrowserState {
    pub fn can_go_parent(&self) -> bool {
        normalize_posix_path(&self.current_path) != "/"
    }

    pub fn set_path(&mut self, path: impl AsRef<str>) {
        let next = normalize_posix_path(path.as_ref());
        if self.current_path != next {
            self.current_path = next;
            self.selected_path = None;
        }
    }

    pub fn navigate_parent(&mut self) -> bool {
        let parent = safe_parent_path(&self.current_path);
        let changed = parent != self.current_path;
        if changed {
            self.set_path(parent);
        }
        changed
    }

    pub fn set_entries(&mut self, mut entries: Vec<FileEntry>) {
        entries
            .iter_mut()
            .for_each(|e| e.path = normalize_posix_path(&e.path));
        entries.sort_by(|a, b| (!a.is_dir, &a.name, &a.path).cmp(&(!b.is_dir, &b.name, &b.path)));
        self.entries = entries;
        if self.selected_entry().is_none() {
            self.selected_path = None;
        }
    }

    pub fn select_entry(&mut self, path: Option<String>) -> bool {
        let Some(raw) = path else {
            self.selected_path = None;
            return true;
        };
        let next = normalize_posix_path(&raw);
        let exists = self.entries.iter().any(|e| e.path == next);
        if exists {
            self.selected_path = Some(next);
        }
        exists
    }

    pub fn selected_entry(&self) -> Option<&FileEntry> {
        let sel = self.selected_path.as_deref()?;
        self.entries.iter().find(|e| e.path == sel)
    }

    pub fn breadcrumbs(&self) -> Vec<FileBreadcrumb> {
        let mut out = vec![FileBreadcrumb {
            label: "/".into(),
            path: "/".into(),
        }];
        let mut cur = String::new();
        for seg in normalize_posix_path(&self.current_path).split('/') {
            if !seg.is_empty() {
                cur = format!("{cur}/{seg}");
                out.push(FileBreadcrumb {
                    label: seg.into(),
                    path: cur.clone(),
                });
            }
        }
        out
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
pub struct LogRow {
    pub id: String,
    pub asset_name: String,
    pub source: String,
    pub level: String,
    pub message: String,
    pub recorded_unix: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LogLevelFilter {
    #[default]
    All,
    Warn,
    Error,
}

impl LogLevelFilter {
    pub const ALL: [LogLevelFilter; 3] = [Self::All, Self::Warn, Self::Error];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Warn => "Warn",
            Self::Error => "Error",
        }
    }

    /// Returns true when `level` meets the filter threshold (`Warn` includes warn and error).
    pub fn matches(self, level: &str) -> bool {
        let n = level.trim().to_ascii_lowercase();
        let err = matches!(n.as_str(), "error" | "err" | "fatal" | "critical" | "crit");
        match self {
            Self::All => true,
            Self::Warn => err || matches!(n.as_str(), "warn" | "warning"),
            Self::Error => err,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogStreamState {
    rows: VecDeque<LogRow>,
    max_rows: usize,
    pub paused: bool,
    pub level_filter: LogLevelFilter,
}

impl Default for LogStreamState {
    fn default() -> Self {
        Self::new(DEFAULT_LOG_MAX_ROWS)
    }
}

impl LogStreamState {
    pub fn new(max_rows: usize) -> Self {
        Self {
            rows: VecDeque::new(),
            max_rows,
            paused: false,
            level_filter: LogLevelFilter::All,
        }
    }

    pub fn rows(&self) -> &VecDeque<LogRow> {
        &self.rows
    }

    pub fn push_row(&mut self, row: LogRow) -> bool {
        !self.paused && push_bounded(&mut self.rows, self.max_rows, row)
    }

    pub fn clear(&mut self) {
        self.rows.clear();
    }

    pub fn filtered_rows(&self) -> Vec<&LogRow> {
        self.rows
            .iter()
            .filter(|r| self.level_filter.matches(&r.level))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccessUiEvent {
    SelectTerminalSession(Option<String>),
    ClearTerminal,
    ReconnectTerminal,
    NavigateParentDir,
    NavigatePath(String),
    SelectFile(String),
    OpenDirectory(String),
    DownloadFile(String),
    OpenRemoteConsole {
        asset_id: String,
        protocol: RemoteProtocol,
    },
    DisconnectRemoteConsole,
    SetLogLevelFilter(LogLevelFilter),
    ToggleLogsPaused,
    ClearLogs,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessState {
    pub terminal: TerminalBuffer,
    pub files: FileBrowserState,
    pub remote: RemoteViewState,
    pub logs: LogStreamState,
}

impl AccessState {
    /// Applies local state changes; returns `false` for live I/O events or missing targets.
    pub fn apply_event(&mut self, event: AccessUiEvent) -> bool {
        use AccessUiEvent::*;
        match event {
            SelectTerminalSession(id) => return self.terminal.select_session(id),
            ClearTerminal => self.terminal.clear(),
            ReconnectTerminal | DownloadFile(_) => return false,
            NavigateParentDir => return self.files.navigate_parent(),
            NavigatePath(p) | OpenDirectory(p) => self.files.set_path(p),
            SelectFile(p) => return self.files.select_entry(Some(p)),
            OpenRemoteConsole { asset_id, protocol } => {
                return self.remote.open_console(&asset_id, protocol);
            }
            DisconnectRemoteConsole => return self.remote.disconnect(),
            SetLogLevelFilter(f) => self.logs.level_filter = f,
            ToggleLogsPaused => self.logs.paused = !self.logs.paused,
            ClearLogs => self.logs.clear(),
        }
        true
    }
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

    /// Risk: `..` segments or NUL bytes escape `/` or leave stale selection.
    #[test]
    fn files_clamp_parent_and_sort() {
        let fe = |n: &str, p: &str, d: bool| FileEntry {
            name: n.into(),
            path: p.into(),
            is_dir: d,
            ..Default::default()
        };
        assert_eq!(normalize_posix_path("/../../etc"), "/etc");
        assert_eq!(normalize_posix_path("/srv/\0x"), "/");
        assert_eq!(safe_parent_path("/"), "/");
        assert_eq!(safe_parent_path("/srv/data/../logs/"), "/srv");
        let mut f = FileBrowserState::default();
        assert!(!f.navigate_parent());
        f.set_path("/srv/data");
        assert_eq!(f.breadcrumbs().len(), 3);
        f.set_entries(vec![
            fe("a.txt", "/srv/data/a.txt", false),
            fe("dir", "/srv/data/dir", true),
        ]);
        assert!(f.entries[0].is_dir && f.select_entry(Some("/srv/data/a.txt".into())));
        f.set_entries(vec![fe("dir", "/srv/data/dir", true)]);
        assert!(f.selected_path.is_none() && f.navigate_parent() && f.current_path == "/srv");
        assert!(f.navigate_parent() && f.current_path == "/" && !f.navigate_parent());
    }

    /// Risk: Warn filter drops errors, pause misses freezing rows, or log grows unbounded.
    #[test]
    fn logs_filter_pause_and_bound() {
        let lr = |id: &str, level: &str| LogRow {
            id: id.into(),
            level: level.into(),
            ..Default::default()
        };
        fn ids(s: &LogStreamState) -> Vec<&str> {
            s.filtered_rows().iter().map(|r| r.id.as_str()).collect()
        }
        let mut l = LogStreamState::new(3);
        assert!(l.push_row(lr("1", "info")) && l.push_row(lr("2", "warn")));
        assert!(l.push_row(lr("3", "error")) && l.push_row(lr("4", "info")));
        l.level_filter = LogLevelFilter::Warn;
        assert_eq!(ids(&l), ["2", "3"]);
        l.level_filter = LogLevelFilter::Error;
        assert_eq!(ids(&l), ["3"]);
        l.paused = true;
        assert!(!l.push_row(lr("5", "error")) && l.rows().len() == 3);
        l.paused = false;
        assert!(l.push_row(lr("6", "error")) && ids(&l) == ["3", "6"]);
        l.clear();
        assert!(l.rows().is_empty());
    }

    /// Risk: stale remote consoles stay active after removal or events fail to apply.
    #[test]
    fn remote_and_apply_event_validate_targets() {
        use AccessUiEvent::*;
        let mut st = AccessState::default();
        st.remote.set_sessions(vec![RemoteSessionSummary {
            asset_id: "pve01".into(),
            asset_name: "pve01".into(),
            protocol: RemoteProtocol::Spice,
            status: "connected".into(),
            resolution: "1920x1080".into(),
        }]);
        assert!(!st.remote.open_console("pve01", RemoteProtocol::Vnc));
        assert!(st.apply_event(OpenRemoteConsole {
            asset_id: "pve01".into(),
            protocol: RemoteProtocol::Spice,
        }));
        assert!(st.remote.is_connected() && st.apply_event(DisconnectRemoteConsole));
        assert!(st.remote.active_session().is_none() && !st.apply_event(ReconnectTerminal));
        st.remote.open_console("pve01", RemoteProtocol::Spice);
        st.remote.set_sessions(Vec::new());
        assert!(st.remote.active_session().is_none());
    }
}
