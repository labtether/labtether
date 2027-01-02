//! People who can sign in to the Hub.

use gpui::{
    Context, IntoElement, ParentElement, SharedString, Styled, div, prelude::FluentBuilder, px,
};
use labtether_ui_kit::{empty_state, primary_button, tall_row, two_lines};
use labtether_ui_state::forms::account::AccountForm;
use labtether_ui_state::forms::{Form, Role};
use labtether_ui_state::{HubAction, SignInAction, Target, UserItem, title_case};

use super::parts::{ActionMenu, DOT, form_button, list_sheet, row_end};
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
        ("New user", Form::User(Role::default()))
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
    let me = ui.state.rights.as_ref().map(|rights| &rights.user_id);
    let you = (me == Some(&user.id)).then(|| "You".to_owned());
    let detail: Vec<String> = you
        .into_iter()
        .chain([title_case(&user.role), sign_in])
        .chain(two_factor)
        .filter(|word| !word.is_empty())
        .collect();
    let id = &user.id;
    let target = || Target::new(&**id, &*user.username);
    let menu = ActionMenu::new(ui, format!("user-menu-{id}"), &user.username, cx)
        .when(ui.state.may_change_role_of(user), |menu| {
            let form = AccountForm::role_of(user);
            menu.item("Change role", move |shell, window, cx| {
                shell.open_form(Form::Account(form.clone()), window, cx);
            })
        })
        .when(ui.state.may_set_password_of(user), |menu| {
            let form = AccountForm::password_of(user);
            menu.item("Set password", move |shell, window, cx| {
                shell.open_form(Form::Account(form.clone()), window, cx);
            })
        })
        .when(!user.disabled && !user.no_password, |menu| {
            menu.hub(HubAction::SignIn(SignInAction::EndAllOf(target())))
        })
        .when(user.two_factor, |menu| {
            menu.hub(HubAction::SignIn(SignInAction::ResetTwoFactor(target())))
        })
        .hub(HubAction::SetUserEnabled(target(), user.disabled));
    let added = user.created_unix;
    let state = match added.filter(|_| !user.disabled) {
        Some(unix) => Some(format!("Added {}", ui.clock.short(unix))),
        None => user.disabled.then(|| "Disabled".to_owned()),
    };
    tall_row(format!("user-row-{id}"))
        .child(two_lines(
            SharedString::from(user.username.clone()),
            detail.join(DOT),
        ))
        .children(state.map(row_end))
        .map(|row| match menu.build() {
            Some(menu) => row.child(menu),
            // Nobody can change their own row: the Security page has a person's own account. The
            // words still end where they do in the others.
            None => row.child(div().flex_none().w(px(28.0))),
        })
}
