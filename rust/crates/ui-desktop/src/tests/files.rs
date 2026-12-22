//! The Files page with a stand-in for the Hub.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Entity, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px, size};
use labtether_client_core::files::{DeviceFile, DeviceFileKind, FileList};
use labtether_ui_state::files::{FileChange, TransferWay};
use labtether_ui_state::{DesktopState, HubFailure, NodeRecord, Rights, SignInKind};

use super::{Answers, FakeHub, click, connected_state, mount, node};
use crate::{DesktopShell, FileCommand, FileUpdate, HubUpdate, NotTransferred};

fn state(role: &str) -> DesktopState {
    let mut state = connected_state();
    let mut nas: NodeRecord = node("node-nas01", "nas01", "online").into();
    nas.connected = true;
    nas.summary.capabilities = vec!["files".to_owned()];
    state.set_nodes(vec![nas]);
    state.rights = Some(Rights {
        user_id: "usr_1".to_owned(),
        role: "operator".to_owned(),
        kind: SignInKind::ApiKey,
        scopes: match role {
            // The app does not connect without the first two.
            "reader" => ["assets:read", "alerts:read", "files:read"]
                .map(str::to_owned)
                .to_vec(),
            _ => vec!["*".to_owned()],
        },
    });
    state
}

fn file(name: &str, kind: DeviceFileKind) -> DeviceFile {
    DeviceFile {
        name: name.to_owned(),
        kind,
        size: 312,
        modified: 1_797_781_735,
        ..DeviceFile::default()
    }
}

fn last(hub: &FakeHub) -> FileCommand {
    hub.files.lock().unwrap().last().cloned().unwrap()
}

/// Answers the last question with these files in `/srv`.
fn fill(files: Vec<DeviceFile>, hub: &FakeHub, answers: &Answers, cx: &mut VisualTestContext) {
    let FileCommand::Open { number, .. } = last(hub) else {
        panic!("{:?}", last(hub));
    };
    let list = FileList {
        path: "/srv".to_owned(),
        root: "/srv".to_owned(),
        files,
        truncated: false,
    };
    answer(FileUpdate::Folder(number, Ok(list)), answers, cx);
}

fn answer(update: FileUpdate, answers: &Answers, cx: &mut VisualTestContext) {
    assert!(answers.send(HubUpdate::Files(update)).is_ok());
    cx.run_until_parked();
}

fn open_nas01<'a>(
    role: &str,
    files: Vec<DeviceFile>,
    cx: &'a mut TestAppContext,
) -> (
    Entity<DesktopShell>,
    Arc<FakeHub>,
    Answers,
    &'a mut VisualTestContext,
) {
    let (view, hub, answers, cx) = mount(state(role), cx);
    cx.simulate_resize(size(px(1_000.0), px(700.0)));
    click(cx, "nav-devices");
    click(cx, "device-row-node-nas01");
    click(cx, "device-files");
    fill(files, &hub, &answers, cx);
    (view, hub, answers, cx)
}

/// Risk: a click deletes a file without a question, or one that the device refused to delete
/// leaves the list.
#[gpui::test]
fn deleting_asks_first_and_a_refusal_stays_in_view(cx: &mut TestAppContext) {
    let files = vec![file("notes.txt", DeviceFileKind::File)];
    let (view, hub, answers, cx) = open_nas01("operator", files, cx);
    click(cx, "file-menu-/srv/notes.txt");
    click(cx, "file-menu-/srv/notes.txt-delete");
    assert_eq!(hub.files.lock().unwrap().len(), 1, "nothing was sent yet");
    click(cx, "file-submit");
    let FileCommand::Change { number, change, .. } = last(&hub) else {
        panic!("{:?}", last(&hub));
    };
    assert_eq!(change, FileChange::Delete("/srv/notes.txt".to_owned()));
    // A second click while the device has not answered must not send it again.
    click(cx, "file-submit");
    assert_eq!(hub.files.lock().unwrap().len(), 2);

    let why = "The agent may not delete /srv/notes.txt.".to_owned();
    let refused = FileUpdate::Changed(number, Err(HubFailure::Said(why)));
    answer(refused, &answers, cx);
    assert!(cx.debug_bounds("file-error").is_some());
    view.read_with(cx, |shell, _| {
        assert_eq!(shell.state().access.files.files().len(), 1);
    });
}

/// Risk: somebody who may only read is offered changes that the Hub refuses, or cannot look at
/// a folder.
#[gpui::test]
fn a_reader_can_look_and_download_only(cx: &mut TestAppContext) {
    let files = vec![file("notes.txt", DeviceFileKind::File)];
    let (_view, _hub, _answers, cx) = open_nas01("reader", files, cx);
    for hidden in ["files-upload", "files-new-folder"] {
        assert!(cx.debug_bounds(hidden).is_none(), "{hidden}");
    }
    click(cx, "file-menu-/srv/notes.txt");
    assert!(
        cx.debug_bounds("file-menu-/srv/notes.txt-download")
            .is_some()
    );
    assert!(cx.debug_bounds("file-menu-/srv/notes.txt-delete").is_none());
}

/// Risk: an upload replaces a file on the device without a question.
#[gpui::test]
fn an_upload_replaces_a_file_only_when_told(cx: &mut TestAppContext) {
    let (_view, hub, answers, cx) = open_nas01("operator", Vec::new(), cx);
    click(cx, "files-upload");
    let local = PathBuf::from("/home/demo/notes.txt");
    cx.simulate_path_prompt_response(|_| Some(vec![local.clone()]));
    cx.run_until_parked();
    let sent = |hub: &FakeHub| {
        let FileCommand::Transfer {
            number,
            way: TransferWay::Upload,
            path,
            overwrite,
            ..
        } = last(hub)
        else {
            panic!("{:?}", last(hub));
        };
        assert_eq!(path, "/srv/notes.txt");
        (number, overwrite)
    };
    let (number, overwrite) = sent(&hub);
    assert!(!overwrite);
    let exists = FileUpdate::Transferred(number, Err(NotTransferred::Exists));
    answer(exists, &answers, cx);
    click(cx, format!("transfer-replace-{number}").leak());
    let (again, overwrite) = sent(&hub);
    assert!(overwrite && again != number);
}

/// Risk: a folder with many files builds every row on every frame, so scrolling stutters.
#[gpui::test]
fn a_folder_of_10000_files_builds_only_the_rows_in_view(cx: &mut TestAppContext) {
    let files = (0..10_000)
        .map(|i| file(&format!("f{i:05}"), DeviceFileKind::File))
        .collect();
    let (_view, _hub, _answers, cx) = open_nas01("reader", files, cx);
    let rows: Vec<&'static str> = (0..10_000)
        .map(|i| &*format!("file-row-/srv/f{i:05}").leak())
        .collect();
    let built = |cx: &mut VisualTestContext| {
        let is_built = |row: &&&'static str| cx.debug_bounds(row).is_some();
        rows.iter().filter(is_built).count()
    };
    // Rows are 36 px high, so at most 20 fit.
    assert!((5..=20).contains(&built(cx)), "{} rows built", built(cx));
    let position = point(px(600.0), px(500.0));
    cx.simulate_mouse_move(position, None, gpui::Modifiers::none());
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.0), px(-900_000.0))),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("file-row-/srv/f09999").is_some());
    assert!((5..=20).contains(&built(cx)), "{} rows built", built(cx));
}
