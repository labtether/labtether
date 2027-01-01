//! The form for a notification channel: how the Hub reaches it, and which alerts it gets.

use std::ops::Range;

use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, Stateful,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, uniform_list,
};
use labtether_ui_kit::{field_label, solid, theme};
use labtether_ui_state::forms::{ChannelForm, Field, Form, OpenForm, SignInWith};
use labtether_ui_state::{AlertLevel, ChannelKind, Dialog, MailSecurity};

use super::Ui;
use super::channels::target_names;
use super::forms::{choices, column, field, meaning, problem, tick_row};
use super::parts::{on_click, row_end};
use crate::DesktopShell;

/// Room for the focus ring, which the scrolling block would cut off.
const RING: f32 = 3.0;
const ROW: f32 = 36.0;
const LIST_HEIGHT: f32 = 180.0;

/// Phones are last, because a Hub without any does not offer them.
const KINDS: [(ChannelKind, &str); 5] = [
    (ChannelKind::Email, "Email"),
    (ChannelKind::Ntfy, "ntfy"),
    (ChannelKind::Gotify, "Gotify"),
    (ChannelKind::Slack, "Slack"),
    (ChannelKind::Phone, "iPhone"),
];
const SECURITY: [(MailSecurity, &str); 3] = [
    (MailSecurity::Starttls, "STARTTLS, port 587"),
    (MailSecurity::Tls, "TLS, port 465"),
    (MailSecurity::None, "None, port 25"),
];
const LEVELS: [(AlertLevel, &str); 3] = [
    (AlertLevel::All, "All"),
    (AlertLevel::Warning, "Warnings and critical"),
    (AlertLevel::Critical, "Critical"),
];

type Choice = (String, &'static str, bool, fn(&mut Form, usize));

pub(super) const fn kind_name(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::Email => KINDS[0].1,
        ChannelKind::Ntfy => KINDS[1].1,
        ChannelKind::Gotify => KINDS[2].1,
        ChannelKind::Slack => KINDS[3].1,
        ChannelKind::Phone => KINDS[4].1,
    }
}

/// A form that is higher than the window scrolls between its title and its buttons.
pub(super) fn scrolling(content: Div) -> Stateful<Div> {
    div()
        .id("form-scroll")
        .min_h(px(0.0))
        .mx(px(-RING))
        .p(px(RING))
        .overflow_y_scroll()
        .child(content)
}

/// What became of the test message.
pub(super) fn test_result(form: &ChannelForm) -> Option<Div> {
    let test = form.test.as_ref()?;
    Some(match (&test.error, form.kind) {
        (_, ChannelKind::Phone) if test.ok => meaning("Apple took the test message."),
        _ if test.ok => meaning("The server took the test message."),
        (Some(error), _) => problem(error.clone()),
        (None, _) => problem("The server did not take the test message."),
    })
}

pub(super) fn render(
    ui: &Ui,
    open: &OpenForm,
    form: &ChannelForm,
    cx: &Context<DesktopShell>,
) -> Div {
    let specs = open.form.fields();
    let text = |wanted: Field| {
        let spec = specs.iter().find(|spec| spec.field == wanted)?;
        Some(field(ui, open, *spec).flex_1().min_w(px(0.0)))
    };
    let row = |left, right| {
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(16.0))
            .children(text(left))
            .children(text(right))
    };
    let has = |wanted: Field| specs.iter().any(|spec| spec.field == wanted);
    let is_mail = form.kind == ChannelKind::Email;
    column()
        .when(form.saved.is_none(), |block| {
            block.child(kinds(ui, form.kind, cx))
        })
        .children(text(Field::Name))
        .children(match form.kind {
            ChannelKind::Email => Some(row(Field::Address, Field::Port)),
            ChannelKind::Ntfy => Some(row(Field::Address, Field::Topic)),
            _ => text(Field::Address),
        })
        .when(is_mail, |block| block.child(security(form.security, cx)))
        .when(form.kind == ChannelKind::Ntfy, |block| {
            block.child(sign_in(form.sign_in, cx))
        })
        .children(text(Field::Token))
        .when(has(Field::Username), |block| {
            block.child(row(Field::Username, Field::Password))
        })
        .when(is_mail, |block| {
            block.child(row(Field::Sender, Field::Recipients))
        })
        .when(form.may_have_own_ca(), |block| {
            block.child(certificate(form.own_ca, cx))
        })
        .children(text(Field::CaCertificate))
        .child(level(form.level, cx))
        .child(targets(ui, form, cx))
}

fn change(form: &mut Form, change: impl FnOnce(&mut ChannelForm)) {
    if let Form::Channel(form) = form {
        form.test = None;
        change(form);
    }
}

