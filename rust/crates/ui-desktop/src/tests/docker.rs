//! The Containers page: a container and its log, and the forms.

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use labtether_client_core::containers::{ContainerDetailRecord, LogLineRecord};
use labtether_client_core::docker_registries::DockerRegistryRecord;
use labtether_client_core::stacks::{StackAnswer, StackDevice, StackList, StackRecord, StackText};
use labtether_ui_state::docker::{DockerRequest, LogState};
use labtether_ui_state::{
    ContainerHostItem, ContainerItem, ContainerStatus, DesktopState, Dialog, HubFailure, Rights,
    SignInKind,
};

use super::{Answers, FakeHub, click, connected_state, main_key, mount};
use crate::{DesktopShell, DockerAnswer, DockerCommand, DockerUpdate, HubUpdate};

fn state() -> DesktopState {
    let mut state = connected_state();
    let infra = &mut state.infra;
    infra.containers.set_items(vec![ContainerItem {
        id: "c1".to_owned(),
        name: "web".to_owned(),
        host_id: "docker01".to_owned(),
        host_name: "docker01".to_owned(),
        image: "nginx:1.29".to_owned(),
        status: ContainerStatus::Running,
        controlled_by: Some("d1".to_owned()),
        ..ContainerItem::default()
    }]);
    infra.container_hosts = vec![ContainerHostItem {
        id: "d1".to_owned(),
        name: "docker01".to_owned(),
        reachable: true,
        ..ContainerHostItem::default()
    }];
    let address = "tcp://docker01:2375".to_owned();
    infra.docker_addresses.insert("d1".to_owned(), address);
    state
}

fn say(answers: &Answers, update: DockerUpdate, cx: &mut VisualTestContext) {
    assert!(answers.send(HubUpdate::Docker(update)).is_ok());
    cx.run_until_parked();
}

/// The newest form that was sent.
fn sent(hub: &FakeHub) -> (u64, DockerRequest) {
    let commands = std::mem::take(&mut *hub.docker.lock().unwrap());
    let forms = commands
        .into_iter()
        .rev()
        .find_map(|command| match command {
            DockerCommand::Submit(id, request) => Some((id, request)),
            _ => None,
        });
    forms.expect("a form was sent")
}

fn form_error(view: &Entity<DesktopShell>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |shell, _| match &shell.state().dialog {
        Some(Dialog::Docker(open)) => open.error.as_ref().map(|error| error.message.clone()),
        other => panic!("no form: {other:?}"),
    })
}

/// Risk: Docker refuses a container and the form closes, so what was typed is lost and the
/// reason is not read.
#[gpui::test]
fn a_refused_container_keeps_its_form(cx: &mut TestAppContext) {
    let (view, hub, answers, cx) = mount(state(), cx);
    click(cx, "nav-containers");
    click(cx, "run-container");
    cx.simulate_input("nginx:1.29");
    click(cx, "docker-ports");
    // Enter starts a new line here. In a field of one line it sends the form.
    cx.simulate_input("8080:80");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("8443:443");
    click(cx, "docker-name");
    cx.simulate_input("site");
    cx.simulate_keystrokes("enter");
    let (id, request) = sent(&hub);
    let DockerRequest::CreateContainer { host, new } = request else {
        panic!("sent {request:?}");
    };
    assert_eq!((host.id.as_str(), new.name.as_str()), ("d1", "site"));
    assert_eq!(new.ports, ["8080:80", "8443:443"]);

    let reason = "docker01 could not start site: port is already allocated.";
    let refused = Err(HubFailure::Said(reason.to_owned()));
    say(&answers, DockerUpdate::Submitted(id, refused), cx);
    assert_eq!(form_error(&view, cx).as_deref(), Some(reason));
    click(cx, "docker-name");
    cx.simulate_keystrokes("enter");
    let (_, again) = sent(&hub);
    assert!(matches!(again, DockerRequest::CreateContainer { new, .. } if new.ports.len() == 2));
}

