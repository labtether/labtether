//! The address of each page in a browser, such as `/devices/nas01`.

use labtether_ui_state::{DesktopState, Page};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

const KEPT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// The path of what is on screen.
pub(crate) fn path_of(state: &DesktopState) -> String {
    match (state.active_page, &state.selected_asset_id) {
        (Page::Dashboard, _) => "/".to_owned(),
        (Page::Devices, Some(id)) => format!("/devices/{}", utf8_percent_encode(id, KEPT)),
        (page, _) => format!("/{}", page.slug()),
    }
}

/// Puts what `path` names on screen. An address that LabTether does not know, such as one of
/// 2.0, opens the Dashboard.
pub(crate) fn open(state: &mut DesktopState, path: &str) {
    let mut parts = path.split('/').filter(|part| !part.is_empty());
    let name = parts.next().unwrap_or_default();
    let page = Page::ALL.iter().find(|page| page.slug() == name);
    let page = page.copied().unwrap_or(Page::Dashboard);
    state.select_page(page);
    if page == Page::Devices {
        let id = parts.next().map(percent_decode_str);
        state.select_node(id.and_then(|id| Some(id.decode_utf8().ok()?.into_owned())));
    }
}

/// The title of the browser tab.
#[cfg(target_family = "wasm")]
pub(crate) fn title_of(state: &DesktopState) -> String {
    let selected = match state.active_page {
        Page::Devices => state.selected_asset_id.as_deref(),
        _ => None,
    };
    let device = selected.and_then(|id| state.nodes.iter().find(|n| n.asset_id == id));
    let name = device.map_or(state.active_page.title(), |device| device.name.as_str());
    format!("{name} - LabTether")
}

#[cfg(test)]
mod tests {
    use labtether_ui_state::{DesktopState, Page};

    use super::{open, path_of};

    /// Risk: a reload or a bookmark opens another page or another device than the one that was
    /// on screen.
    #[test]
    fn every_page_comes_back_from_its_address() {
        for page in Page::ALL {
            let mut state = DesktopState::default();
            state.select_page(page);
            let mut again = DesktopState::default();
            open(&mut again, &path_of(&state));
            assert_eq!(again.active_page, page);
        }
        let mut state = DesktopState::default();
        state.select_page(Page::Devices);
        state.select_node(Some("rack 1/nas01".to_owned()));
        let path = path_of(&state);
        assert_eq!(path, "/devices/rack%201%2Fnas01");
        let mut again = DesktopState::default();
        open(&mut again, &path);
        assert_eq!(again.selected_asset_id, state.selected_asset_id);

        open(&mut again, "/no-such-page");
        assert_eq!(again.active_page, Page::Dashboard);
    }
}
