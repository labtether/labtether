//! GPUI desktop shell for LabTether wired to `labtether-ui-state` and `labtether-ui-kit`.

use gpui::{Context, IntoElement, ParentElement, Render, Styled, Window, div, px};
use labtether_ui_kit::{DARK_PALETTE, to_gpui_rgb};
use labtether_ui_state::{ConnectionState, DesktopState, Page};

pub struct DesktopShell {
    state: DesktopState,
}

impl DesktopShell {
    pub fn new(state: DesktopState) -> Self {
        Self { state }
    }

    fn status_label(&self) -> String {
        match &self.state.connection {
            ConnectionState::Disconnected => "Offline".to_owned(),
            ConnectionState::Connecting => "Connecting".to_owned(),
            ConnectionState::Connected => "Online".to_owned(),
            ConnectionState::Reconnecting { delay_secs, .. } => {
                format!("Reconnecting in {delay_secs}s")
            }
        }
    }
}

impl Render for DesktopShell {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = DARK_PALETTE;
        let active_title = self.state.active_page.title();
        let status = self.status_label();
        let node_count = self.state.nodes.len();

        div()
            .flex()
            .flex_row()
            .size_full()
            .bg(to_gpui_rgb(palette.canvas))
            .text_color(to_gpui_rgb(palette.text_primary))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(200.0))
                    .p(px(16.0))
                    .gap(px(8.0))
                    .bg(to_gpui_rgb(palette.panel))
                    .child("LabTether")
                    .children(Page::ALL.into_iter().map(|page| {
                        let text = if page == self.state.active_page {
                            palette.text_primary
                        } else {
                            palette.text_secondary
                        };
                        div().text_color(to_gpui_rgb(text)).child(page.title())
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .p(px(24.0))
                    .gap(px(12.0))
                    .child(active_title)
                    .child(
                        div()
                            .text_color(to_gpui_rgb(palette.text_secondary))
                            .child(format!("Hub: {status} | Devices: {node_count}")),
                    ),
            )
    }
}
