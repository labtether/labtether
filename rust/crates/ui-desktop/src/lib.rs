//! GPUI desktop shell for LabTether wired to `labtether-ui-state` and `labtether-ui-kit`.

use gpui::{Context, IntoElement, ParentElement, Render, Styled, Window, div, px};
use labtether_ui_kit::{DARK_PALETTE, to_gpui_rgb};
use labtether_ui_state::{ConnectionState, DesktopState, Page};

pub struct DesktopShell {
    state: DesktopState,
    #[cfg(test)]
    render_count: usize,
}

impl DesktopShell {
    pub fn new(state: DesktopState) -> Self {
        Self {
            state,
            #[cfg(test)]
            render_count: 0,
        }
    }

    pub fn state(&self) -> &DesktopState {
        &self.state
    }

    pub fn update_state(&mut self, update: impl FnOnce(&mut DesktopState), cx: &mut Context<Self>) {
        update(&mut self.state);
        cx.notify();
    }

    pub fn status_label(&self) -> String {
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
        #[cfg(test)]
        {
            self.render_count = self.render_count.saturating_add(1);
        }

        let palette = DARK_PALETTE;
        let active_title = self.state.active_page.title();
        let status = self.status_label();
        let node_count = self.state.nodes.len();
        let device_rows: Vec<String> = if self.state.active_page == Page::Devices {
            self.state
                .filtered_nodes()
                .into_iter()
                .map(|node| format!("{} ({})", node.name, node.status))
                .collect()
        } else {
            Vec::new()
        };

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
                    )
                    .children(device_rows.into_iter().map(|row| {
                        div()
                            .p(px(8.0))
                            .bg(to_gpui_rgb(palette.panel))
                            .text_color(to_gpui_rgb(palette.text_primary))
                            .child(row)
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;
    use labtether_client_core::NodeSummary;
    use labtether_ui_state::{DesktopState, Page};

    use super::DesktopShell;

    fn sample_nodes() -> Vec<NodeSummary> {
        vec![
            NodeSummary {
                asset_id: "node-pve02".to_owned(),
                name: "pve02".to_owned(),
                status: "online".to_owned(),
                platform: "linux".to_owned(),
                capabilities: vec!["terminal".to_owned()],
                last_seen_unix: 100,
            },
            NodeSummary {
                asset_id: "node-nas01".to_owned(),
                name: "nas01".to_owned(),
                status: "online".to_owned(),
                platform: "linux".to_owned(),
                capabilities: vec!["terminal".to_owned(), "files".to_owned()],
                last_seen_unix: 101,
            },
        ]
    }

    /// Risk: GPUI layout, styling, or state-notification regressions crash the desktop shell
    /// when mounting or switching pages during live connection and inventory updates.
    #[gpui::test]
    fn desktop_shell_mounts_and_renders_across_pages_and_state_updates(cx: &mut TestAppContext) {
        let (view, cx) =
            cx.add_window_view(|_window, _cx| DesktopShell::new(DesktopState::default()));

        let mut renders = view.read_with(cx, |shell, _| {
            assert_eq!(shell.state().active_page, Page::Dashboard);
            assert_eq!(shell.status_label(), "Offline");
            assert!(shell.render_count >= 1, "initial mount must render");
            shell.render_count
        });

        struct Step {
            expected_page: Page,
            expected_status: &'static str,
            expected_nodes: usize,
            mutate: fn(&mut DesktopState),
        }

        let steps = [
            Step {
                expected_page: Page::Dashboard,
                expected_status: "Online",
                expected_nodes: 2,
                mutate: |state| {
                    state.begin_connect();
                    state.mark_connected();
                    state.set_nodes(sample_nodes());
                },
            },
            Step {
                expected_page: Page::Devices,
                expected_status: "Online",
                expected_nodes: 2,
                mutate: |state| {
                    state.select_page(Page::Devices);
                    state.search_query = "nas".to_owned();
                },
            },
            Step {
                expected_page: Page::Alerts,
                expected_status: "Reconnecting in 1s",
                expected_nodes: 2,
                mutate: |state| {
                    state.select_page(Page::Alerts);
                    state.record_disconnect("hub restarted");
                },
            },
            Step {
                expected_page: Page::Settings,
                expected_status: "Online",
                expected_nodes: 2,
                mutate: |state| {
                    state.select_page(Page::Settings);
                    state.mark_connected();
                    state.search_query.clear();
                },
            },
        ];

        for step in steps {
            view.update(cx, |shell, cx| {
                shell.update_state(step.mutate, cx);
            });
            cx.run_until_parked();

            renders = view.read_with(cx, |shell, _| {
                assert_eq!(shell.state().active_page, step.expected_page);
                assert_eq!(shell.status_label(), step.expected_status);
                assert_eq!(shell.state().nodes.len(), step.expected_nodes);
                assert!(
                    shell.render_count > renders,
                    "updating to {:?} must trigger a GPUI render pass",
                    step.expected_page
                );
                shell.render_count
            });
        }
    }
}
