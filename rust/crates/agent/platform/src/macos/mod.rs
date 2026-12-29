//! The macOS readers: the monitoring set that works inside the App Sandbox.
//!
//! Everything comes from system calls (through `labtether-agent-macos-sys`,
//! the one crate with `unsafe` code); no program is started. Where the Go
//! agent learns a value by running a program (`df`, `netstat`, `sw_vers`,
//! `ioreg`, `networksetup`, `tailscale`, `osx-cpu-temp`), this module reads
//! the same value from the kernel or leaves it out; each case is listed in
//! the module that owns it.
//!
//! `disk.rs`, `netid.rs` and `lookpath.rs` are shared with Linux: they
//! hold no Linux-only call (`statfs`, a UDP socket, `faccessat`), so the
//! files are compiled here from the `linux/` folder as they are.

#[path = "../linux/disk.rs"]
pub mod disk;
pub mod host;
pub mod interfaces;
#[path = "../linux/lookpath.rs"]
mod lookpath;
pub mod metadata;
pub mod mounts;
#[path = "../linux/netid.rs"]
pub mod netid;
#[path = "../linux/process.rs"]
pub mod process;
pub mod process_handle;
pub mod processes;
pub mod route;
pub mod sampler;
pub mod scoped_fs;
mod scoped_stat;

pub use lookpath::{LookPathError, command_exists, look_path};
pub use metadata::{heartbeat_disk_available, host_metadata, host_name};
pub use sampler::{Sample, Sampler, SysPaths, TemperatureError};

/// Host uptime in whole seconds from `sysctl kern.boottime`.
pub fn uptime_seconds() -> std::io::Result<u64> {
    labtether_agent_macos_sys::uptime_seconds()
}

/// Kernel release string from `sysctl kern.osrelease`.
pub fn kernel_release() -> Option<String> {
    labtether_agent_macos_sys::sysctl_string("kern.osrelease")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests;