/// Risk: the text of a stack is lost when Compose refuses it, or the reason of Compose is not
/// on screen.
#[gpui::test]
fn a_refused_stack_keeps_its_text_and_shows_why(cx: &mut TestAppContext) {
    let (view, hub, answers, cx) = mount(state(), cx);
    click(cx, "nav-containers");
    click(cx, "view-stacks");
    let list = StackList {
        devices: vec![StackDevice {
            id: "node-nas01".to_owned(),
            name: "nas01".to_owned(),
        }],
        ..StackList::default()
    };
    say(&answers, DockerUpdate::Stacks(Ok(list)), cx);
    click(cx, "deploy-stack");
    cx.simulate_input("web");
    click(cx, "docker-compose");
    cx.simulate_input("services:");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("  web:");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("image: demo");
    click(cx, "form-submit");
    let (id, request) = sent(&hub);
    let DockerRequest::DeployStack { name, text, .. } = request else {
        panic!("sent {request:?}");
    };
    // A new line starts as far in as the one before.
    assert_eq!(
        (name.as_str(), text.text.as_str(), text.replace),
        ("web", "services:\n  web:\n  image: demo", false)
    );
    let answer = StackAnswer {
        ok: Some(false),
        output: "manifest unknown\nNothing of the stack is left.".to_owned(),
    };
    let answer = Ok(DockerAnswer::Stack(answer));
    say(&answers, DockerUpdate::Submitted(id, answer), cx);
    assert_eq!(
        form_error(&view, cx).as_deref(),
        Some("Compose did not deploy it.")
    );
    assert!(cx.debug_bounds("form-output").is_some());
    click(cx, "form-check");
    let (_, again) = sent(&hub);
    assert!(matches!(again, DockerRequest::CheckStack { text, .. } if text.text.len() > 20));
}

/// Risk: a person takes back what somebody else changed in a stack without knowing it, or loses
/// what they typed.
#[gpui::test]
fn a_stack_that_changed_meanwhile_is_replaced_only_on_purpose(cx: &mut TestAppContext) {
    let (view, hub, answers, cx) = mount(state(), cx);
    let stack = StackRecord {
        name: "web".to_owned(),
        device_id: Some("node-nas01".to_owned()),
        managed: true,
        ..StackRecord::default()
    };
    view.update_in(cx, |shell, window, cx| shell.edit_stack(&stack, window, cx));
    let id = view.read_with(cx, |shell, _| match &shell.state().dialog {
        Some(Dialog::Docker(open)) => open.id,
        other => panic!("no form: {other:?}"),
    });
    let text = |text: &str, version: &str| {
        let text = StackText {
            text: text.to_owned(),
            env: None,
            replace: true,
            version: Some(version.to_owned()),
        };
        DockerUpdate::StackText(id, Ok(text))
    };
    say(&answers, text("one", "v1"), cx);
    let deploy = |cx: &mut VisualTestContext| {
        click(cx, "form-submit");
        let (id, request) = sent(&hub);
        let DockerRequest::DeployStack { text, .. } = request else {
            panic!("sent {request:?}");
        };
        let refused = Err(HubFailure::RecordChanged);
        say(&answers, DockerUpdate::Submitted(id, refused), cx);
        // Left out, the Hub would keep a file that was cleared here.
        assert_eq!(text.env.as_deref(), Some(""));
        (text.text, text.version)
    };
    let typed = |text: &str, version: Option<&str>| (text.to_owned(), version.map(str::to_owned));
    assert_eq!(deploy(cx), typed("one", Some("v1")));
    assert!(form_error(&view, cx).is_some());
    // Pressed again after reading that, it takes the place of any text.
    assert_eq!(deploy(cx), typed("one", None));
    click(cx, "form-load");
    say(&answers, text("two", "v2"), cx);
    assert_eq!(deploy(cx), typed("two", Some("v2")));
}

