//! The "more" menu at the end of a row.

use std::rc::Rc;

use gpui::{
    Anchor, App, Context, FocusHandle, InteractiveElement, IntoElement, KeyBinding, ParentElement,
    RenderOnce, Role, SharedString, StatefulInteractiveElement, Styled, Window, actions, anchored,
    deferred, div, point, prelude::FluentBuilder, px, transparent_black,
};

use crate::buttons::{focus_ring, icon_button, named};
use crate::color::solid;
use crate::icons::Icon;
use crate::overlay::lift;
use crate::text::TextStyles;
use crate::tokens::theme;

const CONTEXT: &str = "LtMenu";

actions!(labtether_menu, [CloseMenu]);

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;

struct Item {
    id: SharedString,
    label: SharedString,
    danger: bool,
    run: Handler,
}

#[derive(Default)]
struct MenuState {
    open: bool,
    /// Set while the press that closed the menu is still being handled, so that pressing the
    /// menu's own button closes it instead of opening it again.
    closed_by_press: bool,
    ignore_click: bool,
    focus: Option<FocusHandle>,
    /// What had the keyboard before the menu took it.
    before: Option<FocusHandle>,
}

impl MenuState {
    /// The menu has the keyboard while it is open, so that Escape closes it and nothing else.
    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.before = window.focused(cx);
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle());
        window.focus(focus, cx);
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        if let Some(before) = self.before.take() {
            window.focus(&before, cx);
        }
        cx.notify();
    }
}

/// Binds the keys of open menus. Call once when the app starts.
pub fn bind_menu_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", CloseMenu, Some(CONTEXT))]);
}

/// A menu that keeps its own open state. Build it on every render and give it to a row as the
/// last child.
#[derive(IntoElement)]
pub struct RowMenu {
    id: SharedString,
    label: SharedString,
    items: Vec<Item>,
}

impl RowMenu {
    /// `label` is what a screen reader says, such as "Actions for nas01".
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            items: Vec::new(),
        }
    }

    pub fn item(
        self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.push(id.into(), label.into(), false, Rc::new(run))
    }

    /// An action that cannot be undone. It still opens a confirm dialog.
    pub fn danger_item(
        self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        run: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.push(id.into(), label.into(), true, Rc::new(run))
    }

    fn push(mut self, id: SharedString, label: SharedString, danger: bool, run: Handler) -> Self {
        self.items.push(Item {
            id,
            label,
            danger,
            run,
        });
        self
    }
}

impl RenderOnce for RowMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.id.clone(), cx, |_, _| MenuState::default());
        let open = state.read(cx).open;
        let focus = state.read(cx).focus.clone();
        let (pressed, clicked, outside) = (state.clone(), state.clone(), state.clone());
        let escaped = state.clone();

        let trigger = icon_button(self.id.clone(), Icon::More, self.label)
            .aria_expanded(open)
            .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                pressed.update(cx, |menu, _| menu.ignore_click = menu.closed_by_press);
            })
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                clicked.update(cx, |menu, cx| {
                    let ignored = std::mem::take(&mut menu.ignore_click);
                    if menu.open {
                        menu.close(window, cx);
                    } else if !ignored {
                        menu.open(window, cx);
                    }
                });
            });

        let items = self.items.into_iter().map(|item| {
            let theme = theme();
            let state = state.clone();
            let text = if item.danger {
                theme.bad_text
            } else {
                theme.text
            };
            named(item.id)
                .role(Role::MenuItem)
                .aria_label(item.label.clone())
                .tab_index(0)
                .flex()
                .items_center()
                .h(px(32.0))
                .px(px(9.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(transparent_black())
                .text_body()
                .text_color(solid(text))
                .cursor_pointer()
                .hover(move |style| style.bg(solid(theme.hover)))
                .focus_visible(focus_ring)
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    state.update(cx, |menu, cx| menu.close(window, cx));
                    (item.run)(window, cx);
                })
                .child(item.label)
        });

        div().flex_none().child(trigger).when(open, |root| {
            let panel = div()
                .flex()
                .flex_col()
                .min_w(px(180.0))
                .p(px(4.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(solid(theme().ring))
                .bg(solid(theme().popover))
                .shadow(lift())
                .occlude()
                .key_context(CONTEXT)
                .when_some(focus, |panel, focus| panel.track_focus(&focus))
                .on_action(move |_: &CloseMenu, window, cx| {
                    escaped.update(cx, |menu, cx| menu.close(window, cx));
                })
                .on_mouse_down_out(move |_, window, cx| {
                    outside.update(cx, |menu, cx| {
                        menu.close(window, cx);
                        menu.closed_by_press = true;
                    });
                    let outside = outside.clone();
                    window.defer(cx, move |_, cx| {
                        outside.update(cx, |menu, _| menu.closed_by_press = false);
                    });
                })
                .children(items);
            root.child(
                deferred(
                    anchored()
                        .anchor(Anchor::TopRight)
                        .offset(point(px(28.0), px(4.0)))
                        .snap_to_window_with_margin(px(8.0))
                        .child(panel),
                )
                .with_priority(1),
            )
        })
    }
}
