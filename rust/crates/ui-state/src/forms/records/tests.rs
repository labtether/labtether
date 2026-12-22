use std::collections::HashMap;

use labtether_client_core::connections::{ConnectionDraft, ConnectionRecord};
use labtether_client_core::record_edits::{ActionDraft, ScheduleDraft, StepRecord, WebhookDraft};

use super::*;
use crate::{ActionItem, ScheduleItem, WebhookItem};

/// The text fields as the app fills them in, with what a person then types.
fn typed(form: &RecordForm, by_hand: &[(Field, &str)]) -> HashMap<Field, String> {
    let mut texts: HashMap<Field, String> = form.texts().into_iter().collect();
    texts.extend(
        by_hand
            .iter()
            .map(|&(field, text)| (field, text.to_owned())),
    );
    texts
}

fn draft(form: &RecordForm, texts: &HashMap<Field, String>) -> Result<RecordDraft, FormError> {
    let read = |field| texts.get(&field).cloned().unwrap_or_default();
    match form.request(Typed(&read))? {
        FormRequest::SaveRecord { draft, .. } => Ok(draft),
        other => panic!("{other:?}"),
    }
}

fn schedule(cron: &str) -> ScheduleItem {
    ScheduleItem {
        id: "sch-1".to_owned(),
        name: "Scrub".to_owned(),
        cron: cron.to_owned(),
        command: "zpool scrub tank".to_owned(),
        target_ids: vec!["nas01".to_owned()],
        enabled: true,
        version: "v1".to_owned(),
        ..ScheduleItem::default()
    }
}

/// Risk: opening a schedule and saving it without a change moves it to another time, or a time
/// that is not simple is shown as a simple one that means something else.
#[test]
fn a_schedule_keeps_its_time_in_the_simple_choices() {
    for (cron, when) in [
        ("0 3 * * *", When::EveryDay),
        ("15 * * * *", When::EveryHour),
        ("30 6 * * 1-5", When::Weekdays),
        ("5 22 * * 0", When::EveryWeek),
        ("0 3 * * 7", When::Cron),
        ("0 03 * * *", When::Cron),
        ("0 3 1 * *", When::Cron),
        ("*/15 * * * *", When::Cron),
        ("0 3 * * 1,4", When::Cron),
    ] {
        let form = ScheduleForm::from(&schedule(cron));
        assert_eq!(form.when, when, "{cron}");
        let form = RecordForm::from(RecordKind::Schedule(form));
        let texts = typed(&form, &[]);
        let sent = draft(&form, &texts).unwrap();
        let nothing = ScheduleDraft {
            version: Some("v1".to_owned()),
            ..ScheduleDraft::default()
        };
        assert_eq!(sent, RecordDraft::Schedule(nothing), "{cron}");
    }
}

/// Risk: the app shows another next run than the one that the Hub uses, or takes a time that
/// does not exist.
#[test]
fn the_next_run_is_in_utc_and_a_wrong_time_is_named() {
    let form = ScheduleForm {
        when: When::EveryWeek,
        weekday: 0,
        ..ScheduleForm::default()
    };
    let next = |time: &str| {
        let read = |_| time.to_owned();
        // Tuesday, 22 December 2026, 10:00 UTC.
        form.next_run_unix(Typed(&read), 1_797_933_600)
    };
    // Sunday, 27 December 2026, 03:00 UTC.
    assert_eq!(next("3:00"), Ok(1_798_340_400));
    for wrong in ["", "24:00", "3", "3:5", "12:60"] {
        assert_eq!(next(wrong).unwrap_err().field, Some(Field::Time), "{wrong}");
    }
}

/// Risk: two people change one schedule. Saving again takes back what the other one saved, or
/// loses what this person chose.
#[test]
fn a_changed_schedule_keeps_both_changes() {
    let mut mine = ScheduleForm::from(&schedule("0 3 * * *"));
    mine.targets.push("pve01".to_owned());
    let mut form = RecordForm::from(RecordKind::Schedule(mine));

    let mut state = DesktopState::default();
    let mut theirs = schedule("0 5 * * 1");
    theirs.version = "v2".to_owned();
    theirs.name = "Weekly scrub".to_owned();
    state.automation.set_schedules(vec![theirs]);
    let texts = typed(&form, &[]);
    let read = |field| texts.get(&field).cloned().unwrap_or_default();
    form.catch_up(&state, Typed(&read));

    // The app puts the new texts in the fields that nobody touched.
    let sent = draft(&form, &typed(&form, &[])).unwrap();
    let only_mine = ScheduleDraft {
        version: Some("v2".to_owned()),
        targets: Some(vec!["nas01".to_owned(), "pve01".to_owned()]),
        ..ScheduleDraft::default()
    };
    assert_eq!(sent, RecordDraft::Schedule(only_mine));
}

