//! People who can sign in to the Hub.

use gpui::{Context, IntoElement, ParentElement, SharedString};
use labtether_ui_kit::{empty_state, list_row, primary_button};
use labtether_ui_state::forms::{Form, Role};
use labtether_ui_state::{HubAction, SignInAction, Target, UserItem, title_case};

use super::parts::{ActionMenu, DOT, form_button, list_sheet, one_line, row_end};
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
    let page = PageView::new(list_sheet(ui, rows, || empty_state("No users yet", ""), cx));
    if !ui.state.has_loaded(ui.state.active_page) || !ui.state.is_full_admin() {
        return page;
    }
    // The first account is always an admin, and only the Hub's API token can make it.
    let (label, form) = if ui.state.admin.account_exists == Some(false) {
        ("Create owner", Form::Owner)
    } else {
        ("Add user", Form::User(Role::default()))
    };
    page.action(form_button(
        primary_button("add-user", label),
        move || form.clone(),
        cx,
    ))
}

fn row(ui: &Ui, user: &UserItem, cx: &Context<DesktopShell>) -> impl IntoElement {
    let sign_in = match user.sign_in.trim().to_ascii_lowercase().as_str() {
        _ if user.no_password => "No password".to_owned(),
        "" | "local" => "Password".to_owned(),
        "oidc" | "sso" => "Single sign-on".to_owned(),
        other => other.to_uppercase(),
    };
    let two_factor = user.two_factor.then(|| "Two-factor".to_owned());
    let detail: Vec<String> = [title_case(&user.role), sign_in]
        .into_iter()
        .chain(two_factor)
        .filter(|word| !word.is_empty())
        .collect();
    let id = &user.id;
    let target = || Target::new(&**id, &*user.username);
    let menu = ActionMenu::new(ui, format!("user-menu-{id}"), &user.username, cx)
        .when(!user.disabled && !user.no_password, |menu| {
            menu.hub(HubAction::SignIn(SignInAction::EndAllOf(target())))
        })
        .when(user.two_factor, |menu| {
            menu.hub(HubAction::SignIn(SignInAction::ResetTwoFactor(target())))
        })
        .hub(HubAction::SetUserEnabled(target(), user.disabled));
    list_row(format!("user-row-{id}"))
        .child(one_line(
            SharedString::from(user.username.clone()),
            detail.join(DOT),
        ))
        .children(
            user.created_unix
                .map(|unix| row_end(format!("Added {}", ui.clock.short(unix)))),
        )
        .children(user.disabled.then(|| row_end("Disabled")))
        .children(menu.build())
}
