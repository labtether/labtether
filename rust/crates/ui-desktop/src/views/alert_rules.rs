//! The alert rules, beside the list of alerts.

use gpui::{Context, Div, ParentElement, StatefulInteractiveElement, Styled, div, px};
use labtether_client_core::record_edits::RecordKind as Kind;
use labtether_ui_kit::{TextStyles, Tone, detail_panel, secondary_button, small};
use labtether_ui_state::forms::records::{AlertRuleForm, RecordKind};
use labtether_ui_state::{AlertRuleItem, HubAction, Target};

use super::parts::{ActionMenu, DOT, close_panel, on_click, state_word};
use super::record_buttons::{edit_item, opens_new};
use super::{PageView, Ui};
use crate::DesktopShell;

/// Adds the button that shows the rules, and the rules while they show.
pub(super) fn beside(page: PageView, ui: &Ui, cx: &Context<DesktopShell>) -> PageView {
    if !ui.state.has_loaded(ui.state.active_page) {
        return page;
    }
    let button = secondary_button("alert-rules", "Alert rules");
    page.action(button.on_click(on_click(cx, |shell, _, cx| {
        let shown = &mut shell.state.automation.show_alert_rules;
        *shown = !*shown;
        cx.notify();
    })))
    .panel(
        "alert-rules",
        ui.state.automation.show_alert_rules.then(|| rules(ui, cx)),
    )
}

fn rules(ui: &Ui, cx: &Context<DesktopShell>) -> Div {
    let rules = &ui.state.automation.alert_rules;
    let empty = rules
        .is_empty()
        .then(|| div().text_meta().child("No alert rules yet"));
    let new = ui.state.may_save(Kind::AlertRule).then(|| {
        let form = || RecordKind::AlertRule(AlertRuleForm::default());
        let button = small(secondary_button("new-alert-rule", "New alert rule"));
        div().flex().child(opens_new(button, form, cx))
    });
    detail_panel("Alert rules", close_panel(cx))
        .children(empty)
        .children(rules.iter().map(|rule| row(ui, rule, cx)))
        .children(new)
}

fn row(ui: &Ui, rule: &AlertRuleItem, cx: &Context<DesktopShell>) -> Div {
    let device = rule.asset_id.as_deref();
    let device = device.map_or("Every device", |id| ui.state.device_name(id));
    let (tone, state) = state(ui, rule);
    let target = Target::new(&*rule.id, &*rule.name);
    let menu = ActionMenu::new(ui, format!("rule-menu-{}", rule.id), &rule.name, cx);
    let menu =
        edit_item(menu, ui, Kind::AlertRule, &rule.id).hub(HubAction::DeleteAlertRule(target));
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .child(div().text_name().truncate().child(rule.name.clone()))
                .child(div().text_meta().child(rule.condition()))
                .child(
                    div()
                        .text_meta()
                        .truncate()
                        .child(format!("{device}{DOT}{}", rule.severity.label())),
                )
                .children(state.map(|state| state_word(tone, state))),
        )
        .children(menu.build())
}

/// What there is to say about a rule: nothing while it watches and nothing is wrong.
fn state(ui: &Ui, rule: &AlertRuleItem) -> (Tone, Option<String>) {
    let quiet = |word: &str| (Tone::Neutral, Some(word.to_owned()));
    match rule.firing {
        _ if !rule.enabled => quiet("Off"),
        0 if !rule.is_measured(ui.state.nodes.iter()) => {
            quiet(&format!("No device sends {}", rule.measurement.label()))
        }
        0 => (Tone::Neutral, None),
        1 => (Tone::Bad, Some("Open on 1 device".to_owned())),
        count => (Tone::Bad, Some(format!("Open on {count} devices"))),
    }
}
