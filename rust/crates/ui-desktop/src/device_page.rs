//! Opening, changing and closing the view of one device on the Devices page.

use gpui::Context;
use labtether_ui_state::{DevicePart, DeviceView, Page, Target};

use crate::DesktopShell;

impl DesktopShell {
    /// Opens the large view of a device. Its panel comes back when the view closes.
    pub(crate) fn open_device_view(&mut self, asset_id: &str, cx: &mut Context<Self>) {
        self.state.select_page(Page::Devices);
        self.state.select_node(Some(asset_id.to_owned()));
        self.state.device_view = Some(DeviceView::new(asset_id));
        self.clear_part_filter(cx);
        cx.notify();
    }

    pub(crate) fn close_device_view(&mut self, cx: &mut Context<Self>) {
        self.state.device_view = None;
        cx.notify();
    }

    pub(crate) fn open_device_part(&mut self, part: DevicePart, cx: &mut Context<Self>) {
        self.change_device_view(|view| view.open_part(part), cx);
        self.clear_part_filter(cx);
    }

    pub(crate) fn change_device_view(
        &mut self,
        change: impl FnOnce(&mut DeviceView),
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = &mut self.state.device_view {
            change(view);
            cx.notify();
        }
    }

    /// The device changed, so its rows are asked for again.
    pub(crate) fn reload_device_part(&mut self, device: &Target) {
        if let Some(view) = &mut self.state.device_view
            && view.asset_id == device.id
        {
            view.reload();
        }
    }

    fn clear_part_filter(&mut self, cx: &mut Context<Self>) {
        self.inputs
            .device_part_filter
            .update(cx, |input, cx| input.set_text("", cx));
    }
}
