//! People who can sign in to the Hub.

use gpui::{Context, IntoElement, ParentElement, SharedString};
use labtether_ui_kit::{empty_state, list_row};
use labtether_ui_state::{HubAction, Target, UserItem, title_case};

use super::parts::{DOT, hub_menu, list_sheet, one_line, row_end};
use super::{PageView, Ui};
use crate::DesktopShell;

pub(super) fn render(ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    let rows = ui
        .state
        .admin
        .users
        .iter()
        .map(|user| row(ui, user, cx).into_any_element())
        .collect();
    PageView::new(list_sheet(ui, rows, || empty_state("No users yet", ""), cx))
}

fn row(ui: &Ui, user: &UserItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let sign_in = match user.sign_in.trim().to_ascii_lowercase().as_str() {
        "" | "local" => "Password".to_owned(),
        "oidc" | "sso" => "Single sign-on".to_owned(),
        other => other.to_uppercase(),
    };
    let detail: Vec<String> = [title_case(&user.role), sign_in]
        .into_iter()
        .filter(|word| !word.is_empty())
        .collect();
    let id = &user.id;
    list_row(format!("user-row-{id}"))
        .child(one_line(
            SharedString::from(user.username.clone()),
            detail.join(DOT),
        ))
        .children(
            user.created_unix
                .map(|unix| row_end(format!("Added {}", ui.clock.short(unix)))),
        )
        .children(hub_menu(
            format!("user-menu-{id}"),
            &user.username,
            [HubAction::SetUserEnabled(
                Target::new(&**id, &*user.username),
                false,
            )],
            cx,
        ))
}
