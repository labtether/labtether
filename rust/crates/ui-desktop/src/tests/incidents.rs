//! Incidents on the Alerts page.

use gpui::{TestAppContext, VisualTestContext};
use labtether_ui_state::incidents::{
    IncidentDetails, IncidentEdit, IncidentRecord, IncidentRequest,
};
use labtether_ui_state::{Dialog, HubFailure, Rights, SignInKind};

use super::{Answers, FakeHub, click, connected_state, mount};
use crate::{HubUpdate, IncidentCommand, IncidentLook, IncidentUpdate};

fn resolved(revision: i64) -> IncidentDetails {
    IncidentDetails {
        incident: IncidentRecord {
            id: "inc-1".to_owned(),
            title: "nas01 offline".to_owned(),
            status: "resolved".to_owned(),
            severity: "critical".to_owned(),
            device_ids: vec!["node-nas01".to_owned()],
            opened_unix: 1_797_781_000,
            resolved_unix: Some(1_797_781_700),
            revision,
            ..IncidentRecord::default()
        },
        ..IncidentDetails::default()
    }
}

fn answer(answers: &Answers, update: IncidentUpdate, cx: &mut VisualTestContext) {
    assert!(answers.send(HubUpdate::Incidents(update)).is_ok());
    cx.run_until_parked();
}

fn open_the_resolved_one(answers: &Answers, cx: &mut VisualTestContext) {
    click(cx, "nav-alerts");
    click(cx, "tab-incidents");
    let list = vec![resolved(3).incident];
    answer(answers, IncidentUpdate::List(list), cx);
    click(cx, "resolved-incidents");
    click(cx, "incident-row-inc-1");
    let details = Box::new(resolved(3));
    answer(answers, IncidentUpdate::Details(details), cx);
}

fn last_sent(hub: &FakeHub) -> Option<(u64, IncidentRequest)> {
    let sent = hub.incidents.lock().unwrap();
    sent.iter().rev().find_map(|command| match command {
        IncidentCommand::Send(number, request) => Some((*number, (**request).clone())),
        IncidentCommand::Look(_) => None,
    })
}

/// Risk: somebody writes a review while another person saves theirs, and one of the two texts
/// is lost. Or the app goes on asking for incidents that nobody looks at.
#[gpui::test]
fn a_review_survives_somebody_who_was_faster(cx: &mut TestAppContext) {
    let (view, hub, answers, cx) = mount(connected_state(), cx);
    open_the_resolved_one(&answers, cx);
    click(cx, "incident-review");
    cx.simulate_input("Old power supply");
    cx.simulate_keystrokes("enter");
    let (number, _) = last_sent(&hub).expect("a change");

    let mut newer = resolved(4);
    newer.lessons_learned = "Keep a spare".to_owned();
    let details = IncidentUpdate::Details(Box::new(newer));
    answer(&answers, details, cx);
    let refused = IncidentUpdate::Sent(number, Err(HubFailure::IncidentChanged));
    answer(&answers, refused, cx);
    view.read_with(cx, |shell, _| {
        let Some(Dialog::Incident(dialog)) = &shell.state().dialog else {
            panic!("the dialog stays");
        };
        assert!(dialog.error.is_some());
    });
    cx.simulate_keystrokes("enter");
    let (_, request) = last_sent(&hub).expect("a change");
    let expected = IncidentRequest::Change {
        id: "inc-1".to_owned(),
        edit: IncidentEdit {
            revision: Some(4),
            root_cause: Some("Old power supply".to_owned()),
            ..IncidentEdit::default()
        },
    };
    assert_eq!(request, expected);

    view.update(cx, |shell, cx| shell.show_incidents(false, cx));
    cx.run_until_parked();
    let last = hub.incidents.lock().unwrap().last().cloned();
    assert_eq!(last, Some(IncidentCommand::Look(None)));
}

/// Risk: a viewer sees buttons that the Hub refuses.
#[gpui::test]
fn a_viewer_sees_an_incident_without_buttons(cx: &mut TestAppContext) {
    let mut state = connected_state();
    state.rights = Some(Rights {
        user_id: "u1".to_owned(),
        role: "viewer".to_owned(),
        kind: SignInKind::Person,
        scopes: Vec::new(),
    });
    let (_view, hub, answers, cx) = mount(state, cx);
    open_the_resolved_one(&answers, cx);
    assert!(cx.debug_bounds("incident-detail").is_some());
    for hidden in ["new-incident", "incident-reopen", "incident-review"] {
        assert!(cx.debug_bounds(hidden).is_none(), "{hidden}");
    }
    let look = IncidentLook {
        selected: Some("inc-1".to_owned()),
    };
    let last = hub.incidents.lock().unwrap().last().cloned();
    assert_eq!(last, Some(IncidentCommand::Look(Some(look))));
}
