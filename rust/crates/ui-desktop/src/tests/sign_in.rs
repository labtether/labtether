//! Two-factor sign-in, from the Security page to the next start of the app.

use gpui::{TestAppContext, VisualTestContext, px, size};
use labtether_client_core::people::SignIn;
use labtether_client_core::sso::{SsoSettings, SsoTest};
use labtether_client_core::two_factor::{RecoveryCodes, TwoFactorSetup, TwoFactorStatus};
use labtether_client_core::{HubClient, hub_calls::FirstAccount};
use labtether_hub_core::auth::totp::code_at_time;
use labtether_hub_server::TestHub;
use labtether_hub_server::data_key::DataKey;
use labtether_ui_state::forms::account::AccountRequest;
use labtether_ui_state::forms::sign_in::{SignInAnswer, SignInForm, SignInRequest, SsoForm};
use labtether_ui_state::forms::{Form, FormAnswer, FormRequest};
use labtether_ui_state::{HubAction, HubFailure, Rights, SignInKind, Target};

use super::{click, connected_state, mount};
use crate::clock::Clock;
use crate::live::{ActionAnswer, LiveHubWorker};
use crate::{HubUpdate, LiveHubConfig, SignInWith};

/// Risk: the recovery codes go away before a person has saved them, the form loses the
/// keyboard between its steps, or it says "on" before the Hub does.
#[gpui::test]
fn two_factor_is_set_up_in_three_steps(cx: &mut TestAppContext) {
    let mut state = connected_state();
    state.rights = Some(Rights {
        user_id: "usr_1".to_owned(),
        role: "viewer".to_owned(),
        kind: SignInKind::Person,
        scopes: Vec::new(),
    });
    state.admin.two_factor = Some(TwoFactorStatus::default());
    let (view, hub, answers, cx) = mount(state, cx);
    let sent = |at: usize| match hub.forms.lock().unwrap()[at].clone() {
        (id, FormRequest::SignIn(request)) => (id, request),
        (_, other) => panic!("sent {other:?}"),
    };
    let answer = |id, answer: SignInAnswer| {
        let result = Ok(FormAnswer::SignIn(answer));
        assert!(answers.send(HubUpdate::FormDone { id, result }).is_ok());
    };
    // A viewer has no other part of this page.
    click(cx, "nav-settings");
    click(cx, "page-tab-security");
    assert!(cx.debug_bounds("new-api-key").is_none());
    click(cx, "set-up-two-factor");
    cx.simulate_input("correct horse 42");
    cx.simulate_keystrokes("enter");
    let (id, request) = sent(0);
    assert_eq!(request, SignInRequest::SetUp("correct horse 42".to_owned()));
    answer(
        id,
        SignInAnswer::Setup(TwoFactorSetup {
            secret: "GEZDGNBVGY3TQOJQ".to_owned(), // gitleaks:allow
            uri: "otpauth://totp/LabTether:demo?secret=GEZDGNBVGY3TQOJQ".to_owned(), // gitleaks:allow
            expires_unix: 1,
        }),
    );
    cx.run_until_parked();
    assert!(cx.debug_bounds("two-factor-qr").is_some());
    cx.simulate_input("123456");
    cx.simulate_keystrokes("enter");
    let (id, request) = sent(1);
    assert_eq!(request, SignInRequest::TurnOn("123456".to_owned()));
    let codes = RecoveryCodes {
        recovery_codes: vec!["0a1b2c3d-4e5f6071".to_owned()],
    };
    answer(id, SignInAnswer::RecoveryCodes(codes.clone()));
    cx.run_until_parked();
    assert!(cx.debug_bounds("copy-recovery-codes").is_some());
    view.update(cx, |shell, _| {
        let form = shell.state.form_mut().map(|open| open.form.clone());
        assert_eq!(form, Some(Form::SignIn(SignInForm::RecoveryCodes(codes))));
    });
    click(cx, "dialog-cancel");
    view.read_with(cx, |shell, _| assert_eq!(shell.state().dialog, None));
}