/// Risk: under heavy output the rows on screen no longer belong to the lines, lines of a log
/// that was closed show up in the next one, or paused output goes on.
#[gpui::test]
fn the_log_on_screen_belongs_to_its_container(cx: &mut TestAppContext) {
    let (view, hub, answers, cx) = mount(state(), cx);
    click(cx, "nav-containers");
    click(cx, "container-row-c1");
    click(cx, "container-logs");
    // The last thing said about a log: which one to read, or none.
    let reading = |hub: &FakeHub| {
        let commands = std::mem::take(&mut *hub.docker.lock().unwrap());
        let last = commands
            .into_iter()
            .rev()
            .find_map(|command| match command {
                DockerCommand::Log(start) => Some(start.map(|start| start.id)),
                _ => None,
            });
        last.expect("a log was opened or closed")
    };
    let first = reading(&hub).expect("a log");
    say(&answers, DockerUpdate::LogOpened(first), cx);
    let lines = |log, from: usize, count: usize| DockerUpdate::Lines {
        log,
        skipped: 0,
        lines: (from..from + count)
            .map(|number| LogLineRecord {
                time: format!("2026-11-02T10:00:{:02}.{number:09}Z", number / 1_000),
                text: format!("GET /{number}"),
                is_error: false,
            })
            .collect(),
    };
    for turn in 0..9 {
        say(&answers, lines(first, turn * 1_000, 1_000), cx);
    }
    let rows = |view: &Entity<DesktopShell>, cx: &mut VisualTestContext| {
        view.read_with(cx, |shell, _| {
            let log = shell.state().infra.docker.log.as_ref().expect("a log");
            assert_eq!(shell.docker.log_list.item_count(), log.shown_count());
            let last = log.shown_count().checked_sub(1);
            let last = last.and_then(|row| log.shown_at(row));
            (log.shown_count(), last.map(|line| line.text.clone()))
        })
    };
    assert_eq!(rows(&view, cx), (5_000, Some("GET /8999".to_owned())));

    cx.simulate_keystrokes(&main_key("f"));
    cx.simulate_input("get /899");
    assert_eq!(rows(&view, cx).0, 10);
    click(cx, "log-pause");
    view.read_with(cx, |shell, _| {
        let log = shell.state().infra.docker.log.as_ref().expect("a log");
        assert!(matches!(log.state, LogState::Paused(_)));
    });
    assert_eq!(reading(&hub), None);

    click(cx, "log-close");
    click(cx, "container-logs");
    let second = reading(&hub).expect("a log");
    say(&answers, lines(first, 9_000, 10), cx);
    assert_eq!(rows(&view, cx), (0, None));
    say(&answers, lines(second, 0, 3), cx);
    assert_eq!(rows(&view, cx).0, 3);
}

/// Risk: in a small window the panel takes the room of the names, and the list says nothing.
#[gpui::test]
fn names_stay_on_screen_beside_the_panel(cx: &mut TestAppContext) {
    let (_view, _hub, _answers, cx) = mount(state(), cx);
    cx.simulate_resize(size(px(1000.0), px(700.0)));
    click(cx, "nav-containers");
    click(cx, "container-row-c1");
    assert!(cx.debug_bounds("container-detail").is_some());
    let name = cx.debug_bounds("container-name-c1").unwrap();
    assert!(name.size.width >= px(140.0), "{name:?}");
}

