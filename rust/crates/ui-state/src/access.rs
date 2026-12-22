//! Pure GPUI-free state models for Terminal, Files, Remote View, and Logs.

use std::collections::VecDeque;

use crate::rows::{RowFilter, Rows};

pub const DEFAULT_TERMINAL_MAX_LINES: usize = 2_000;
pub const DEFAULT_LOG_MAX_ROWS: usize = 10_000;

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
    pub asset_id: String,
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
            Self::Warn => "Warnings and errors",
            Self::Error => "Errors",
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

/// What the Logs page shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogFilter {
    pub level: LogLevelFilter,
    /// Text that a row must hold in its device, source or message.
    pub query: String,
}

impl LogFilter {
    pub fn is_active(&self) -> bool {
        self.level != LogLevelFilter::All || !self.query.trim().is_empty()
    }
}

impl RowFilter<LogRow> for LogFilter {
    fn shows(&self, row: &LogRow) -> bool {
        let query = self.query.trim();
        self.level.matches(&row.level)
            && (query.is_empty()
                || [&row.asset_name, &row.source, &row.message]
                    .into_iter()
                    .any(|text| contains_ignoring_case(text, query)))
    }
}

/// Whether `text` holds `needle`, no matter the case.
pub(crate) fn contains_ignoring_case(text: &str, needle: &str) -> bool {
    if needle.is_ascii() {
        // The usual case, without a copy of every line.
        let (text, needle) = (text.as_bytes(), needle.as_bytes());
        return needle.is_empty()
            || text
                .windows(needle.len())
                .any(|part| part.eq_ignore_ascii_case(needle));
    }
    text.to_lowercase().contains(&needle.to_lowercase())
}

/// Log lines, newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogStreamState {
    rows: Rows<LogRow, LogFilter>,
    max_rows: usize,
    /// When a person stopped the list from moving.
    pub paused_unix: Option<i64>,
}

impl Default for LogStreamState {
    fn default() -> Self {
        Self::new(DEFAULT_LOG_MAX_ROWS)
    }
}

impl LogStreamState {
    pub fn new(max_rows: usize) -> Self {
        Self {
            rows: Rows::default(),
            max_rows,
            paused_unix: None,
        }
    }

    pub const fn is_paused(&self) -> bool {
        self.paused_unix.is_some()
    }

    pub const fn rows(&self) -> &Rows<LogRow, LogFilter> {
        &self.rows
    }

    /// Replaces the lines, unless a person paused them. Keeps the newest when there are too many.
    pub fn set_rows(&mut self, mut rows: Vec<LogRow>) {
        if self.is_paused() {
            return;
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.recorded_unix));
        rows.truncate(self.max_rows);
        self.rows.set_items(rows);
    }

    pub fn set_level(&mut self, level: LogLevelFilter) {
        let query = self.rows.filter().query.clone();
        self.rows.set_filter(LogFilter { level, query });
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        let (level, query) = (self.rows.filter().level, query.into());
        self.rows.set_filter(LogFilter { level, query });
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessState {
    pub terminal: TerminalBuffer,
    pub files: FileBrowserState,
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

    /// Risk: the warning filter drops errors, a paused list moves, or the lines grow without end.
    #[test]
    fn logs_filter_pause_and_bound() {
        let line = |id: &str, level: &str, unix: i64| LogRow {
            id: id.into(),
            level: level.into(),
            message: format!("Message {id}"),
            recorded_unix: unix,
            ..Default::default()
        };
        fn ids(logs: &LogStreamState) -> Vec<&str> {
            logs.rows().shown().map(|row| row.id.as_str()).collect()
        }
        let mut logs = LogStreamState::new(3);
        logs.set_rows(vec![
            line("1", "info", 1),
            line("2", "warn", 2),
            line("3", "error", 3),
            line("4", "info", 4),
        ]);
        assert_eq!(ids(&logs), ["4", "3", "2"]);
        logs.set_level(LogLevelFilter::Warn);
        assert_eq!(ids(&logs), ["3", "2"]);
        logs.set_level(LogLevelFilter::Error);
        assert_eq!(ids(&logs), ["3"]);
        logs.set_level(LogLevelFilter::All);
        logs.set_query(" MESSAGE 2 ");
        assert_eq!(ids(&logs), ["2"]);
        logs.paused_unix = Some(1);
        logs.set_rows(vec![line("5", "error", 5)]);
        assert_eq!(logs.rows().len(), 3);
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
