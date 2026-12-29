//! The window: sidebar, search, page and whatever lies on top.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, ParentElement, Render, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{
    Icon, TextStyles, Tone, icon_button, page_title, sheet, solid, status_dot, theme, toast,
};
use labtether_ui_state::{Page, ToastLevel};

use super::parts::{problem, problem_button};
use super::{PageView, Ui, dialogs, palette, render_page, sidebar};
use crate::DesktopShell;
use crate::clock::Clock;
use crate::keybindings::{self as keys, KEY_CONTEXT};

const CONTENT_MAX_WIDTH: f32 = 1200.0;

/// Below this the sidebar and a page do not fit next to each other. The desktop window stops here.
/// A browser window or a phone can be narrower, and then the whole view moves sideways.
pub const MIN_WIDTH: f32 = 900.0;

/// Space left and right of the page. It shrinks with the window.
fn gutter(window: &Window) -> f32 {
    match f32::from(window.viewport_size().width) {
        width if width <= 900.0 => 16.0,
        width if width <= 1100.0 => 28.0,
        _ => 40.0,
    }
}

impl DesktopShell {
    pub(super) fn ui<'a>(&'a self, clock: &'a Clock) -> Ui<'a> {
        Ui {
            state: &self.state,
            inputs: &self.inputs,
            form_inputs: self.form_inputs.as_ref(),
            logs_list: &self.logs_list,
            audit_list: &self.audit_list,
            remote: &self.remote,
            player: self.player(),
            terminals: &self.terminals,
            service_log_list: &self.service_log_list,
            docker: &self.docker,
            clock,
            version: &self.version,
        }
    }
}

impl Render for DesktopShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.say_what_is_on_screen();
        #[cfg(target_family = "wasm")]
        {
            self.show_address(window);
            if let Some(page) = self.sign_in_page(window, cx) {
                return page;
            }
        }
        self.close_unseen_player(window, cx);
        self.open_next_dialog(window, cx);
        self.focus_new_terminal(window, cx);
        let clock = Clock::system();
        let ui = self.ui(&clock);
        let gutter = gutter(window);
        let content = div().flex().flex_col().flex_1().min_w(px(0.0)).h_full();
        let full_screen = self.has_full_screen(cx);
        let content = if full_screen {
            content.child(self.remote.clone())
        } else {
            content
                .child(column(gutter).child(palette::search_field(cx)))
                .child(page(&ui, gutter, cx))
        };

        let view = div()
            .flex()
            .flex_row()
            .size_full()
            .when(!full_screen, |view| {
                view.min_w(px(MIN_WIDTH)).child(sidebar::render(&ui, cx))
            })
            .child(content);
        let root = div()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .bg(solid(theme().canvas))
            .font_family(self.font.clone())
            .text_body()
            .child(
                div()
                    .id("view")
                    .size_full()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .child(view),
            )
            .child(toasts(&ui, cx))
            .children(dialogs::render(
                &ui,
                &self.dialog_focus,
                &self.cancel_focus,
                cx,
            ))
            .children(palette::render(&ui, &self.palette_scroll, cx))
            .child(labtether_ui_kit::ready(self.font.clone(), window, cx));
        shortcuts(root, cx).into_any_element()
    }
}

/// A block as wide as the page, with the page's space left and right.
fn column(gutter: f32) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .w_full()
        .max_w(px(CONTENT_MAX_WIDTH + 2.0 * gutter))
        .mx_auto()
        .px(px(gutter))
}

