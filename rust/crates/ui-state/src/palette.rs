//! Pure GPUI-free state machine for the desktop command palette.

use crate::status::{DeviceStatus, platform_label};
use crate::{NodeRecord, Page};

/// How many devices the palette lists. Typing one more letter is faster than reading further.
const MAX_DEVICES: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteTarget {
    Page(Page),
    Device(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteEntry {
    pub id: String,
    pub label: String,
    /// Heading above the first row of its kind.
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
    /// What matches the query, best first.
    pub entries: Vec<PaletteEntry>,
}

impl CommandPaletteState {
    pub fn open(&mut self) {
        self.close();
        self.open = true;
    }

    pub fn close(&mut self) {
        *self = Self::default();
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

    /// Looks up the entries again, after typing or when the devices changed.
    pub fn refresh(&mut self, pages: &[Page], nodes: &[NodeRecord]) {
        if self.open {
            self.entries = find_entries(&self.query, pages, nodes);
            let last = self.entries.len().saturating_sub(1);
            self.selected_index = self.selected_index.min(last);
        }
    }

    /// The marked entry, which Enter opens.
    pub fn chosen(&self) -> Option<&PaletteEntry> {
        self.entries.get(self.selected_index)
    }

    /// Applies a UI event, returning the chosen target when a selection is confirmed.
    pub fn apply_event(
        &mut self,
        event: PaletteUiEvent,
        pages: &[Page],
        nodes: &[NodeRecord],
    ) -> Option<PaletteTarget> {
        match event {
            PaletteUiEvent::Open => {
                self.open();
                self.refresh(pages, nodes);
            }
            PaletteUiEvent::Close => self.close(),
            PaletteUiEvent::SetQuery(query) => {
                self.query = query;
                self.selected_index = 0;
                self.refresh(pages, nodes);
            }
            PaletteUiEvent::MoveSelection(delta) => {
                self.move_selection(delta, self.entries.len());
            }
            PaletteUiEvent::Select(target) => {
                self.close();
                return Some(target);
            }
        }
        None
    }
}

enum Query<'a> {
    Ascii(&'a [u8]),
    Unicode(Vec<char>),
}

fn find_entries(query: &str, pages: &[Page], nodes: &[NodeRecord]) -> Vec<PaletteEntry> {
    let trimmed = query.trim();
    let devices = nodes.iter().filter(|node| !node.asset_id.trim().is_empty());
    if trimmed.is_empty() {
        // Pages are one click away in the sidebar; devices are why a person opens this.
        // The list of devices already has problems first.
        let mut entries: Vec<_> = devices.take(MAX_DEVICES).map(device_entry).collect();
        entries.extend(pages.iter().copied().map(page_entry));
        return entries;
    }
    let lowered_ascii;
    let parsed = if trimmed.is_ascii() {
        lowered_ascii = trimmed.to_ascii_lowercase();
        Query::Ascii(lowered_ascii.as_bytes())
    } else {
        Query::Unicode(trimmed.chars().flat_map(char::to_lowercase).collect())
    };
    let mut ranked: Vec<_> = pages
        .iter()
        .filter_map(|&page| {
            let (tier, primary, secondary) = match_score(&parsed, page.title())?;
            Some(((tier, 0, primary, secondary), Found::Page(page)))
        })
        .chain(devices.filter_map(|node| Some((match_device(&parsed, node)?, Found::Device(node)))))
        .collect();
    ranked.sort_by(|(a_score, a), (b_score, b)| {
        a_score.cmp(b_score).then_with(|| a.name().cmp(&b.name()))
    });
    ranked.truncate(MAX_DEVICES);
    ranked.into_iter().map(|(_, found)| found.entry()).collect()
}

/// A match, before it is written out.
enum Found<'a> {
    Page(Page),
    Device(&'a NodeRecord),
}

impl Found<'_> {
    /// Pages come before devices that match equally well.
    fn name(&self) -> (bool, &str, &str) {
        match self {
            Self::Page(page) => (false, page.title(), ""),
            Self::Device(node) => (true, node.name.trim(), &node.asset_id),
        }
    }

    fn entry(&self) -> PaletteEntry {
        match self {
            Self::Page(page) => page_entry(*page),
            Self::Device(node) => device_entry(node),
        }
    }
}

fn page_entry(page: Page) -> PaletteEntry {
    PaletteEntry {
        id: format!("page-{}", page.slug()),
        label: page.title().to_owned(),
        category: "Pages",
        detail: String::new(),
        target: PaletteTarget::Page(page),
    }
}

fn device_entry(node: &NodeRecord) -> PaletteEntry {
    let asset_id = node.asset_id.trim();
    let name = node.name.trim();
    let label = if name.is_empty() {
        asset_id.to_owned()
    } else {
        name.to_owned()
    };
    let status = DeviceStatus::parse(&node.status);
    let platform = platform_label(&node.platform);
    let detail = match (platform.is_empty(), status.is_problem()) {
        (_, false) => platform,
        (true, true) => status.label().to_owned(),
        (false, true) => format!("{platform} \u{b7} {}", status.label()),
    };
    PaletteEntry {
        id: format!("device-{asset_id}"),
        label,
        category: "Devices",
        detail,
        target: PaletteTarget::Device(asset_id.to_owned()),
    }
}

fn match_device(query: &Query<'_>, node: &NodeRecord) -> Option<(u8, u8, usize, usize)> {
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

fn match_score(query: &Query<'_>, text: &str) -> Option<(u8, usize, usize)> {
    if let Query::Ascii(q) = query
        && text.is_ascii()
    {
        return match_score_ascii(q, text.as_bytes());
    }
    let query_chars: Vec<char>;
    let q: &[char] = match query {
        Query::Unicode(chars) => chars,
        Query::Ascii(bytes) => {
            query_chars = bytes.iter().map(|&b| b as char).collect();
            &query_chars
        }
    };
    let haystack: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    if haystack == q {
        return Some((0, 0, haystack.len()));
    }
    if haystack.starts_with(q) {
        return Some((1, 0, haystack.len()));
    }
    if let Some(pos) = haystack.windows(q.len()).position(|window| window == q) {
        return Some((2, pos, haystack.len()));
    }
    subsequence_span(q, &haystack).map(|(first, span)| (3, span, first))
}

fn match_score_ascii(query: &[u8], hay: &[u8]) -> Option<(u8, usize, usize)> {
    if hay.len() < query.len() {
        return None;
    }
    if hay.len() == query.len() && hay.eq_ignore_ascii_case(query) {
        return Some((0, 0, hay.len()));
    }
    if hay[..query.len()].eq_ignore_ascii_case(query) {
        return Some((1, 0, hay.len()));
    }
    let first = query[0];
    let rest = &query[1..];
    for pos in 1..=(hay.len() - query.len()) {
        if hay[pos].eq_ignore_ascii_case(&first)
            && hay[pos + 1..pos + query.len()].eq_ignore_ascii_case(rest)
        {
            return Some((2, pos, hay.len()));
        }
    }
    let mut needle_idx = 0;
    let mut first_pos = 0;
    for (idx, &b) in hay.iter().enumerate() {
        if b.to_ascii_lowercase() == query[needle_idx] {
            if needle_idx == 0 {
                first_pos = idx;
            }
            needle_idx += 1;
            if needle_idx == query.len() {
                return Some((3, idx - first_pos, first_pos));
            }
        }
    }
    None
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
    use super::{CommandPaletteState, PaletteEntry, PaletteTarget, PaletteUiEvent};
    use crate::{NodeRecord, NodeSummary, Page};

    fn node(asset_id: &str, name: &str, status: &str, platform: &str) -> NodeRecord {
        NodeSummary {
            asset_id: asset_id.to_owned(),
            name: name.to_owned(),
            status: status.to_owned(),
            platform: platform.to_owned(),
            capabilities: Vec::new(),
            last_seen_unix: 1,
        }
        .into()
    }

    /// Problems first, as `DesktopState` keeps them.
    fn sample_nodes() -> Vec<NodeRecord> {
        vec![
            node("asset-mac-01", "build-mac-01", "offline", "macos"),
            node("asset-web-02", "web-host-02", "degraded", "linux"),
            node("   ", "blank-id-node", "online", "linux"),
            node("asset-db-01", "db-host-01", "online", "linux"),
        ]
    }

    fn typed(state: &mut CommandPaletteState, query: &str) -> Vec<PaletteEntry> {
        let event = PaletteUiEvent::SetQuery(query.to_owned());
        assert!(
            state
                .apply_event(event, &Page::ALL, &sample_nodes())
                .is_none()
        );
        state.entries.clone()
    }

    /// Risk: case-sensitive or substring-only filtering prevents jumping quickly to pages
    /// and devices by partial name, asset ID, or platform, or leaks blank asset IDs.
    #[test]
    fn typing_finds_pages_and_devices_by_any_part_and_skips_blank_ids() {
        let mut state = CommandPaletteState::default();
        state.apply_event(PaletteUiEvent::Open, &Page::ALL, &sample_nodes());
        let all = state.entries.clone();
        assert_eq!(all.len(), Page::ALL.len() + 3);
        assert_eq!(all[1].label, "web-host-02");
        assert_eq!(all[1].detail, "Linux \u{b7} Degraded");
        assert_eq!(all[2].detail, "Linux");
        assert_eq!(all[3].id, "page-dashboard");
        assert!(!all.iter().any(|entry| entry.label == "blank-id-node"));

        let dashboard = PaletteTarget::Page(Page::Dashboard);
        assert!(
            typed(&mut state, "dsh")
                .iter()
                .any(|e| e.target == dashboard)
        );
        for (query, asset_id) in [
            ("HOST-02", "asset-web-02"),
            ("MACOS", "asset-mac-01"),
            ("ASSET-DB-01", "asset-db-01"),
        ] {
            let found = typed(&mut state, query);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].target, PaletteTarget::Device(asset_id.to_owned()));
        }
        assert!(typed(&mut state, "no-such-item-xyz").is_empty());
        assert!(state.chosen().is_none());
    }

    /// Risk: Enter opens an entry that is not marked, after typing or after moving past the end.
    #[test]
    fn selection_wraps_and_starts_again_when_the_query_changes() {
        let mut state = CommandPaletteState::default();
        state.open();
        assert_eq!(typed(&mut state, "host-0").len(), 2);
        let moved = |state: &mut CommandPaletteState, by| {
            state.apply_event(PaletteUiEvent::MoveSelection(by), &[], &[]);
            state.selected_index
        };
        assert_eq!(moved(&mut state, -1), 1);
        assert_eq!(moved(&mut state, 1), 0);
        assert_eq!(moved(&mut state, 1), 1);
        assert_eq!(state.chosen().unwrap().label, "web-host-02");
        typed(&mut state, "host-02");
        assert_eq!(state.selected_index, 0);
    }

    /// Risk: the palette opens again with old text, or answers Enter while it is hidden.
    #[test]
    fn closing_and_choosing_clear_the_palette() {
        let mut state = CommandPaletteState::default();
        state.open();
        typed(&mut state, "dev");
        state.close();
        assert!(!state.open && state.query.is_empty() && state.chosen().is_none());

        state.open();
        let target = PaletteTarget::Page(Page::Devices);
        let picked = state.apply_event(PaletteUiEvent::Select(target.clone()), &[], &[]);
        assert_eq!(picked, Some(target));
        assert!(!state.open && state.query.is_empty());
    }
}
