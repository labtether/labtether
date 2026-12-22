//! The dialogs about one file or folder.

use labtether_client_core::files::TextPreview;

use super::{file_name, parent};
use crate::hub_action::Target;

/// What a dialog asks before something changes on the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileQuestion {
    /// In this folder.
    NewFolder(String),
    Rename(String),
    Move(String),
    Copy(String),
    Delete {
        path: String,
        is_folder: bool,
    },
}

/// A change that the Hub carries out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileChange {
    NewFolder(String),
    Rename { from: String, to: String },
    Copy { from: String, to: String },
    Delete(String),
}

/// The start of a text file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub path: String,
    pub number: u64,
    /// `None` until the Hub has answered.
    pub answer: Option<Result<PreviewText, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewText {
    pub lines: Vec<String>,
    /// The longest one gives the block its width.
    pub longest: usize,
    /// How many bytes are shown, when that is not the whole file.
    pub cut_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDialog {
    Ask {
        device: Target,
        question: FileQuestion,
        /// The change that was sent and has no answer yet.
        sent: Option<u64>,
        error: Option<String>,
    },
    Preview(Preview),
}

impl FileQuestion {
    pub fn title(&self) -> String {
        match self {
            Self::NewFolder(_) => "New folder".to_owned(),
            Self::Rename(path) => format!("Rename {}", file_name(path)),
            Self::Move(path) => format!("Move {}", file_name(path)),
            Self::Copy(path) => format!("Copy {}", file_name(path)),
            Self::Delete { path, .. } => format!("Delete {}?", file_name(path)),
        }
    }

    /// The label of the field and what is in it first.
    pub fn field(&self) -> Option<(&'static str, String)> {
        match self {
            Self::NewFolder(_) => Some(("Name", String::new())),
            Self::Rename(path) => Some(("Name", file_name(path).to_owned())),
            Self::Move(path) | Self::Copy(path) => Some(("New path", path.clone())),
            Self::Delete { .. } => None,
        }
    }

    pub const fn is_danger(&self) -> bool {
        matches!(self, Self::Delete { .. })
    }

    pub const fn label(&self) -> &'static str {
        match self {
            Self::NewFolder(_) => "Create",
            Self::Rename(_) => "Rename",
            Self::Move(_) => "Move",
            Self::Copy(_) => "Copy",
            Self::Delete { .. } => "Delete",
        }
    }

    pub const fn busy_label(&self) -> &'static str {
        match self {
            Self::NewFolder(_) => "Creating",
            Self::Rename(_) => "Renaming",
            Self::Move(_) => "Moving",
            Self::Copy(_) => "Copying",
            Self::Delete { .. } => "Deleting",
        }
    }

    /// The change with what a person typed, or what is wrong with it.
    pub fn change(&self, typed: &str) -> Result<FileChange, &'static str> {
        Ok(match self {
            Self::NewFolder(folder) => {
                FileChange::NewFolder(super::child(folder, checked_name(typed)?))
            }
            Self::Rename(path) => {
                let to = super::child(parent(path), checked_name(typed)?);
                FileChange::Rename {
                    from: path.clone(),
                    to: other_than(path, to)?,
                }
            }
            Self::Move(path) => FileChange::Rename {
                from: path.clone(),
                to: other_than(path, checked_path(typed)?)?,
            },
            Self::Copy(path) => FileChange::Copy {
                from: path.clone(),
                to: other_than(path, checked_path(typed)?)?,
            },
            Self::Delete { path, .. } => FileChange::Delete(path.clone()),
        })
    }
}

fn checked_name(typed: &str) -> Result<&str, &'static str> {
    let name = typed.trim();
    if name.is_empty() {
        Err("Enter a name.")
    } else if name.contains('/') || matches!(name, "." | "..") {
        Err("A name cannot hold a slash.")
    } else {
        Ok(name)
    }
}

fn checked_path(typed: &str) -> Result<String, &'static str> {
    let path = typed.trim();
    if !path.starts_with('/') || path.len() < 2 {
        Err("Enter a whole path, such as /srv/media/notes.txt.")
    } else if path.split('/').any(|part| part == "..") {
        Err("The path must not contain \"..\".")
    } else {
        Ok(path.to_owned())
    }
}

fn other_than(old: &str, new: String) -> Result<String, &'static str> {
    if old == new {
        Err("This is the name it has now.")
    } else {
        Ok(new)
    }
}

impl FileChange {
    /// "Could not delete notes.txt."
    pub fn failed_message(&self) -> String {
        match self {
            Self::NewFolder(path) => format!("Could not create {}.", file_name(path)),
            Self::Rename { from, to } if parent(from) == parent(to) => {
                format!("Could not rename {}.", file_name(from))
            }
            Self::Rename { from, .. } => format!("Could not move {}.", file_name(from)),
            Self::Copy { from, .. } => format!("Could not copy {}.", file_name(from)),
            Self::Delete(path) => format!("Could not delete {}.", file_name(path)),
        }
    }

    /// What to mark in the list afterwards.
    pub fn result(&self) -> Option<&str> {
        match self {
            Self::NewFolder(path) => Some(path),
            Self::Rename { to, .. } | Self::Copy { to, .. } => Some(to),
            Self::Delete(_) => None,
        }
    }
}

impl From<TextPreview> for PreviewText {
    fn from(preview: TextPreview) -> Self {
        // A tab has no width in a line of text.
        let line = |line: &str| line.trim_end_matches('\r').replace('\t', "    ");
        let lines: Vec<String> = preview.text.lines().map(line).collect();
        let longest = (0..lines.len()).max_by_key(|&index| lines[index].len());
        Self {
            longest: longest.unwrap_or_default(),
            cut_at: preview.truncated.then_some(preview.text.len() as u64),
            lines,
        }
    }
}

impl FileDialog {
    pub const fn ask(device: Target, question: FileQuestion) -> Self {
        Self::Ask {
            device,
            question,
            sent: None,
            error: None,
        }
    }
}