/// Risk: a person sees buttons that the Hub refuses, such as one that reads passwords.
#[gpui::test]
fn buttons_follow_the_rights_of_the_person(cx: &mut TestAppContext) {
    let (view, _hub, answers, cx) = mount(state(), cx);
    click(cx, "nav-containers");
    click(cx, "container-row-c1");
    let detail = ContainerDetailRecord {
        name: "web".to_owned(),
        environment: vec!["DB_PASSWORD".to_owned()],
        can_update: true,
        can_remove: true,
        ..ContainerDetailRecord::default()
    };
    let detail = Ok(Box::new(detail));
    say(
        &answers,
        DockerUpdate::Container("c1".to_owned(), detail),
        cx,
    );
    let mut shown_for = |role: &str| {
        let rights = Rights {
            user_id: "u1".to_owned(),
            role: role.to_owned(),
            kind: SignInKind::Person,
            scopes: Vec::new(),
        };
        view.update(cx, |shell, cx| {
            shell.state.rights = Some(rights);
            cx.notify();
        });
        cx.run_until_parked();
        let has_menu = cx.debug_bounds("container-more").is_some();
        if has_menu {
            click(cx, "container-more");
        }
        let shown = [
            "container-logs",
            "container-stop",
            "container-more-remove",
            "container-more-update",
            "container-values",
            "run-container",
        ]
        .map(|button| cx.debug_bounds(button).is_some());
        if has_menu {
            cx.simulate_keystrokes("escape");
        }
        shown
    };
    assert_eq!(shown_for("admin"), [true; 6]);
    let operator = [true, true, true, false, false, false];
    assert_eq!(shown_for("operator"), operator);
    // Logs can hold secrets.
    assert_eq!(shown_for("viewer"), [false; 6]);
}

/// Risk: `.env` text is dropped when deploying a stack, or private registry forms fail to submit
/// normalized server hosts and masked secrets.
#[gpui::test]
fn stack_env_and_registry_dialog_submit_checked_requests(cx: &mut TestAppContext) {
    let (_view, hub, answers, cx) = mount(state(), cx);
    click(cx, "nav-containers");
    click(cx, "view-stacks");
    let list = StackList {
        devices: vec![StackDevice {
            id: "node-nas01".to_owned(),
            name: "nas01".to_owned(),
        }],
        ..StackList::default()
    };
    say(&answers, DockerUpdate::Stacks(Ok(list)), cx);
    click(cx, "deploy-stack");
    cx.simulate_input("web");
    click(cx, "docker-compose");
    cx.simulate_input("services:\n  web:\n    image: ghcr.io/demo/app:1");
    click(cx, "docker-stack-env");
    cx.simulate_input("API_KEY=env-secret");
    click(cx, "form-submit");
    let (id, request) = sent(&hub);
    let DockerRequest::DeployStack { text, .. } = request else {
        panic!("sent {request:?}");
    };
    assert_eq!(text.env.as_deref(), Some("API_KEY=env-secret"));
    say(
        &answers,
        DockerUpdate::Submitted(
            id,
            Ok(DockerAnswer::Stack(StackAnswer {
                ok: Some(true),
                output: String::new(),
            })),
        ),
        cx,
    );

    say(
        &answers,
        DockerUpdate::Registries(Ok(vec![DockerRegistryRecord {
            id: "existing".to_owned(),
            name: "Existing".to_owned(),
            server: "index.docker.io".to_owned(),
            username: "hubuser".to_owned(),
            ..DockerRegistryRecord::default()
        }])),
        cx,
    );
    click(cx, "docker-registries");
    click(cx, "add-docker-registry");
    cx.simulate_input("GHCR");
    click(cx, "docker-registry-server");
    cx.simulate_input("https://GHCR.IO/");
    click(cx, "docker-registry-username");
    cx.simulate_input("bot");
    click(cx, "docker-registry-password");
    cx.simulate_input("tok-123");
    click(cx, "form-submit");
    let (_, request) = sent(&hub);
    let DockerRequest::SaveRegistry { id, registry } = request else {
        panic!("sent {request:?}");
    };
    assert_eq!(id, None);
    assert_eq!(registry.server, "ghcr.io");
    assert_eq!(registry.username, "bot");
    assert_eq!(registry.password.as_deref(), Some("tok-123"));
}
