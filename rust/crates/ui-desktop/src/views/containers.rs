//! Containers on all hosts.

use gpui::{
    Context, Div, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    div, px,
};
use labtether_ui_kit::{TextStyles, empty_state, segment, segments, tall_row, two_lines};
use labtether_ui_state::{
    ContainerAction, ContainerItem, ContainerStatus, HubAction, ListFilter, Target,
};

use super::long_list::{Row, equal_rows};
use super::parts::{
    DOT, container_tone, device_link, hub_menu, no_rows, on_click, row_dot, state_word,
};
use super::{PageView, Ui};
use crate::DesktopShell;

const PORTS_WIDTH: f32 = 140.0;
const STATE_WIDTH: f32 = 200.0;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let infra = &ui.state.infra;
    let empty = || {
        if infra.containers.is_empty() {
            empty_state("No containers", "")
        } else {
            empty_state("No container is running", "")
        }
    };
    let choice = |id: &'static str, label: &'static str, filter: ListFilter| {
        segment(id, label, *infra.containers.filter() == filter).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.state.infra.containers.set_filter(filter);
                cx.notify();
            },
        ))
    };
    let container_row: Row = |ui, index, cx| {
        let container = ui.state.infra.containers.shown_at(index)?;
        Some(row(ui, container, cx).into_any_element())
    };
    let page = match infra.containers.shown_count() {
        0 => PageView::new(no_rows(ui, empty, cx)),
        count => equal_rows("containers", count, Some(headings()), container_row, cx),
    };
    page.toolbar(
        div().flex().child(
            segments()
                .child(choice("containers-filter-all", "All", ListFilter::All))
                .child(choice(
                    "containers-filter-running",
                    "Running",
                    ListFilter::Narrow,
                )),
        ),
    )
}

fn headings() -> Div {
    let heading = |label: &'static str| div().flex_none().text_micro().child(label);
    div()
        .flex()
        .flex_none()
        .flex_row()
        .gap(px(12.0))
        .px(px(12.0))
        .py(px(8.0))
        .child(div().flex_none().w(px(8.0)))
        .child(heading("Name").flex_1())
        .child(heading("Ports").w(px(PORTS_WIDTH)))
        .child(heading("State").w(px(STATE_WIDTH)))
}

fn row(ui: &Ui, container: &ContainerItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let id = &container.id;
    let tone = container_tone(container.status);
    // Docker's own words also say since when: "Up 10 days", "Exited (0) 2 hours ago".
    let state = match container.detail.as_str() {
        "" => container.status.label().to_owned(),
        detail => detail.to_owned(),
    };
    let host = device_link(
        ui,
        format!("container-host-{id}"),
        &container.host_id,
        &container.host_name,
        cx,
    );
    let place = div()
        .flex()
        .flex_row()
        .min_w(px(0.0))
        .child(div().flex_none().child(host))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .child(format!("{DOT}{}", container.image)),
        );
    let target = || Target::new(id.clone(), container.name.clone());
    let actions = if container.status == ContainerStatus::Running {
        vec![ContainerAction::Restart, ContainerAction::Stop]
    } else {
        vec![ContainerAction::Start]
    };
    tall_row(format!("container-row-{id}"))
        .child(row_dot(tone))
        .child(two_lines(SharedString::from(container.name.clone()), place))
        .child(
            div()
                .flex_none()
                .w(px(PORTS_WIDTH))
                .text_meta()
                .truncate()
                .child(container.ports.join(", ")),
        )
        .child(state_word(tone, state).w(px(STATE_WIDTH)).truncate())
        .children(hub_menu(
            format!("container-menu-{id}"),
            &container.name,
            actions
                .into_iter()
                .map(|action| HubAction::Container(target(), action)),
            cx,
        ))
}