/// Risk: passwords stay in the fields of the app after they were sent or after a sign-out, a
/// refusal does not say which password it means, or the log of the app gets one.
#[gpui::test]
fn an_own_password_is_sent_once_and_leaves_the_fields(cx: &mut TestAppContext) {
    let mut state = connected_state();
    state.rights = Some(Rights {
        user_id: "usr_1".to_owned(),
        role: "viewer".to_owned(),
        kind: SignInKind::Person,
        scopes: Vec::new(),
    });
    state.admin.two_factor = Some(TwoFactorStatus::default());
    let (view, hub, answers, cx) = mount(state, cx);
    click(cx, "nav-settings");
    click(cx, "page-tab-security");
    // An account at a provider has no password here.
    assert!(cx.debug_bounds("change-password").is_none());
    view.update(cx, |shell, cx| {
        if let Some(mine) = &mut shell.state.admin.two_factor {
            mine.has_password = true;
        }
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "change-password");
    let type_all = |cx: &mut VisualTestContext| {
        for (at, text) in ["old password", "correct horse", "correct horse"]
            .iter()
            .enumerate()
        {
            if at > 0 {
                cx.simulate_keystrokes("tab");
            }
            cx.simulate_input(text);
        }
    };
    let typed = |cx: &mut VisualTestContext| {
        view.update(cx, |shell, cx| {
            let typed = shell.typed_texts(cx).unwrap();
            typed.into_values().collect::<String>()
        })
    };
    type_all(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (id, request) = hub.forms.lock().unwrap()[0].clone();
    let expected = AccountRequest::ChangePassword {
        current: "old password".to_owned(),
        new: "correct horse".to_owned(),
    };
    assert_eq!(format!("{request:?}"), "Account(ChangePassword)");
    assert_eq!(request, FormRequest::Account(expected));
    assert_eq!(typed(cx), "");

    let refused = HubFailure::Refused {
        field: "current_password".to_owned(),
        why: "This password is wrong.".to_owned(),
    };
    let result = Err(refused);
    assert!(answers.send(HubUpdate::FormDone { id, result }).is_ok());
    cx.run_until_parked();
    let error = cx.debug_bounds("form-error").unwrap();
    let next = cx.debug_bounds("form-password").unwrap();
    assert!(error.bottom() <= next.top(), "{error:?} {next:?}");

    // The keyboard is in the first field again.
    type_all(cx);
    assert_ne!(typed(cx), "");
    let action = HubAction::SignOut(Target::new("usr_1", "demo"));
    let result = Ok(ActionAnswer::Done);
    let update = HubUpdate::ActionDone { action, result };
    assert!(answers.send(update).is_ok());
    cx.run_until_parked();
    view.read_with(cx, |shell, _| assert!(shell.form_inputs.is_none()));
}

/// Risk: a person tests the provider in a small window and sees no answer, because it stands
/// below the visible part of the form.
#[gpui::test]
fn the_answer_of_the_provider_is_in_sight(cx: &mut TestAppContext) {
    let (view, _hub, _answers, cx) = mount(connected_state(), cx);
    cx.simulate_resize(size(px(1000.0), px(700.0)));
    view.update_in(cx, |shell, window, cx| {
        let mut form = SsoForm::new(SsoSettings::default());
        form.test = Some(SsoTest {
            ok: false,
            error: Some("The provider does not know this client.".to_owned()),
        });
        let form = SignInForm::SingleSignOn(Box::new(form));
        shell.open_form(Form::SignIn(form), window, cx);
    });
    cx.run_until_parked();
    let answer = cx.debug_bounds("form-error").unwrap();
    let save = cx.debug_bounds("form-submit").unwrap();
    assert!(answer.bottom() <= save.top(), "{answer:?} {save:?}");
}

/// Risk: somebody with two-factor sign-in cannot get into the app at all, or one wrong code
/// means typing everything again.
#[tokio::test]
async fn the_app_asks_for_a_code_and_takes_a_second_try() {
    let hub = TestHub::start("hub-api-token", "agent-token").await;
    let key = data_encoding::BASE64.encode(&[7; 32]);
    hub.state.key().set(DataKey::parse(&key));
    let who = SignIn {
        username: "demo".to_owned(),
        password: "correct horse 42".to_owned(),
    };
    let url = hub.base_url();
    let client = HubClient::new(&url, Some("hub-api-token".to_owned())).expect("client");
    let owner = FirstAccount {
        username: who.username.clone(),
        password: who.password.clone(),
        display_name: "Demo".to_owned(),
    };
    client.create_first_account(&owner).await.expect("owner");
    let first = crate::live_sign_in::first_sign_in(&client, &who).await;
    let client = client.with_token(first.expect("sign in").token);
    let setup = client.set_up_two_factor(&who.password).await.expect("key");
    let code = code_at_time(&setup.secret, Clock::system().now_unix()).expect("code");
    let codes = client.turn_on_two_factor(&code).await.expect("turned on");

    let config = LiveHubConfig {
        hub_url: url,
        sign_in: Some(SignInWith::Password(who)),
        strict_pq: false,
        ..LiveHubConfig::default()
    };
    let (worker, mut updates) = LiveHubWorker::start(config);
    assert!(matches!(updates.recv().await, Some(HubUpdate::CodeNeeded)));
    worker.send_code("0000-0000".to_owned());
    let Some(HubUpdate::CodeRefused(HubFailure::Said(why))) = updates.recv().await else {
        panic!("a wrong code was taken");
    };
    assert_eq!(why, "This code is wrong.");
    worker.send_code(codes.recovery_codes[0].clone());
    let Some(HubUpdate::SignedIn(signed_in)) = updates.recv().await else {
        panic!("the recovery code was refused");
    };
    assert_eq!(signed_in.username, "demo");
    assert!(matches!(
        updates.recv().await,
        Some(HubUpdate::Fleet { .. })
    ));
}
