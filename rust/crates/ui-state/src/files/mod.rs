//! The Files page: one folder of one device, the dialogs about a file, and the files that are
//! on their way.

mod dialog;
mod transfers;

use labtether_client_core::files::{DeviceFile, DeviceFileKind, FileList};

pub use dialog::{FileChange, FileDialog, FileQuestion, Preview, PreviewText};
pub use transfers::{FileTransfer, TransferState, TransferWay};

use crate::hub_action::Target;
use crate::logs::contains_ignoring_case;
use crate::rows::{RowFilter, Rows};

/// What the agent of a device calls this feature.
pub const FILES_FEATURE: &str = "files";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FileColumn {
    #[default]
    Name,
    Size,
    Modified,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileSort {
    pub by: FileColumn,
    pub descending: bool,
}

/// Text that the name must hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NameFilter(String);

impl RowFilter<DeviceFile> for NameFilter {
    fn shows(&self, file: &DeviceFile) -> bool {
        let text = self.0.trim();
        text.is_empty() || contains_ignoring_case(&file.name, text)
    }
}

/// One step of the path above the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Breadcrumb {
    pub label: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilesState {
    device: Option<Target>,
    /// The folder on screen. Empty until the device has named its first one.
    path: String,
    /// The device offers nothing above this folder.
    root: String,
    files: Rows<DeviceFile, NameFilter>,
    /// The device has more files here than the list holds.
    truncated: bool,
    /// The list has files below the folder with this text in their names.
    found: Option<String>,
    sort: FileSort,
    show_hidden: bool,
    /// Why the folder could not be read.
    failure: Option<String>,
    chosen: Option<String>,
    /// The last question to the Hub, and what it was about.
    questions: u64,
    waits_for: Option<(u64, FolderQuestion)>,
    /// Changes that the Hub has not answered yet.
    changes: Vec<(u64, FileChange)>,
    pub transfers: Vec<FileTransfer>,
}

/// What the list is about to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderQuestion {
    pub path: String,
    /// Look for this text in the names below the folder, too.
    pub text: Option<String>,
}

impl FilesState {
    pub const fn device(&self) -> Option<&Target> {
        self.device.as_ref()
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub const fn files(&self) -> &Rows<DeviceFile, NameFilter> {
        &self.files
    }

    pub const fn truncated(&self) -> bool {
        self.truncated
    }

    pub fn found(&self) -> Option<&str> {
        self.found.as_deref()
    }

    pub const fn sort(&self) -> FileSort {
        self.sort
    }

    pub const fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub const fn is_loading(&self) -> bool {
        self.waits_for.is_some()
    }

    /// Shows the files of another device, or the list of devices.
    pub fn set_device(&mut self, device: Option<Target>) {
        *self = Self {
            device,
            sort: self.sort,
            show_hidden: self.show_hidden,
            questions: self.questions,
            changes: std::mem::take(&mut self.changes),
            transfers: std::mem::take(&mut self.transfers),
            ..Self::default()
        };
    }

    /// A number that tells one question to the Hub from another.
    pub const fn next_number(&mut self) -> u64 {
        self.questions += 1;
        self.questions
    }

    /// The list stays until the answer is here. Answers to older questions do not count.
    pub fn ask_for(&mut self, question: FolderQuestion) -> u64 {
        let number = self.next_number();
        self.waits_for = Some((number, question));
        number
    }

    /// What to ask for to see the same list again.
    pub fn same_again(&self) -> FolderQuestion {
        match &self.waits_for {
            Some((_, question)) => question.clone(),
            None => FolderQuestion {
                path: self.path.clone(),
                text: self.found.clone(),
            },
        }
    }

    /// Whether the answer to question `number` is a list of another folder, `None` when nobody
    /// waits for it any more.
    pub fn take_folder(&mut self, number: u64, answer: Result<FileList, String>) -> Option<Opened> {
        let (_, question) = self.waits_for.take_if(|(asked, _)| *asked == number)?;
        let old = std::mem::take(&mut self.path);
        match answer {
            Ok(list) => {
                self.failure = None;
                self.root = list.root;
                self.path = list.path;
                self.truncated = list.truncated;
                self.set_files(list.files);
            }
            Err(reason) => {
                self.failure = Some(reason);
                self.path = question.path;
                self.truncated = false;
                self.set_files(Vec::new());
            }
        }
        let opened = if old == self.path && self.found == question.text {
            Opened::Same
        } else {
            Opened::Another
        };
        self.found = question.text;
        if self.chosen_file().is_none() {
            self.chosen = None;
        }
        Some(opened)
    }

    fn set_files(&mut self, mut files: Vec<DeviceFile>) {
        sort(&mut files, self.sort);
        self.files.set_items(files);
    }

    /// A click on a heading sorts by it, and the next one turns the order around.
    pub fn sort_by(&mut self, column: FileColumn) {
        self.sort = FileSort {
            by: column,
            descending: self.sort.by == column && !self.sort.descending,
        };
        self.set_files(self.files.to_vec());
    }

    pub fn set_name_filter(&mut self, text: impl Into<String>) {
        self.files.set_filter(NameFilter(text.into()));
    }

    pub fn name_filter(&self) -> &str {
        self.files.filter().0.trim()
    }

    pub const fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
    }

