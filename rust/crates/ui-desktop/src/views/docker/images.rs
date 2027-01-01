//! Images of all Docker hosts, the largest first.

use gpui::{Context, Div, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px};
use labtether_client_core::containers::ImageRecord;
use labtether_ui_kit::{Icon, Tone, empty_state, segment, segments, tall_row, two_lines};
use labtether_ui_state::docker::{DockerAction, DockerVerb};
use labtether_ui_state::{HubAction, Target};

use super::{image_size, line, not_there, toolbar};
use crate::DesktopShell;
use crate::views::long_list::equal_rows;
use crate::views::parts::{ActionMenu, DOT, on_click, row_end};
use crate::views::services::logo_tile;
use crate::views::{PageView, Ui};

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let docker = &ui.state.infra.docker;
    let empty = || {
        if docker.unused_images_only {
            empty_state("No unused images", "")
        } else {
            empty_state("No images", "")
        }
    };
    let unused_only = docker.unused_images_only;
    let indices: Vec<usize> = docker
        .images
        .as_ref()
        .and_then(|list| list.as_ref().ok())
        .map(|list| {
            list.images
                .iter()
                .enumerate()
                .filter(|(_, image)| !unused_only || image.used_by.is_empty())
                .map(|(idx, _)| idx)
                .collect()
        })
        .unwrap_or_default();
    let count = indices.len();
    let image_row = move |ui: &Ui, index: usize, cx: &Context<DesktopShell>| {
        let raw_idx = *indices.get(index)?;
        let list = ui.state.infra.docker.images.as_ref()?.as_ref().ok()?;
        let image = list.images.get(raw_idx)?;
        Some(row(ui, image, index, cx).into_any_element())
    };
    let page = match count {
        0 => not_there(ui, &docker.images, empty, cx),
        count => equal_rows("images", count, None, image_row, cx),
    };
    let choice = |id: &'static str, label: &'static str, unused: bool| {
        segment(id, label, docker.unused_images_only == unused).on_click(on_click(
            cx,
            move |shell, _, cx| {
                shell.state.infra.docker.unused_images_only = unused;
                cx.notify();
            },
        ))
    };
    let filter = div().flex().child(
        segments()
            .child(choice("images-all", "All", false))
            .child(choice("images-unused", "Unused", true)),
    );
    let list = docker.images.as_ref().and_then(|list| list.as_ref().ok());
    let problems = list.into_iter().flat_map(|list| &list.problems);
    let problems = problems.map(|problem| line(Tone::Bad, problem.clone()));
    page.toolbar(toolbar(ui, Some(filter), cx).children(problems))
}

fn row(ui: &Ui, image: &ImageRecord, index: usize, cx: &Context<DesktopShell>) -> Div {
    let name = match image.names.split_first() {
        None => "No name".to_owned(),
        Some((name, [])) => name.clone(),
        Some((name, others)) => format!("{name}, {}", others.join(", ")),
    };
    let usage = match image.used_by.as_slice() {
        [] => "Unused".to_owned(),
        names => format!("Used by {}", names.join(", ")),
    };
    let first = image.names.first();
    let label = first.map_or("this image", |name| name);
    let menu = ActionMenu::new(ui, format!("image-menu-{index}"), label, cx);
    let menu = menu.when(image.used_by.is_empty(), |menu| {
        menu.hub(HubAction::Docker(DockerAction {
            verb: DockerVerb::RemoveImage,
            target: Target::new(&*image.id, label),
            place: Target::new(&*image.connector_id, &*image.host_name),
        }))
    });
    let size = u64::try_from(image.size_bytes).unwrap_or_default();
    let logo_of = image.names.iter().map(String::as_str);
    let row = tall_row(format!("image-row-{index}"))
        .child(logo_tile(logo_of, Icon::Containers, 32.0, Tone::Neutral))
        .child(two_lines(name, format!("{}{DOT}{usage}", image.host_name)))
        .child(row_end(image_size(size)))
        .child(div().flex_none().w(px(28.0)).children(menu.build()));
    div().child(row)
}
