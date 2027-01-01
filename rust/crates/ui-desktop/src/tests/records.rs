//! The forms for schedules and the like, as a person uses them.

use labtether_client_core::record_edits::{RecordDraft, ScheduleDraft};
use labtether_ui_state::{HubFailure, ScheduleItem};

use super::*;

fn schedule(cron: &str, targets: &[&str], version: &str) -> ScheduleItem {
    ScheduleItem {
        id: "s1".to_owned(),
        name: "Scrub".to_owned(),
        cron: cron.to_owned(),
        command: "zpool scrub tank".to_owned(),
        target_ids: targets.iter().map(|&id| id.to_owned()).collect(),
        enabled: true,
        version: version.to_owned(),
        ..ScheduleItem::default()
    }
}

fn sent(hub: &FakeHub, at: usize) -> (u64, Option<String>, ScheduleDraft) {
    match hub.forms.lock().unwrap()[at].clone() {
        (
            id,
            FormRequest::SaveRecord {
                id: record, draft, ..
            },
        ) => match draft {
            RecordDraft::Schedule(draft) => (id, record, draft),
            other => panic!("sent {other:?}"),
        },
        (_, other) => panic!("sent {other:?}"),
    }
}

fn error_at(view: &Entity<DesktopShell>, cx: &mut VisualTestContext) -> Option<(String, bool)> {
    let shown = cx.debug_bounds("form-error").is_some();
    view.update(cx, |shell, _| {
        let error = shell.state.form_mut()?.error.clone()?;
        Some((error.message, error.field.is_some() && shown))
    })
}

/// Risk: a person cannot choose a device from the keyboard, or the reason why the Hub refused a
/// schedule stands nowhere and what was typed is gone.
#[gpui::test]
fn a_refused_schedule_says_why_beside_the_field_and_keeps_the_text(cx: &mut TestAppContext) {
    let (view, hub, answers, cx) = mount(connected_state(), cx);
    click(cx, "nav-automations");
    click(cx, "page-tab-schedules");
    click(cx, "new-schedule");
    cx.simulate_input("Scrub");
    click(cx, "form-time");
    cx.simulate_input("04:30");
    click(cx, "form-command");
    cx.simulate_input("zpool scrub tank");
    assert!(cx.debug_bounds("form-next-run").is_some());
    click(cx, "form-targets");
    cx.simulate_input("nas");
    // Takes the first row instead of sending the form.
    press_enter(cx);
    assert!(hub.forms.lock().unwrap().is_empty());
    cx.simulate_keystrokes("escape");
    click(cx, "form-submit");
    let (id, record, draft) = sent(&hub, 0);
    assert_eq!(record, None);
    assert_eq!(draft.cron_expr.as_deref(), Some("30 4 * * *"));
    assert_eq!(draft.targets, Some(vec!["node-nas01".to_owned()]));

    let result = Err(HubFailure::Refused {
        field: "command".to_owned(),
        why: "This command is not allowed.".to_owned(),
    });
    assert!(answers.send(HubUpdate::FormDone { id, result }).is_ok());
    cx.run_until_parked();
    let said = Some(("This command is not allowed.".to_owned(), true));
    assert_eq!(error_at(&view, cx), said);
    click(cx, "form-submit");
    assert_eq!(sent(&hub, 1).2, draft);
}

/// Risk: two people edit one schedule, and saving takes back the time that the other one set,
/// or loses the device that this person added.
#[gpui::test]
fn a_schedule_that_someone_else_changed_keeps_both_changes(cx: &mut TestAppContext) {
    let mut state = connected_state();
    let before = schedule("0 3 * * *", &["node-nas01"], "v1");
    state.automation.set_schedules(vec![before]);
    let (view, hub, answers, cx) = mount(state, cx);
    click(cx, "nav-automations");
    click(cx, "page-tab-schedules");
    click(cx, "schedule-menu-s1");
    click(cx, "schedule-menu-s1-edit");
    click(cx, "form-targets");
    // The whole row can be clicked, not only its words.
    let row = cx.debug_bounds("choice-node-pve01").expect("a row");
    assert!(row.size.width > gpui::px(400.0), "{row:?}");
    click(cx, "choice-node-pve01");
    cx.simulate_keystrokes("escape");
    click(cx, "form-submit");
    let (id, record, draft) = sent(&hub, 0);
    assert_eq!(record.as_deref(), Some("s1"));
    // Only what is different is sent.
    assert_eq!((draft.cron_expr, draft.name), (None, None));
    let both = ["node-nas01", "node-pve01"].map(str::to_owned).to_vec();
    assert_eq!(draft.targets.as_ref(), Some(&both));

    view.update(cx, |shell, _| {
        let now = schedule("15 5 * * 0", &["node-nas01"], "v2");
        shell.state.automation.set_schedules(vec![now]);
    });
    let result = Err(HubFailure::RecordChanged);
    assert!(answers.send(HubUpdate::FormDone { id, result }).is_ok());
    cx.run_until_parked();
    assert!(error_at(&view, cx).is_some());
    click(cx, "form-submit");
    let (_, _, draft) = sent(&hub, 1);
    assert_eq!(draft.version.as_deref(), Some("v2"));
    assert_eq!((draft.cron_expr, draft.targets), (None, Some(both)));
}
