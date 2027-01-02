//! The parts of the Security page about signing in.

use gpui::{Context, Div, ParentElement, StatefulInteractiveElement, Styled, div, px};
use labtether_client_core::sso::SsoSettings;
use labtether_client_core::two_factor::{SessionSummary, TwoFactorStatus};
use labtether_ui_kit::{
    ButtonKind, Tone, key_value, note, secondary_button, section, section_title, sheet, small,
    tall_row, two_lines,
};
use labtether_ui_state::forms::Form;
use labtether_ui_state::forms::account::AccountForm;
use labtether_ui_state::forms::sign_in::SignInForm;
use labtether_ui_state::{HubAction, SignInAction, Target, title_case};

use super::Ui;
use super::device_rows::problem_words;
use super::forms::problem;
use super::parts::{form_button, hub_button, on_click, row_end};
use crate::DesktopShell;

/// What belongs to the person who uses the app. Nothing with an API token or key.
pub(super) fn own(ui: &Ui, cx: &Context<DesktopShell>) -> Vec<Div> {
    let admin = &ui.state.admin;
    let Some(status) = &admin.two_factor else {
        return Vec::new();
    };
    let mut parts = Vec::new();
    parts.extend(status.has_password.then(|| password(ui, cx)));
    parts.push(two_factor(ui, status, cx));
    if !admin.sessions.is_empty() {
        parts.push(sessions(ui, &admin.sessions, cx));
    }
    parts
}

fn password(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let name = ui.state.settings.username.clone().unwrap_or_default();
    let change = form_button(
        small(secondary_button("change-password", "Change password")),
        || Form::Account(AccountForm::OwnPassword),
        cx,
    );
    let row = tall_row("own-account-row").child(two_lines(name, "You sign in with a password"));
    section(
        section_title("Your account"),
        sheet().child(row.child(change)),
    )
}

fn two_factor(ui: &Ui, status: &TwoFactorStatus, cx: &Context<DesktopShell>) -> Div {
    let title = section_title("Two-factor sign-in");
    if status.single_sign_on {
        let row = tall_row("two-factor-row").child(two_lines(
            "At your sign-in provider",
            "You use single sign-on",
        ));
        return section(title, sheet().child(row));
    }
    let row = tall_row("two-factor-row");
    if !status.enabled {
        let set_up = form_button(
            small(secondary_button("set-up-two-factor", "Set up")),
            || Form::SignIn(SignInForm::SetUpTwoFactor),
            cx,
        );
        let words = two_lines("Off", "You sign in with your password only");
        return section(title, sheet().child(row.child(words).child(set_up)));
    }
    let left = match status.recovery_codes_left {
        0 => problem_words(Tone::Warn).child("No recovery codes left"),
        1 => div().child("1 recovery code left"),
        left => div().child(format!("{left} recovery codes left")),
    };
    let since = status
        .enabled_unix
        .map_or_else(|| "On".to_owned(), |unix| ui.clock.since("On", Some(unix)));
    let new_codes = form_button(
        small(secondary_button("new-recovery-codes", "New recovery codes")),
        || Form::SignIn(SignInForm::NewRecoveryCodes),
        cx,
    );
    let turn_off = form_button(
        small(secondary_button("turn-off-two-factor", "Turn off")),
        || Form::SignIn(SignInForm::TurnOffTwoFactor),
        cx,
    );
    let row = row
        .child(two_lines(since, left))
        .child(new_codes)
        .child(turn_off);
    section(title, sheet().child(row))
}

fn sessions(ui: &Ui, sessions: &[SessionSummary], cx: &Context<DesktopShell>) -> Div {
    let others = sessions.iter().any(|session| !session.current);
    let end_others = others.then(|| {
        let action = SignInAction::EndOthers(Target::new("", "all other sign-ins"));
        let id = "end-other-sessions";
        hub_button(ui, id, HubAction::SignIn(action), ButtonKind::Secondary, cx)
    });
    let rows = sessions.iter().map(|session| {
        let began = ui.clock.short(session.created_unix);
        let ends = format!("Ends {}", ui.clock.short(session.expires_unix));
        let row = tall_row(format!("session-row-{}", session.id));
        let row = row.child(two_lines(format!("Signed in {began}"), ends));
        if session.current {
            return row.child(row_end("This app"));
        }
        let action = SignInAction::End(Target::new(&*session.id, began));
        let id = format!("end-session-{}", session.id);
        row.children(hub_button(
            ui,
            id,
            HubAction::SignIn(action),
            ButtonKind::Secondary,
            cx,
        ))
    });
    section(
        section_title("Sign-ins").children(end_others.flatten()),
        sheet().children(rows),
    )
}

/// `None` for everybody who may not change the settings.
pub(super) fn single_sign_on(ui: &Ui, cx: &Context<DesktopShell>) -> Option<Div> {
    let settings = ui.state.admin.single_sign_on.as_ref()?;
    let is_set_up = !settings.issuer_url.is_empty();
    let label = if is_set_up { "Edit" } else { "Set up" };
    let edit = small(secondary_button("edit-single-sign-on", label))
        .on_click(on_click(cx, |shell, window, cx| {
            shell.change_single_sign_on(window, cx)
        }));
    let facts = if is_set_up {
        facts(settings)
    } else {
        sheet().child(note("Not set up"))
    };
    Some(section(section_title("Single sign-on").child(edit), facts))
}

fn facts(settings: &SsoSettings) -> Div {
    let new_people = if settings.auto_provision {
        format!("Get an account as {}", title_case(&settings.default_role))
    } else {
        "Cannot sign in".to_owned()
    };
    sheet()
        .px(px(16.0))
        .py(px(10.0))
        .child(key_value(
            "Status",
            if settings.enabled { "On" } else { "Off" },
        ))
        .child(key_value("Provider", settings.display_name.clone()))
        .child(key_value("Issuer", settings.issuer_url.clone()))
        .child(key_value("New people", new_people))
        .children(settings.problem.clone().map(problem))
}
