//! Pure GPUI-free state machine for the desktop command palette.

use crate::{NodeSummary, Page};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteTarget {
    Page(Page),
    Device(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteEntry {
    pub id: String,
    pub label: String,
    pub category: &'static str,
    pub detail: String,
    pub target: PaletteTarget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteUiEvent {
    Open,
    Close,
    SetQuery(String),
    MoveSelection(isize),
    Select(PaletteTarget),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandPaletteState {
    pub open: bool,
    pub query: String,
    pub selected_index: usize,
}

impl CommandPaletteState {
    pub fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected_index = 0;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.selected_index = 0;
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
    }

    pub fn clamp_selection(&mut self, item_count: usize) {
        if item_count == 0 {
            self.selected_index = 0;
        } else if self.selected_index >= item_count {
            self.selected_index = item_count - 1;
        }
    }

    /// Moves selection by `delta`, wrapping around `0..item_count`.
    pub fn move_selection(&mut self, delta: isize, item_count: usize) {
        if item_count == 0 {
            self.selected_index = 0;
            return;
        }
        let len = item_count as i128;
        let current = self.selected_index.min(item_count - 1) as i128;
        let next = (current + delta as i128).rem_euclid(len);
        self.selected_index = next as usize;
    }

    pub fn filter_entries(&self, pages: &[Page], nodes: &[NodeSummary]) -> Vec<PaletteEntry> {
        let query: Vec<char> = self
            .query
            .trim()
            .chars()
            .flat_map(char::to_lowercase)
            .collect();

        if query.is_empty() {
            let mut entries: Vec<PaletteEntry> = pages.iter().copied().map(page_entry).collect();
            entries.extend(nodes.iter().filter_map(device_entry));
            return entries;
        }

        let mut ranked = Vec::new();
        for &page in pages {
            if let Some((tier, primary, secondary)) = match_score(&query, page.title()) {
                let entry = page_entry(page);
                let label_lower = entry.label.to_lowercase();
                ranked.push(((tier, 0_u8, primary, secondary, 0_u8, label_lower), entry));
            }
        }
        for node in nodes {
            let Some(entry) = device_entry(node) else {
                continue;
            };
            if let Some((tier, field_rank, primary, secondary)) = match_device(&query, node) {
                let label_lower = entry.label.to_lowercase();
                ranked.push((
                    (tier, field_rank, primary, secondary, 1_u8, label_lower),
                    entry,
                ));
            }
        }
        ranked.sort_by(|(a_key, a_entry), (b_key, b_entry)| {
            a_key.cmp(b_key).then_with(|| a_entry.id.cmp(&b_entry.id))
        });
        ranked.into_iter().map(|(_, entry)| entry).collect()
    }

    pub fn confirm_selection(&self, entries: &[PaletteEntry]) -> Option<PaletteTarget> {
        if !self.open || entries.is_empty() {
            return None;
        }
        let idx = self.selected_index.min(entries.len() - 1);
        Some(entries[idx].target.clone())
    }

    /// Applies a UI event, returning the chosen target when a selection is confirmed.
    pub fn apply_event(
        &mut self,
        event: PaletteUiEvent,
        pages: &[Page],
        nodes: &[NodeSummary],
    ) -> Option<PaletteTarget> {
        match event {
            PaletteUiEvent::Open => {
                self.open();
                None
            }
            PaletteUiEvent::Close => {
                self.close();
                None
            }
            PaletteUiEvent::SetQuery(query) => {
                self.set_query(query);
                let count = self.filter_entries(pages, nodes).len();
                self.clamp_selection(count);
                None
            }
            PaletteUiEvent::MoveSelection(delta) => {
                if self.open {
                    let count = self.filter_entries(pages, nodes).len();
                    self.move_selection(delta, count);
                }
                None
            }
            PaletteUiEvent::Select(target) => {
                self.close();
                Some(target)
            }
        }
    }
}

fn page_entry(page: Page) -> PaletteEntry {
    PaletteEntry {
        id: format!("page-{}", page_slug(page)),
        label: page.title().to_owned(),
        category: "Page",
        detail: String::new(),
        target: PaletteTarget::Page(page),
    }
}

fn device_entry(node: &NodeSummary) -> Option<PaletteEntry> {
    let asset_id = node.asset_id.trim();
    if asset_id.is_empty() {
        return None;
    }
    let name = node.name.trim();
    let label = if name.is_empty() {
        asset_id.to_owned()
    } else {
        name.to_owned()
    };
    let status = node_status_label(&node.status);
    let platform = node.platform.trim();
    let detail = if platform.is_empty() {
        status.to_owned()
    } else {
        format!("{platform} | {status}")
    };
    Some(PaletteEntry {
        id: format!("device-{asset_id}"),
        label,
        category: "Device",
        detail,
        target: PaletteTarget::Device(asset_id.to_owned()),
    })
}

fn node_status_label(status: &str) -> &'static str {
    match status.trim().to_ascii_lowercase().as_str() {
        "online" | "healthy" => "Online",
        "degraded" | "warning" | "warn" => "Degraded",
        _ => "Offline",
    }
}

fn page_slug(page: Page) -> &'static str {
    match page {
        Page::Dashboard => "dashboard",
        Page::Devices => "devices",
        Page::Topology => "topology",
        Page::Services => "services",
        Page::Containers => "containers",
        Page::Terminal => "terminal",
        Page::Files => "files",
        Page::RemoteView => "remote-view",
        Page::Logs => "logs",
        Page::Alerts => "alerts",
        Page::Actions => "actions",
        Page::Webhooks => "webhooks",
        Page::Schedules => "schedules",
        Page::Groups => "groups",
        Page::Health => "health",
        Page::Users => "users",
        Page::Security => "security",
        Page::AuditLog => "audit-log",
        Page::Settings => "settings",
    }
}

fn match_device(query: &[char], node: &NodeSummary) -> Option<(u8, u8, usize, usize)> {
    let fields = [
        (0_u8, node.name.as_str()),
        (1_u8, node.asset_id.as_str()),
        (2_u8, node.platform.as_str()),
    ];
    fields
        .into_iter()
        .filter_map(|(field_rank, text)| {
            match_score(query, text)
                .map(|(tier, primary, secondary)| (tier, field_rank, primary, secondary))
        })
        .min()
}

fn match_score(query: &[char], text: &str) -> Option<(u8, usize, usize)> {
    let haystack: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    if haystack == query {
        return Some((0, 0, haystack.len()));
    }
    if haystack.starts_with(query) {
        return Some((1, 0, haystack.len()));
    }
    if let Some(pos) = haystack
        .windows(query.len())
        .position(|window| window == query)
    {
        return Some((2, pos, haystack.len()));
    }
    subsequence_span(query, &haystack).map(|(first, span)| (3, span, first))
}

fn subsequence_span(needle: &[char], haystack: &[char]) -> Option<(usize, usize)> {
    let mut needle_idx = 0;
    let mut first = 0;
    for (idx, ch) in haystack.iter().enumerate() {
        if *ch == needle[needle_idx] {
            if needle_idx == 0 {
                first = idx;
            }
            needle_idx += 1;
            if needle_idx == needle.len() {
                return Some((first, idx - first));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{CommandPaletteState, PaletteTarget, PaletteUiEvent};
    use crate::{NodeSummary, Page};

    fn node(asset_id: &str, name: &str, status: &str, platform: &str) -> NodeSummary {
        NodeSummary {
            asset_id: asset_id.to_owned(),
            name: name.to_owned(),
            status: status.to_owned(),
            platform: platform.to_owned(),
            capabilities: Vec::new(),
            last_seen_unix: 1,
        }
    }

    fn sample_nodes() -> Vec<NodeSummary> {
        vec![
            node("asset-db-01", "db-host-01", "online", "linux"),
            node("asset-web-02", "web-host-02", "degraded", "linux"),
            node("asset-mac-01", "build-mac-01", "offline", "macos"),
            node("   ", "blank-id-node", "online", "linux"),
        ]
    }

    /// Risk: case-sensitive or substring-only filtering prevents jumping quickly to pages
    /// and devices by partial name, asset ID, or platform, or leaks blank asset IDs.
    #[test]
    fn filter_entries_supports_case_insensitive_fuzzy_and_skips_blank_ids() {
        let nodes = sample_nodes();
        let mut state = CommandPaletteState::default();
        state.open();

        let all = state.filter_entries(&Page::ALL, &nodes);
        assert_eq!(all.len(), Page::ALL.len() + 3);
        assert_eq!(all[0].category, "Page");
        assert_eq!(all[0].id, "page-dashboard");
        assert_eq!(all[Page::ALL.len()].category, "Device");
        assert_eq!(all[Page::ALL.len()].detail, "linux | Online");
        assert!(!all.iter().any(|entry| entry.label == "blank-id-node"));

        state.set_query("dsh");
        let fuzzy_page = state.filter_entries(&Page::ALL, &nodes);
        assert!(
            fuzzy_page
                .iter()
                .any(|entry| entry.target == PaletteTarget::Page(Page::Dashboard))
        );

        state.set_query("HOST-02");
        let host_match = state.filter_entries(&Page::ALL, &nodes);
        assert_eq!(host_match.len(), 1);
        assert_eq!(host_match[0].id, "device-asset-web-02");
        assert_eq!(
            host_match[0].target,
            PaletteTarget::Device("asset-web-02".to_owned())
        );

        state.set_query("MACOS");
        let platform_match = state.filter_entries(&Page::ALL, &nodes);
        assert_eq!(platform_match.len(), 1);
        assert_eq!(
            platform_match[0].target,
            PaletteTarget::Device("asset-mac-01".to_owned())
        );

        state.set_query("ASSET-DB-01");
        let id_match = state.filter_entries(&Page::ALL, &nodes);
        assert_eq!(id_match.len(), 1);
        assert_eq!(
            id_match[0].target,
            PaletteTarget::Device("asset-db-01".to_owned())
        );

        state.set_query("no-such-item-xyz");
        assert!(state.filter_entries(&Page::ALL, &nodes).is_empty());
    }

    /// Risk: stale `selected_index` after narrowing a query or broken keyboard wrap-around
    /// leaves no row highlighted or confirms an unintended entry.
    #[test]
    fn selection_wraps_and_clamps_when_query_narrows() {
        let nodes = sample_nodes();
        let mut state = CommandPaletteState::default();
        state.open();

        state.move_selection(-1, 4);
        assert_eq!(state.selected_index, 3);
        state.move_selection(1, 4);
        assert_eq!(state.selected_index, 0);
        state.move_selection(2, 4);
        assert_eq!(state.selected_index, 2);

        state.selected_index = 10;
        let narrowed = state.apply_event(
            PaletteUiEvent::SetQuery("host-0".to_owned()),
            &Page::ALL,
            &nodes,
        );
        assert!(narrowed.is_none());
        let entries = state.filter_entries(&Page::ALL, &nodes);
        assert_eq!(entries.len(), 2);
        assert_eq!(state.selected_index, 1);
        assert_eq!(
            state.confirm_selection(&entries),
            Some(PaletteTarget::Device("asset-web-02".to_owned()))
        );

        state.apply_event(
            PaletteUiEvent::SetQuery("no-match-zzz".to_owned()),
            &Page::ALL,
            &nodes,
        );
        assert_eq!(state.selected_index, 0);
        assert!(state.confirm_selection(&[]).is_none());
    }

    /// Risk: leftover query text or selection index across open/close cycles causes the
    /// palette to reopen with stale filters or confirm while hidden.
    #[test]
    fn open_close_and_select_reset_query_and_selection() {
        let nodes = sample_nodes();
        let mut state = CommandPaletteState::default();
        let pages = [Page::Dashboard, Page::Devices];

        state.open();
        state.set_query("dev");
        state.selected_index = 3;
        let entries = state.filter_entries(&pages, &nodes);

        state.close();
        assert!(!state.open);
        assert!(state.query.is_empty());
        assert_eq!(state.selected_index, 0);
        assert!(state.confirm_selection(&entries).is_none());

        state.query = "stale".to_owned();
        state.selected_index = 4;
        state.open();
        assert!(state.open);
        assert!(state.query.is_empty());
        assert_eq!(state.selected_index, 0);

        let target = PaletteTarget::Page(Page::Devices);
        let picked = state.apply_event(PaletteUiEvent::Select(target.clone()), &pages, &nodes);
        assert_eq!(picked, Some(target));
        assert!(!state.open);
        assert!(state.query.is_empty());
        assert_eq!(state.selected_index, 0);
    }
}
