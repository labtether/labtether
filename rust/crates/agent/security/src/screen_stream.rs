//! What the helper in the session of a person may start: the program of the agent again, after an
//! update, and GStreamer, which turns the pictures of a Wayland desktop into plain pixels. The program
//! and what it does are fixed here. All of it has only the rights of that person, and nothing is
//! shown before they agreed.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

pub const PROGRAM: &str = "/usr/bin/gst-launch-1.0";

/// Turns this process into the helper of the program at `agent`. It returns only when that fails.
pub fn become_helper(agent: &Path) -> io::Error {
    #[allow(clippy::disallowed_methods)]
    let mut command = Command::new(agent);
    command.arg("screen").exec()
}

/// Writes each picture of `node` as 32-bit pixels, blue first, to the output of the program.
/// `pipewire` is the connection that the desktop gave for this one session.
pub fn start(pipewire: OwnedFd, node: u32, (width, height): (u32, u32)) -> io::Result<Child> {
    let path = format!("path={node}");
    let picture = format!("video/x-raw,format=BGRx,width={width},height={height}");
    // The one place a process is built (see rust/clippy.toml).
    #[allow(clippy::disallowed_methods)]
    let mut command = Command::new(PROGRAM);
    command
        .args(["-q", "pipewiresrc", "fd=0", &path])
        .args(["!", "queue", "max-size-buffers=1", "leaky=downstream"])
        .args(["!", "videoconvert", "!", "videoscale", "!", &picture])
        .args(["!", "fdsink", "fd=1", "sync=false"])
        .stdin(pipewire)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
}