fn kinds(ui: &Ui, chosen: ChannelKind, cx: &Context<DesktopShell>) -> Div {
    let hub = ui.state.channels.as_ref();
    let has_phones = hub.is_some_and(|hub| hub.phones_ready && hub.phones > 0);
    let shown = KINDS
        .into_iter()
        .filter(|(kind, _)| *kind != ChannelKind::Phone || has_phones);
    let options = shown.map(|(kind, label)| -> Choice {
        let choose = |form: &mut Form, index: usize| change(form, |it| it.kind = KINDS[index].0);
        let id = format!("channel-{}", kind.slug());
        (id, label, kind == chosen, choose)
    });
    choices("Send to", options, cx)
}

fn security(chosen: MailSecurity, cx: &Context<DesktopShell>) -> Div {
    let options = SECURITY.map(|(security, label)| -> Choice {
        let choose = |form: &mut Form, index: usize| {
            change(form, |it| it.security = SECURITY[index].0);
        };
        let word = label.split(',').next().unwrap_or_default();
        let id = format!("mail-{}", word.to_lowercase());
        (id, label, security == chosen, choose)
    });
    choices("Encryption", options, cx)
}

fn sign_in(chosen: SignInWith, cx: &Context<DesktopShell>) -> Div {
    let options = SignInWith::ALL.map(|with| -> Choice {
        let choose = |form: &mut Form, index: usize| {
            change(form, |it| it.sign_in = SignInWith::ALL[index]);
        };
        let id = format!("sign-in-{}", with.label().to_lowercase());
        (id, with.label(), with == chosen, choose)
    });
    choices("Sign in with", options, cx)
}

fn certificate(own: bool, cx: &Context<DesktopShell>) -> Div {
    let choose = |form: &mut Form, index: usize| change(form, |it| it.own_ca = index == 1);
    let options: [Choice; 2] = [
        ("ca-public".to_owned(), "Public CA", !own, choose),
        ("ca-own".to_owned(), "Own CA", own, choose),
    ];
    choices("Server certificate", options, cx)
}

fn level(chosen: AlertLevel, cx: &Context<DesktopShell>) -> Div {
    let options = LEVELS.map(|(level, label)| -> Choice {
        let choose = |form: &mut Form, index: usize| {
            change(form, |it| it.level = LEVELS[index].0);
        };
        let id = format!("alerts-{}", level.slug());
        (id, label, level == chosen, choose)
    });
    choices("Alerts", options, cx)
}

fn targets(ui: &Ui, form: &ChannelForm, cx: &Context<DesktopShell>) -> Div {
    let choose = |form: &mut Form, index: usize| change(form, |it| it.narrowed = index == 1);
    let options: [Choice; 2] = [
        ("targets-all".to_owned(), "All", !form.narrowed, choose),
        (
            "targets-chosen".to_owned(),
            "Chosen devices and groups",
            form.narrowed,
            choose,
        ),
    ];
    choices("Devices", options, cx)
        .gap(px(8.0))
        .when(form.narrowed, |block| {
            // The list is longer than its window, so the label says what is ticked.
            let names = target_names(ui.state, &form.group_ids, &form.device_ids);
            let chosen = names.unwrap_or_else(|| "none yet".to_owned());
            block.child(field_label(
                format!("Chosen: {chosen}"),
                target_list(ui, cx),
            ))
        })
}

/// Groups first, then devices. Only the rows in view are built.
fn target_list(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let count = ui.state.infra.groups.len() + ui.state.nodes.len();
    if count == 0 {
        return meaning("No devices yet");
    }
    let build = |shell: &mut DesktopShell,
                 range: Range<usize>,
                 _: &mut Window,
                 cx: &mut Context<DesktopShell>| {
        range
            .filter_map(|index| target(shell, index, cx))
            .collect::<Vec<_>>()
    };
    let rows = uniform_list("channel-targets", count, cx.processor(build))
        .h(px(LIST_HEIGHT.min(ROW * count as f32)))
        .w_full();
    div()
        .p(px(4.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(solid(theme().field_line))
        .child(rows)
}

fn target(shell: &DesktopShell, index: usize, cx: &Context<DesktopShell>) -> Option<AnyElement> {
    let state = shell.state();
    let Some(Dialog::Form(open)) = &state.dialog else {
        return None;
    };
    let Form::Channel(form) = &open.form else {
        return None;
    };
    let groups = &state.infra.groups;
    let group = groups.get(index);
    let (id, name) = match group {
        Some(group) => (group.id.clone(), group.name.clone()),
        None => {
            let id = &state.nodes.get(index - groups.len())?.asset_id;
            (id.clone(), state.device_name(id).to_owned())
        }
    };
    let is_group = group.is_some();
    let ids = if is_group {
        &form.group_ids
    } else {
        &form.device_ids
    };
    let row = tick_row(format!("target-{id}"), name, ids.contains(&id))
        .w_full()
        .when(is_group, |row| row.child(row_end("Group")))
        .on_click(on_click(cx, move |shell, _, cx| {
            let toggle = |form: &mut ChannelForm| {
                if is_group {
                    form.toggle_group(&id);
                } else {
                    form.toggle_device(&id);
                }
            };
            shell.change_form(|form| change(form, toggle), cx);
        }));
    Some(row.into_any_element())
}