    /// The whole path of a file in the list.
    pub fn path_of(&self, file: &DeviceFile) -> String {
        if file.path.is_empty() {
            child(&self.path, &file.name)
        } else {
            file.path.clone()
        }
    }

    pub fn choose(&mut self, path: Option<String>) {
        self.chosen = path;
    }

    pub fn chosen_path(&self) -> Option<&str> {
        self.chosen.as_deref()
    }

    pub fn chosen_file(&self) -> Option<&DeviceFile> {
        let chosen = self.chosen.as_deref()?;
        self.files.iter().find(|file| self.is_at(file, chosen))
    }

    /// Like comparing with [`Self::path_of`], without building a text for each row.
    pub fn is_at(&self, file: &DeviceFile, path: &str) -> bool {
        if file.path.is_empty() {
            let folder = path
                .strip_suffix(file.name.as_str())
                .and_then(|rest| rest.strip_suffix('/'));
            folder.is_some_and(|folder| folder == self.path.trim_end_matches('/'))
        } else {
            file.path == path
        }
    }

    /// From the first folder that the device offers to the one on screen, or to the one that
    /// could not be read.
    pub fn breadcrumbs(&self) -> Vec<Breadcrumb> {
        if self.path.is_empty() {
            return Vec::new();
        }
        let below = self.path.strip_prefix(self.root.trim_end_matches('/'));
        let (root, below) = match below {
            Some(below) if !self.root.is_empty() => (self.root.as_str(), below),
            _ => ("/", self.path.as_str()),
        };
        let mut path = root.to_owned();
        let mut crumbs = vec![Breadcrumb {
            label: root.to_owned(),
            path: path.clone(),
        }];
        for name in below.split('/').filter(|name| !name.is_empty()) {
            path = child(&path, name);
            crumbs.push(Breadcrumb {
                label: name.to_owned(),
                path: path.clone(),
            });
        }
        crumbs
    }

    pub fn begin_change(&mut self, change: FileChange) -> u64 {
        let number = self.next_number();
        self.changes.push((number, change));
        number
    }

    pub fn end_change(&mut self, number: u64) -> Option<FileChange> {
        let place = self.changes.iter().position(|(sent, _)| *sent == number)?;
        Some(self.changes.remove(place).1)
    }
}

/// What the list shows after an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    /// The folder that was there already.
    Same,
    Another,
}

