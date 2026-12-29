//! Windows process name lookup for `process_stop`.

use labtether_agent_windows_sys as sys;

use crate::procps::TextMode;

/// Returns the executable basename of `pid`, or `None` when absent.
pub fn process_name(pid: i64, _mode: TextMode) -> Option<String> {
    let pid = u32::try_from(pid).ok().filter(|&p| p > 0)?;
    sys::process_name_for_pid(pid).ok()
}