fn page(ui: &Ui, gutter: f32, cx: &Context<DesktopShell>) -> Div {
    let page = ui.state.active_page;
    let PageView {
        actions,
        toolbar,
        body,
        fills,
        is_wide,
        panel,
        heading,
    } = render_page(ui, cx);
    let banner = problem(ui.state, ui.clock).map(|message| banner(message, ui, cx));
    // The id is per page, so a page does not open at the scroll position of another one.
    let body = if fills {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .pb(px(24.0))
            .child(body)
            .into_any_element()
    } else {
        scroll_area(format!("page-{}", page.slug()))
            .flex_1()
            .min_w(px(0.0))
            .child(body)
            .into_any_element()
    };
    let panel =
        panel.map(|(key, panel)| scroll_area(format!("panel-{key}")).flex_none().child(panel));
    column(gutter)
        .when(is_wide, |column| column.max_w_full())
        .flex_1()
        .min_h(px(0.0))
        .child(
            heading
                .unwrap_or_else(|| page_title(page.title()))
                .pt(px(24.0))
                .pb(px(20.0))
                .children(actions),
        )
        .children(banner)
        .children(toolbar.map(|toolbar| div().flex_none().pb(px(16.0)).child(toolbar)))
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_h(px(0.0))
                .gap(px(if gutter < 40.0 { 16.0 } else { 24.0 }))
                .child(body)
                .children(panel),
        )
}

fn scroll_area(id: String) -> Stateful<Div> {
    div()
        .id(gpui::SharedString::from(id))
        .flex()
        .flex_col()
        .h_full()
        .overflow_y_scroll()
        .restrict_scroll_to_axis()
        .pb(px(24.0))
}

fn banner(message: String, ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let can_retry = ui.state.setup_error.is_none();
    sheet()
        .debug_selector(|| "problem-banner".to_owned())
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .mb(px(16.0))
        .py(px(8.0))
        .pl(px(16.0))
        .pr(px(8.0))
        .child(status_dot(Tone::Bad))
        .child(div().flex_1().min_w(px(0.0)).child(message))
        .when(can_retry, |row| row.child(problem_button(ui, cx)))
}

fn toasts(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let items = ui.state.notifications.visible().iter().map(|item| {
        let id = item.id;
        let tone = match item.level {
            ToastLevel::Success => Tone::Ok,
            ToastLevel::Info => Tone::Neutral,
            ToastLevel::Warning => Tone::Warn,
            ToastLevel::Error => Tone::Bad,
        };
        let close = icon_button(format!("toast-dismiss-{id}"), Icon::Close, "Close").on_click(
            super::parts::on_click(cx, move |shell, _, cx| shell.dismiss_toast(id, cx)),
        );
        toast(tone, item.message.clone(), close)
    });
    div()
        .debug_selector(|| "toast-stack".to_owned())
        .absolute()
        .right(px(24.0))
        .bottom(px(24.0))
        .flex()
        .flex_col()
        .w(px(360.0))
        .gap(px(8.0))
        .children(items)
}

/// What each shortcut in [`crate::keybindings`] does.
fn shortcuts(root: Div, cx: &Context<DesktopShell>) -> Div {
    macro_rules! on {
        ($root:expr, $($action:ident => $run:expr),+ $(,)?) => {
            $root$(.on_action(cx.listener(|shell: &mut DesktopShell, _: &keys::$action, window, cx| {
                let run: fn(&mut DesktopShell, &mut Window, &mut Context<DesktopShell>) = $run;
                run(shell, window, cx);
            })))+
        };
    }
    on!(root,
        ToggleCommandPalette => DesktopShell::toggle_palette,
        Dismiss => DesktopShell::dismiss,
        RefreshHub => |shell, _, cx| shell.refresh(cx),
        ShowDashboard => |shell, _, cx| shell.show_page(Page::Dashboard, cx),
        ShowAlerts => |shell, _, cx| shell.show_page(Page::Alerts, cx),
        ShowDevices => |shell, _, cx| shell.show_page(Page::Devices, cx),
        ShowSettings => |shell, _, cx| shell.show_page(Page::Settings, cx),
        FocusFilter => DesktopShell::focus_filter,
        FocusNext => |shell, window, cx| shell.move_focus(true, window, cx),
        FocusPrevious => |shell, window, cx| shell.move_focus(false, window, cx),
        PaletteUp => |shell, window, cx| shell.move_in_palette(-1, window, cx),
        PaletteDown => |shell, window, cx| shell.move_in_palette(1, window, cx),
        PaletteConfirm => DesktopShell::confirm_palette,
        SubmitConnection => |shell, _, cx| shell.submit_connection(cx),
        SubmitForm => |shell, window, cx| shell.enter_in_form(window, cx),
    )
}
