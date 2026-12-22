//! What a person does on the Files page, and what the Hub answers.

use std::path::{Path, PathBuf};

use gpui::{AppContext, Context, PathPromptOptions, Window};
use labtether_ui_kit::TextInput;
use labtether_ui_state::files::{
    FileDialog, FileQuestion, FileTransfer, FolderQuestion, Opened, Preview, TransferState,
    TransferWay, file_name, parent,
};
use labtether_ui_state::{Dialog, HubFailure, Page, Target, ToastLevel};

use crate::DesktopShell;
use crate::live_files::{FileCommand, FileUpdate, NotTransferred};

const NO_HUB: &str = "Not connected to a Hub.";

impl DesktopShell {
    /// Opens the first folder that a device offers. Every "Files" button leads here.
    pub(crate) fn open_files_of(&mut self, device: Target, cx: &mut Context<Self>) {
        self.state.select_page(Page::Files);
        let files = &mut self.state.access.files;
        if files.device() == Some(&device) {
            self.reload_files();
        } else {
            files.set_device(Some(device));
            self.clear_files_filter(cx);
            self.open_folder(String::new(), cx);
        }
        cx.notify();
    }

    pub(crate) fn leave_device_files(&mut self, cx: &mut Context<Self>) {
        self.state.access.files.set_device(None);
        self.clear_files_filter(cx);
        cx.notify();
    }

    pub(crate) fn open_folder(&mut self, path: String, cx: &mut Context<Self>) {
        self.look_into(FolderQuestion { path, text: None });
        cx.notify();
    }

    /// Looks for the text in the filter field in all folders below this one.
    pub(crate) fn search_files_below(&mut self, cx: &mut Context<Self>) {
        let files = &self.state.access.files;
        let question = FolderQuestion {
            path: files.path().to_owned(),
            text: Some(files.name_filter().to_owned()),
        };
        self.look_into(question);
        cx.notify();
    }

    pub(crate) fn toggle_hidden_files(&mut self, cx: &mut Context<Self>) {
        self.state.access.files.toggle_hidden();
        self.look_into(self.state.access.files.same_again());
        cx.notify();
    }

    /// Asks for the same list again, such as when a person comes back to the page.
    pub(crate) fn reload_files(&mut self) {
        let files = &self.state.access.files;
        if files.device().is_some() && !files.is_loading() {
            self.look_into(files.same_again());
        }
    }

    fn look_into(&mut self, question: FolderQuestion) {
        let files = &mut self.state.access.files;
        let Some(device) = files.device().map(|device| device.id.clone()) else {
            return;
        };
        let number = files.ask_for(question.clone());
        let show_hidden = files.show_hidden();
        let sent = self.send_files(FileCommand::Open {
            number,
            device,
            question,
            show_hidden,
        });
        if !sent {
            let files = &mut self.state.access.files;
            files.take_folder(number, Err(NO_HUB.to_owned()));
        }
    }

