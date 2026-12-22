//! Security rules for the LabTether Rust agent, ported from the Go agent's
//! `internal/securityruntime`.
//!
//! - Outbound network rules (`outbound`) and log sanitization (`log_sanitize`)
//!   are pure Rust with no subprocesses and compile on every supported OS.
//! - Command execution rules (`CommandPolicy`, `lists`, `RunRequest`,
//!   `Streaming`) are Linux only so the macOS App Store monitoring build
//!   contains no process-spawning code; `rust/clippy.toml` refuses
//!   `std::process::Command::new` everywhere else.
//!
//! Settings are read once at start (`labtether_agent_config`) and passed in;
//! nothing here reads the environment later.

#![forbid(unsafe_code)]

pub mod log_sanitize;
pub mod outbound;

#[cfg(target_os = "linux")]
mod capture;
#[cfg(target_os = "linux")]
mod child_env;
#[cfg(target_os = "linux")]
mod error;
#[cfg(target_os = "linux")]
mod goerror;
#[cfg(target_os = "linux")]
mod gotext;
#[cfg(target_os = "linux")]
pub mod lists;
#[cfg(target_os = "linux")]
mod parse;
#[cfg(target_os = "linux")]
mod piped;
#[cfg(target_os = "linux")]
mod policy;
#[cfg(target_os = "linux")]
mod pty;
#[cfg(target_os = "linux")]
mod readonly;
#[cfg(target_os = "linux")]
mod run;
#[cfg(target_os = "linux")]
pub mod screen_stream;
#[cfg(target_os = "linux")]
mod stream;

pub use log_sanitize::sanitize_log_value;
pub use outbound::Outbound;

#[cfg(target_os = "linux")]
pub use capture::CappedBuffer;
#[cfg(target_os = "linux")]
pub use child_env::{is_allowed_child_env_key, sanitized_child_env};
#[cfg(target_os = "linux")]
pub use error::Refusal;
#[cfg(target_os = "linux")]
pub use goerror::{GoOutcome, exit_error, go_outcome};
#[cfg(target_os = "linux")]
pub use parse::{normalize_executable_name, parse_command_line};
#[cfg(target_os = "linux")]
pub use piped::{PipedChild, PipedKiller};
#[cfg(target_os = "linux")]
pub use policy::CommandPolicy;
#[cfg(target_os = "linux")]
pub use pty::{PtyKiller, PtyMasterHandle, PtyParts, PtySession};
#[cfg(target_os = "linux")]
pub use run::{Capture, DEFAULT_WAIT_DELAY, Finished, RunError, RunRequest};
#[cfg(target_os = "linux")]
pub use stream::{Stopper, Streaming};
