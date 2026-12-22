//! Asks a person for files of this computer.

use gpui::Context;
use labtether_client_core::files::LocalFile;
use labtether_ui_state::files::file_name;

use crate::DesktopShell;

/// The system or the browser did not open its dialog.
pub(crate) struct NoDialog;

impl NoDialog {
    pub(crate) const fn message() -> &'static str {
        if cfg!(target_os = "linux") {
            "The file dialog did not open. It needs xdg-desktop-portal."
        } else {
            "The file dialog did not open."
        }
    }
}

const NOT_TEXT: &str = "This is not a text file.";

/// The text of one file of up to `most` bytes, or why there is none. `None` when the person
/// chose no file.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn choose_text(
    most: u64,
    cx: &mut Context<DesktopShell>,
) -> impl Future<Output = Option<Result<String, &'static str>>> + use<> {
    let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Choose".into()),
    });
    let background = cx.background_executor().clone();
    async move {
        let path = match chosen.await.ok()? {
            Ok(paths) => paths?.into_iter().next()?,
            Err(_) => return Some(Err(NoDialog::message())),
        };
        let read = async move {
            let is_small = std::fs::metadata(&path).ok()?.len() <= most;
            is_small.then(|| std::fs::read_to_string(&path).ok())?
        };
        Some(background.spawn(read).await.ok_or(NOT_TEXT))
    }
}

#[cfg(target_family = "wasm")]
pub(crate) fn choose_text(
    most: u64,
    _: &mut Context<DesktopShell>,
) -> impl Future<Output = Option<Result<String, &'static str>>> + use<> {
    let chosen = pick(false);
    async move {
        match chosen.await {
            Ok(files) => Some(files.first()?.text(most).await.ok_or(NOT_TEXT)),
            Err(NoDialog) => Some(Err(NoDialog::message())),
        }
    }
}

/// Files to send to a device. Empty when the person chose none.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn choose_files(
    cx: &mut Context<DesktopShell>,
) -> impl Future<Output = Result<Vec<LocalFile>, NoDialog>> + use<> {
    let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some("Upload".into()),
    });
    async move {
        match chosen.await {
            Ok(Ok(paths)) => Ok(paths.unwrap_or_default()),
            Ok(Err(_)) => Err(NoDialog),
            Err(_) => Ok(Vec::new()),
        }
    }
}

/// Where a file of a device goes. `None` when the person does not want it any more. The system
/// asked before it returned the name of a file that is there.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn choose_target(
    path: &str,
    cx: &mut Context<DesktopShell>,
) -> impl Future<Output = Result<Option<LocalFile>, NoDialog>> + use<> {
    let home = std::env::home_dir().unwrap_or_default();
    let downloads = home.join("Downloads");
    let folder = if downloads.is_dir() { downloads } else { home };
    let chosen = cx.prompt_for_new_path(&folder, Some(file_name(path)));
    async move {
        match chosen.await {
            Ok(Ok(target)) => Ok(target),
            Ok(Err(_)) => Err(NoDialog),
            Err(_) => Ok(None),
        }
    }
}

/// The browser has a folder for downloads and a name for a file that is there already.
#[cfg(target_family = "wasm")]
pub(crate) fn choose_target(
    path: &str,
    _: &mut Context<DesktopShell>,
) -> impl Future<Output = Result<Option<LocalFile>, NoDialog>> + use<> {
    std::future::ready(Ok(Some(LocalFile::to_download(file_name(path)))))
}

#[cfg(target_family = "wasm")]
pub(crate) fn choose_files(
    _: &mut Context<DesktopShell>,
) -> impl Future<Output = Result<Vec<LocalFile>, NoDialog>> + use<> {
    pick(true)
}

/// Opens the dialog of the browser at once, because it does so only right after a click.
#[cfg(target_family = "wasm")]
fn pick(several: bool) -> impl Future<Output = Result<Vec<LocalFile>, NoDialog>> {
    use crate::web::on_event;
    use tokio::sync::mpsc;
    use wasm_bindgen::JsCast;
    use web_sys::HtmlInputElement;

    let document = web_sys::window().and_then(|window| window.document());
    let input = document.and_then(|document| document.create_element("input").ok());
    let input = input.map(|input| input.unchecked_into::<HtmlInputElement>());
    let (tell, mut answered) = mpsc::unbounded_channel();
    let listeners = input.as_ref().map(|input| {
        input.set_type("file");
        input.set_multiple(several);
        let listeners = ["change", "cancel"].map(|name| {
            let tell = tell.clone();
            on_event(input, name, move |_| {
                let _ = tell.send(());
            })
        });
        input.click();
        listeners
    });
    async move {
        let input = input.ok_or(NoDialog)?;
        answered.recv().await;
        drop(listeners);
        let files = input.files();
        let count = files.as_ref().map_or(0, |files| files.length());
        let files = (0..count).filter_map(|at| files.as_ref()?.get(at));
        Ok(files.map(LocalFile::picked).collect())
    }
}