/// Risk: a script of several lines, which the field shows as one line, is saved as one line
/// when somebody only renames the action.
#[test]
fn a_script_of_several_lines_survives_a_rename() {
    let script = StepRecord {
        name: "Check".to_owned(),
        target: "nas01".to_owned(),
        command: "set -e\nzpool status -x\n".to_owned(),
    };
    let action = ActionItem {
        id: "act-1".to_owned(),
        name: "Disks".to_owned(),
        steps: vec![script.clone()],
        version: "v1".to_owned(),
        ..ActionItem::default()
    };
    let form = RecordForm::from(RecordKind::Action(ActionForm::from(&action)));
    let renamed = typed(&form, &[(Field::Name, "All disks")]);
    let expected = ActionDraft {
        version: Some("v1".to_owned()),
        name: Some("All disks".to_owned()),
        ..ActionDraft::default()
    };
    assert_eq!(draft(&form, &renamed), Ok(RecordDraft::Action(expected)));

    let mut other = typed(&form, &[(Field::StepCommand(0), "zpool list")]);
    let Ok(RecordDraft::Action(sent)) = draft(&form, &other) else {
        panic!("accepted");
    };
    let steps = sent.steps.expect("the command changed");
    assert_eq!(
        (&*steps[0].name, &*steps[0].command),
        ("Check", "zpool list")
    );

    other.insert(Field::StepCommand(0), "  ".to_owned());
    let refused = draft(&form, &other).unwrap_err();
    assert_eq!(refused.field, Some(Field::StepCommand(0)));
}

/// Risk: a webhook with no event chosen gets every event, because the Hub reads an empty list
/// that way, or a rename narrows a webhook that got every event.
#[test]
fn a_webhook_gets_only_the_events_that_were_chosen() {
    let webhook = WebhookItem {
        id: "wh-1".to_owned(),
        name: "Discord".to_owned(),
        url: "https://hooks.example.com/1".to_owned(),
        version: "v1".to_owned(),
        ..WebhookItem::default()
    };
    let everything = WebhookForm::from(&webhook);
    assert_eq!(everything.events, [true; EVENTS.len()]);
    let mut form = RecordForm::from(RecordKind::Webhook(everything));
    let renamed = typed(&form, &[(Field::Name, "Chat")]);
    let expected = WebhookDraft {
        version: Some("v1".to_owned()),
        name: Some("Chat".to_owned()),
        ..WebhookDraft::default()
    };
    assert_eq!(draft(&form, &renamed), Ok(RecordDraft::Webhook(expected)));

    let RecordKind::Webhook(chosen) = &mut form.kind else {
        unreachable!();
    };
    for event in 0..EVENTS.len() {
        chosen.toggle(event);
    }
    let refused = draft(&form, &renamed).unwrap_err();
    assert_eq!(refused.field, Some(Field::Events));
}

/// Risk: a new name for a connection sends the certificate or an empty secret with it, so the
/// saved ones are lost, or the Hub keeps trusting a certificate that the person took away.
#[test]
fn a_connection_sends_only_what_is_different() {
    let saved = ConnectionRecord {
        id: "link-1".to_owned(),
        name: "Rack".to_owned(),
        address: "https://pve01:8006".to_owned(),
        token_id: "labtether@pve!hub".to_owned(),
        fingerprint: Some("AB:CD".to_owned()),
        version: "v1".to_owned(),
        ..ConnectionRecord::default()
    };
    let mut form = RecordForm::from(RecordKind::Connection(ConnectionForm::from(&saved)));
    let sent = draft(&form, &typed(&form, &[(Field::Name, "Basement")])).unwrap();
    let mut only_name = ConnectionDraft {
        version: Some("v1".to_owned()),
        name: Some("Basement".to_owned()),
        ..ConnectionDraft::default()
    };
    assert_eq!(sent, RecordDraft::Connection(only_name.clone()));
    assert!(!only_name.changes_access());

    if let RecordKind::Connection(form) = &mut form.kind {
        form.check = CertificateCheck::Known;
    }
    let sent = draft(&form, &typed(&form, &[(Field::Name, "Basement")])).unwrap();
    only_name.fingerprint = Some(String::new());
    assert_eq!(sent, RecordDraft::Connection(only_name));
}