    fn send_files(&self, command: FileCommand) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        session.services.files(command);
        true
    }

    fn clear_files_filter(&mut self, cx: &mut Context<Self>) {
        self.state.access.files.set_name_filter("");
        self.inputs
            .files_filter
            .update(cx, |input, cx| input.set_text("", cx));
    }

    /// Asks for a name, or whether to delete.
    pub(crate) fn ask_about_file(
        &mut self,
        question: FileQuestion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(device) = self.state.access.files.device().cloned() else {
            return;
        };
        let field = question.field();
        let dialog = FileDialog::ask(device, question);
        self.open_dialog(Dialog::File(Box::new(dialog)), window, cx);
        self.inputs.file_name = field.map(|(label, text)| {
            let input = cx.new(|cx| {
                let mut input = TextInput::new("file-name", label, cx);
                input.set_text(text, cx);
                input
            });
            input.update(cx, |input, cx| input.focus(window, cx));
            input
        });
    }

    /// The main button of the dialog, or Enter in its field.
    pub(crate) fn send_file_change(&mut self, cx: &mut Context<Self>) {
        let input = self.inputs.file_name.as_ref();
        let typed = input.map_or_else(String::new, |input| input.read(cx).text().to_owned());
        let Some(Dialog::File(dialog)) = &mut self.state.dialog else {
            return;
        };
        let FileDialog::Ask {
            device,
            question,
            sent: sent @ None,
            error,
        } = &mut **dialog
        else {
            return;
        };
        match (question.change(&typed), &self.session) {
            (Err(reason), _) => *error = Some(reason.to_owned()),
            (Ok(_), None) => *error = Some(NO_HUB.to_owned()),
            (Ok(change), Some(session)) => {
                let number = self.state.access.files.begin_change(change.clone());
                *sent = Some(number);
                *error = None;
                session.services.files(FileCommand::Change {
                    number,
                    device: device.id.clone(),
                    change,
                });
            }
        }
        cx.notify();
    }

    /// Shows the start of a text file.
    pub(crate) fn preview_file(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let files = &mut self.state.access.files;
        let Some(device) = files.device().map(|device| device.id.clone()) else {
            return;
        };
        let number = files.next_number();
        let preview = Preview {
            path: path.clone(),
            number,
            answer: None,
        };
        let sent = self.send_files(FileCommand::Preview {
            number,
            device,
            path,
        });
        if sent {
            let dialog = Dialog::File(Box::new(FileDialog::Preview(preview)));
            self.open_dialog(dialog, window, cx);
        }
    }

    /// Asks for files of this computer and sends them to the folder on screen.
    pub(crate) fn choose_uploads(&mut self, cx: &mut Context<Self>) {
        let files = &self.state.access.files;
        let Some(device) = files.device().cloned() else {
            return;
        };
        let folder = files.path().to_owned();
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn(async move |shell, cx| {
            let chosen = chosen.await;
            let _ = shell.update(cx, |shell, cx| match chosen {
                Ok(Ok(Some(paths))) => {
                    for local in paths {
                        let name = local.file_name().unwrap_or_default().to_string_lossy();
                        let path = format!("{}/{name}", folder.trim_end_matches('/'));
                        shell.transfer(TransferWay::Upload, device.clone(), path, local, false);
                    }
                    cx.notify();
                }
                Ok(Err(_)) => shell.no_file_dialog(cx),
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    /// Asks where to put a file of the device on this computer, and fetches it.
    pub(crate) fn choose_download(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(device) = self.state.access.files.device().cloned() else {
            return;
        };
        let home = std::env::home_dir().unwrap_or_default();
        let downloads = home.join("Downloads");
        let folder = if downloads.is_dir() { downloads } else { home };
        let chosen = cx.prompt_for_new_path(&folder, Some(file_name(&path)));
        cx.spawn(async move |shell, cx| {
            let chosen = chosen.await;
            let _ = shell.update(cx, |shell, cx| match chosen {
                // The system asked before it returned the name of a file that is there.
                Ok(Ok(Some(local))) => {
                    shell.transfer(TransferWay::Download, device, path, local, true);
                    cx.notify();
                }
                Ok(Err(_)) => shell.no_file_dialog(cx),
                Ok(Ok(None)) | Err(_) => {}
            });
        })
        .detach();
    }

    fn no_file_dialog(&mut self, cx: &mut Context<Self>) {
        let message = if cfg!(target_os = "linux") {
            "The file dialog did not open. It needs xdg-desktop-portal."
        } else {
            "The file dialog did not open."
        };
        self.notify_person(ToastLevel::Error, message, cx);
    }

    fn transfer(
        &mut self,
        way: TransferWay,
        device: Target,
        path: String,
        local: PathBuf,
        overwrite: bool,
    ) {
        let files = &mut self.state.access.files;
        let id = files.next_number();
        let name = match way {
            TransferWay::Upload => Path::new(&path).file_name(),
            TransferWay::Download => local.file_name(),
        };
        let name = name.unwrap_or_default().to_string_lossy().into_owned();
        files.transfers.push(FileTransfer {
            id,
            way,
            device: device.clone(),
            name,
            path: path.clone(),
            local: local.clone(),
            done: 0,
            size: 0,
            state: TransferState::Waiting,
        });
        let sent = self.send_files(FileCommand::Transfer {
            number: id,
            device: device.id,
            way,
            path,
            local,
            overwrite,
        });
        if !sent && let Some(transfer) = self.state.access.files.transfer_mut(id) {
            transfer.state = TransferState::Failed(NO_HUB.to_owned());
        }
    }

    pub(crate) fn stop_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(transfer) = self.state.access.files.transfer_mut(id) {
            transfer.state = TransferState::Stopping;
            self.send_files(FileCommand::Stop(id));
            cx.notify();
        }
    }

    /// Starts a transfer again. `overwrite` replaces the file that is in its way.
    pub(crate) fn repeat_transfer(&mut self, id: u64, overwrite: bool, cx: &mut Context<Self>) {
        if let Some(old) = self.state.access.files.remove_transfer(id) {
            self.transfer(old.way, old.device, old.path, old.local, overwrite);
            cx.notify();
        }
    }

    pub(crate) fn dismiss_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        self.state.access.files.remove_transfer(id);
        cx.notify();
    }

    /// Returns whether something on screen changed.
    pub(crate) fn files_answered(
        &mut self,
        update: FileUpdate,
        now: i64,
        cx: &mut Context<Self>,
    ) -> bool {
        let on_screen = self.state.active_page == Page::Files;
        match update {
            FileUpdate::Folder(number, list) => {
                let list = list.map_err(|failure| self.reason(&failure));
                let opened = self.state.access.files.take_folder(number, list);
                if opened == Some(Opened::Another) {
                    self.clear_files_filter(cx);
                }
                on_screen && opened.is_some()
            }
            FileUpdate::Preview(number, text) => {
                let text = text.map_err(|failure| self.reason(&failure));
                let Some(Dialog::File(dialog)) = &mut self.state.dialog else {
                    return false;
                };
                match &mut **dialog {
                    FileDialog::Preview(preview) if preview.number == number => {
                        preview.answer = Some(text.map(Into::into));
                        true
                    }
                    _ => false,
                }
            }
            FileUpdate::Changed(number, done) => {
                self.file_changed(number, done, cx);
                true
            }
            FileUpdate::Progress(id, done, size) => {
                let Some(transfer) = self.state.access.files.transfer_mut(id) else {
                    return false;
                };
                (transfer.done, transfer.size) = (done, size);
                if transfer.state == TransferState::Waiting {
                    transfer.state = TransferState::Running;
                }
                on_screen
            }
            FileUpdate::Transferred(id, done) => {
                self.transfer_ended(id, done, now, cx);
                on_screen
            }
        }
    }

    fn file_changed(&mut self, number: u64, done: Result<(), HubFailure>, cx: &mut Context<Self>) {
        let done = done.map_err(|failure| self.reason(&failure));
        let files = &mut self.state.access.files;
        let Some(change) = files.end_change(number) else {
            return;
        };
        let open = match &mut self.state.dialog {
            Some(Dialog::File(dialog)) => match &mut **dialog {
                FileDialog::Ask { sent, error, .. } if *sent == Some(number) => Some((sent, error)),
                _ => None,
            },
            _ => None,
        };
        match (done, open) {
            (Err(reason), Some((sent, error))) => {
                *sent = None;
                *error = Some(reason);
                return;
            }
            // Nobody waits in front of the dialog any more.
            (Err(reason), None) => {
                let message = format!("{} {reason}", change.failed_message());
                self.notify_person(ToastLevel::Error, message, cx);
            }
            (Ok(()), open) => {
                if open.is_some() {
                    self.state.dialog = None;
                }
                files.choose(change.result().map(str::to_owned));
            }
        }
        // A change that failed may be done in part, such as deleting a folder.
        self.look_into(self.state.access.files.same_again());
    }

    fn transfer_ended(
        &mut self,
        id: u64,
        done: Result<(), NotTransferred>,
        now: i64,
        cx: &mut Context<Self>,
    ) {
        let state = match done {
            Ok(()) => TransferState::Done(now),
            Err(NotTransferred::Exists) => TransferState::Exists,
            Err(NotTransferred::Failed(failure)) => TransferState::Failed(self.reason(&failure)),
            Err(NotTransferred::Stopped) => {
                self.state.access.files.remove_transfer(id);
                return;
            }
        };
        let files = &mut self.state.access.files;
        if let Some(transfer) = files.transfer_mut(id) {
            transfer.state = state;
        }
        let Some(transfer) = files.transfers.iter().find(|it| it.id == id) else {
            return;
        };
        let (name, device) = (&transfer.name, &transfer.device);
        let (level, message) = match (&transfer.state, transfer.way) {
            (TransferState::Failed(reason), _) => (
                ToastLevel::Error,
                format!("{name} did not arrive. {reason}"),
            ),
            (TransferState::Exists, _) => {
                let message = format!("{name} is on {device} already.");
                (ToastLevel::Warning, message)
            }
            (_, TransferWay::Upload) => {
                (ToastLevel::Success, format!("Uploaded {name} to {device}."))
            }
            (_, TransferWay::Download) => (ToastLevel::Success, format!("Downloaded {name}.")),
        };
        let is_new_here = transfer.way == TransferWay::Upload
            && matches!(transfer.state, TransferState::Done(_))
            && Some(&transfer.device) == files.device()
            && parent(&transfer.path) == files.path();
        if is_new_here {
            self.reload_files();
        }
        if self.state.active_page != Page::Files {
            self.notify_person(level, message, cx);
        }
    }
}