/// Folders first, then by the column. Equal ones are in the order of their names.
fn sort(files: &mut [DeviceFile], order: FileSort) {
    files.sort_by_cached_key(|file| (file.name.to_lowercase(), file.name.clone()));
    match order.by {
        FileColumn::Name => {}
        FileColumn::Size => files.sort_by_key(|file| file.size),
        FileColumn::Modified => files.sort_by_key(|file| file.modified),
    }
    if order.descending {
        files.reverse();
    }
    files.sort_by_key(|file| !file.kind.opens_as_folder());
}

fn child(folder: &str, name: &str) -> String {
    format!("{}/{name}", folder.trim_end_matches('/'))
}

/// The folder of a path.
pub fn parent(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some(("", _)) | None => "/",
        Some((folder, _)) => folder,
    }
}

/// The last part of a path.
pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// What a file is, unless it is an ordinary one.
pub const fn kind_word(kind: DeviceFileKind) -> Option<&'static str> {
    match kind {
        DeviceFileKind::File | DeviceFileKind::Folder => None,
        DeviceFileKind::FolderLink => Some("Link to a folder"),
        DeviceFileKind::Link => Some("Link"),
        DeviceFileKind::Special => Some("Special file"),
    }
}

/// "312 B", "4.2 MB".
pub fn size_words(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1000.0;
    let mut unit = 0;
    while size >= 999.95 && unit + 1 < UNITS.len() {
        size /= 1000.0;
        unit += 1;
    }
    format!("{size:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, kind: DeviceFileKind, size: u64) -> DeviceFile {
        DeviceFile {
            name: name.to_owned(),
            kind,
            size,
            ..DeviceFile::default()
        }
    }

    fn list(path: &str, files: Vec<DeviceFile>) -> FileList {
        FileList {
            path: path.to_owned(),
            root: "/srv".to_owned(),
            files,
            truncated: false,
        }
    }

    fn question(path: &str) -> FolderQuestion {
        FolderQuestion {
            path: path.to_owned(),
            text: None,
        }
    }

    /// Risk: a slow answer for a folder that a person already left takes the place of the one
    /// on screen, and the next click deletes a file somewhere else.
    #[test]
    fn only_the_last_question_changes_the_list() {
        let mut state = FilesState::default();
        state.set_device(Some(Target::new("node-1", "nas01")));
        let first = state.ask_for(question(""));
        let second = state.ask_for(question("/srv/media"));
        assert_eq!(state.take_folder(first, Ok(list("/srv", Vec::new()))), None);
        let files = vec![
            file("b.txt", DeviceFileKind::File, 9),
            file("Alpha.txt", DeviceFileKind::File, 20),
            file("zoo", DeviceFileKind::Folder, 0),
        ];
        let answer = Ok(list("/srv/media", files));
        assert_eq!(state.take_folder(second, answer), Some(Opened::Another));
        let names = |state: &FilesState| -> Vec<String> {
            state
                .files()
                .shown()
                .map(|file| file.name.clone())
                .collect()
        };
        assert_eq!(names(&state), ["zoo", "Alpha.txt", "b.txt"]);
        state.sort_by(FileColumn::Size);
        assert_eq!(names(&state), ["zoo", "b.txt", "Alpha.txt"]);
        state.choose(Some("/srv/media/b.txt".to_owned()));
        assert_eq!(state.chosen_file().map(|file| file.size), Some(9));
        let crumbs = state.breadcrumbs();
        let crumbs: Vec<_> = crumbs.iter().map(|it| (&*it.label, &*it.path)).collect();
        assert_eq!(crumbs, [("/srv", "/srv"), ("media", "/srv/media")]);

        // A folder that cannot be read has no files, and its reason stays.
        let third = state.ask_for(question("/srv/media/zoo"));
        let refused = Err("The agent may not read /srv/media/zoo.".to_owned());
        assert_eq!(state.take_folder(third, refused), Some(Opened::Another));
        assert!(state.files().is_empty() && state.chosen_file().is_none());
        assert_eq!(state.path(), "/srv/media/zoo");
        assert!(state.failure().is_some());
    }
}
