//! Pure GPUI-free state models for Files and Logs.

use crate::files::FilesState;
use crate::logs::LogStreamState;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccessState {
    pub files: FilesState,
    pub logs: LogStreamState,
}
