//! What only the devices behind a connection have: starting and stopping a guest, what it is,
//! and its storage.

use gpui::{Div, IntoElement, ParentElement, Styled, div, px};
use labtether_ui_kit::{TextStyles, Tone, meter};
use labtether_ui_state::{
    ConnectionKind, DeviceStatus, GuestAction, HubAction, NodeRecord, NodeSummary, StorageVolume,
    Target, format_byte_size,
};

use super::Ui;
use super::parts::{ActionMenu, state_word};

/// Whether the Hub reads this device from a server instead of from an agent.
pub(super) fn is_connected(node: &NodeSummary) -> bool {
    ConnectionKind::parse(&node.platform).is_some()
}

fn is_guest(node: &NodeRecord) -> bool {
    let source = node.source.as_deref().and_then(ConnectionKind::parse);
    matches!(
        source,
        Some(ConnectionKind::Proxmox | ConnectionKind::Unraid)
    ) && matches!(node.device_type.as_deref(), Some("vm" | "container"))
}

/// What the device is, in the words of its product.
pub(super) fn type_words(node: &NodeRecord) -> Option<&'static str> {
    let of = ConnectionKind::parse(node.source.as_deref()?)?;
    Some(match (of, node.device_type.as_deref()?) {
        (ConnectionKind::Proxmox | ConnectionKind::Unraid, "vm") => "VM",
        (ConnectionKind::Proxmox, "container") => "LXC container",
        (ConnectionKind::Proxmox, "hypervisor-node") => "Node",
        (ConnectionKind::Portainer, _) => "Environment",
        _ => return None,
    })
}

/// The action for the button of a guest. Nothing while its state is not known.
pub(super) fn guest_button(node: &NodeRecord, target: &Target) -> Option<HubAction> {
    let action = match DeviceStatus::parse(&node.status) {
        DeviceStatus::Online => GuestAction::Restart,
        DeviceStatus::Stopped => GuestAction::Start,
        _ => return None,
    };
    is_guest(node).then(|| HubAction::Guest(target.clone(), action))
}

/// The other actions of a guest that runs.
pub(super) fn guest_items<'a>(
    menu: ActionMenu<'a>,
    node: &NodeRecord,
    target: &Target,
) -> ActionMenu<'a> {
    let runs = DeviceStatus::parse(&node.status) == DeviceStatus::Online;
    menu.when(is_guest(node) && runs, |menu| {
        menu.hub(HubAction::Guest(target.clone(), GuestAction::ShutDown))
            .hub(HubAction::Guest(target.clone(), GuestAction::Stop))
    })
}

/// Pools, datastores and other storage of a device, with how full they are.
pub(super) fn storage_of(ui: &Ui, asset_id: &str) -> Option<Div> {
    let volumes = ui.state.infra.volumes.iter();
    let rows: Vec<_> = volumes
        .filter(|volume| volume.asset_id == asset_id)
        .map(volume_row)
        .collect();
    (!rows.is_empty()).then(|| {
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(div().text_micro().child("Storage"))
            .children(rows)
    })
}

fn volume_row(volume: &StorageVolume) -> impl IntoElement {
    let problem = volume.problem.clone();
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_name()
                        .truncate()
                        .child(volume.name.clone()),
                )
                .child(div().flex_none().text_meta().child(volume.kind.clone())),
        )
        .children(percent_used(volume).map(|percent| {
            // The words below say when the storage has a problem.
            let tone = match problem {
                Some(_) => Tone::Warn,
                None => Tone::Neutral,
            };
            meter(percent, tone).my(px(5.0))
        }))
        .children(usage_words(volume).map(|words| div().text_meta().child(words)))
        .children(problem.map(|words| state_word(Tone::Warn, words)))
}

fn percent_used(volume: &StorageVolume) -> Option<f64> {
    let total = volume.total_bytes.filter(|&total| total > 0)?;
    Some(100.0 * volume.used_bytes? as f64 / total as f64)
}

/// "1.2 TiB of 4.0 TiB used, 30%".
fn usage_words(volume: &StorageVolume) -> Option<String> {
    let used = volume.used_bytes?;
    let shown = format_byte_size(used);
    Some(match (volume.total_bytes, percent_used(volume)) {
        (Some(total), Some(percent)) => {
            format!("{shown} of {} used, {percent:.0}%", format_byte_size(total))
        }
        _ => format!("{shown} used"),
    })
}
