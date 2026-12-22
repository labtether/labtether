//! The forms for two-factor sign-in and for single sign-on.

use gpui::{
    Context, Div, InteractiveElement, ParentElement, Stateful, StatefulInteractiveElement, Styled,
    div, px,
};
use labtether_client_core::sso::WEB_REDIRECT_PATH;
use labtether_client_core::two_factor::TwoFactorSetup;
use labtether_ui_kit::{field_label, qr_code};
use labtether_ui_state::forms::sign_in::{SignInField, SignInForm, SsoForm};
use labtether_ui_state::forms::{Field, Form, OpenForm};
use labtether_ui_state::qr_picture;

use super::Ui;
use super::dialogs;
use super::forms::{WIDE, choices, column, copy_block, field, fields, meaning, problem};
use crate::DesktopShell;

/// Room for the ring around a field that has the keyboard, which scrolling would cut off.
const RING: f32 = 4.0;
const QR_SCALE: f32 = 4.0;

pub(super) const fn width(form: &SignInForm) -> f32 {
    match form {
        SignInForm::SingleSignOn(_) => WIDE,
        _ => dialogs::WIDTH,
    }
}

pub(super) fn render(
    ui: &Ui,
    open: &OpenForm,
    form: &SignInForm,
    cx: &Context<DesktopShell>,
) -> Div {
    match form {
        SignInForm::SetUpTwoFactor | SignInForm::TurnOffTwoFactor => fields(ui, open),
        SignInForm::ScanKey(setup) => scan(ui, open, setup, cx),
        SignInForm::RecoveryCodes(codes) => {
            let words = "Each code signs you in once without the app. Save them now. They are \
                         not shown again.";
            let codes = codes.recovery_codes.join("\n");
            column().child(meaning(words)).child(copy_block(
                "copy-recovery-codes",
                &codes,
                "the codes",
                cx,
            ))
        }
        SignInForm::NewRecoveryCodes => {
            fields(ui, open).child(meaning("The old recovery codes stop working."))
        }
        SignInForm::SingleSignOn(form) => single_sign_on(ui, open, form, cx),
    }
}

/// A form that is higher than the window scrolls between its title and its buttons.
pub(super) fn scrolling(content: Div) -> Stateful<Div> {
    div()
        .id("sign-in-form-scroll")
        .min_h(px(0.0))
        .mx(px(-RING))
        .p(px(RING))
        .overflow_y_scroll()
        .child(content)
}

fn scan(ui: &Ui, open: &OpenForm, setup: &TwoFactorSetup, cx: &Context<DesktopShell>) -> Div {
    let picture = qr_picture(&setup.uri).map(|picture| {
        let bars = picture.bars.into_iter();
        let bars = bars.map(|bar| (bar.row, bar.start, bar.length));
        div()
            .debug_selector(|| "two-factor-qr".to_owned())
            .flex()
            .justify_center()
            .child(qr_code(picture.side, QR_SCALE, bars))
    });
    // In groups of four, as apps show it. They ignore the spaces.
    let letters: Vec<char> = setup.secret.chars().collect();
    let groups: Vec<String> = letters.chunks(4).map(String::from_iter).collect();
    column()
        .child(meaning("Scan this with your authenticator app."))
        .children(picture)
        .child(field_label(
            "Or type this key into the app",
            copy_block("copy-two-factor-key", &groups.join(" "), "the key", cx),
        ))
        .child(fields(ui, open))
}

fn single_sign_on(ui: &Ui, open: &OpenForm, form: &SsoForm, cx: &Context<DesktopShell>) -> Div {
    let specs = open.form.fields();
    let one = |wanted: Field| {
        let spec = specs.iter().find(|spec| spec.field == wanted);
        spec.map(|spec| field(ui, open, *spec).flex_1().min_w(px(0.0)))
    };
    let pair = |left: SignInField, right: SignInField| {
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(12.0))
            .children(one(Field::SignIn(left)))
            .children(one(Field::SignIn(right)))
    };
    let mut redirects = form.saved.redirect_uris.clone();
    // A browser comes back to the Hub itself.
    let hub_url = ui.state.settings.hub_url.trim_end_matches('/');
    if hub_url.starts_with("https://") {
        redirects.push(format!("{hub_url}{WEB_REDIRECT_PATH}"));
    }
    let addresses = field_label(
        "Redirect URIs for the provider",
        copy_block(
            "copy-redirect-uris",
            &redirects.join("\n"),
            "the redirect URIs",
            cx,
        ),
    );
    column()
        .child(state(form.enabled, cx))
        .child(addresses)
        .children(one(Field::SignIn(SignInField::Issuer)))
        .child(pair(SignInField::ClientId, SignInField::ClientSecret))
        .child(new_people(form, cx))
        .child(pair(SignInField::AdminValues, SignInField::OperatorValues))
        .child(pair(SignInField::RoleClaim, SignInField::Scopes))
        .children(one(Field::SignIn(SignInField::DisplayName)))
        .children(one(Field::CaCertificate))
}

/// What the provider answered to "Test". It stands below the scrolling part, always in sight.
pub(super) fn test_result(form: &SignInForm) -> Option<Div> {
    let SignInForm::SingleSignOn(form) = form else {
        return None;
    };
    form.test.as_ref().map(|test| match &test.error {
        None if test.ok => meaning("The provider answered and knows this client."),
        Some(error) => problem(error.clone()),
        None => problem("The provider did not answer."),
    })
}

type Choose = fn(&mut Form, usize);

fn state(enabled: bool, cx: &Context<DesktopShell>) -> Div {
    let choose: Choose = |form, index| {
        if let Form::SignIn(SignInForm::SingleSignOn(form)) = form {
            form.enabled = index == 0;
        }
    };
    let options = [
        ("sso-on".to_owned(), "On", enabled, choose),
        ("sso-off".to_owned(), "Off", !enabled, choose),
    ];
    choices("Status", options, cx)
}

fn new_people(form: &SsoForm, cx: &Context<DesktopShell>) -> Div {
    let choose: Choose = |form, index| {
        if let Form::SignIn(SignInForm::SingleSignOn(form)) = form {
            form.create_accounts = index < 2;
            if index < 2 {
                form.as_operator = index == 1;
            }
        }
    };
    let (viewer, operator) = (
        form.create_accounts && !form.as_operator,
        form.create_accounts && form.as_operator,
    );
    let options = [
        (
            "sso-new-viewer".to_owned(),
            "Get a Viewer account",
            viewer,
            choose,
        ),
        (
            "sso-new-operator".to_owned(),
            "Get an Operator account",
            operator,
            choose,
        ),
        (
            "sso-new-none".to_owned(),
            "Cannot sign in",
            !form.create_accounts,
            choose,
        ),
    ];
    choices("People without an account", options, cx)
}
