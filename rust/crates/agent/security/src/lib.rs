//! Security rules for the LabTether Rust agent, ported from the Go agent's
//! `internal/securityruntime`.
//!
//! - Outbound network rules (`outbound`), log sanitization (`log_sanitize`),
//!   and command execution rules (`CommandPolicy`, `lists`, `RunRequest`,
//!   `PtySession`) compile on Linux, macOS, and Windows. `rust/clippy.toml`
//!   refuses `std::process::Command::new` outside the approved entry points.
//! - `PipedChild` and `Streaming` compile on Unix (Linux and macOS);
//!   `screen_stream` is Linux Wayland only.
//!
//! Settings are read once at start (`labtether_agent_config`) and passed in;
//! nothing here reads the environment later.

#![forbid(unsafe_code)]

pub mod log_sanitize;
pub mod log_secrets;
pub mod outbound;

mod capture;
mod child_env;
mod error;
mod goerror;
mod gotext;
pub mod lists;
mod parse;
#[cfg(unix)]
mod piped;
mod policy;
mod pty;
mod readonly;
mod run;
#[cfg(target_os = "linux")]
pub mod screen_stream;
mod stop;
#[cfg(unix)]
mod stream;

pub use log_sanitize::sanitize_log_value;
pub use log_secrets::hide_secrets;
pub use outbound::Outbound;

pub use capture::CappedBuffer;
pub use child_env::{is_allowed_child_env_key, sanitized_child_env};
pub use error::Refusal;
pub use goerror::{GoOutcome, exit_error, go_outcome};
pub use parse::{normalize_executable_name, parse_command_line};
#[cfg(unix)]
pub use piped::{PipedChild, PipedKiller};
pub use policy::CommandPolicy;
pub use pty::{PtyKiller, PtyMasterHandle, PtyParts, PtySession};
pub use run::{Capture, DEFAULT_WAIT_DELAY, Finished, RunError, RunRequest};
pub use stop::CommandStop;
#[cfg(unix)]
pub use stream::{Stopper, Streaming};
