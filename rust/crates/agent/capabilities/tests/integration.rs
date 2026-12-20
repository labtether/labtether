//! Integration tests for `labtether-agent-capabilities` in one test binary.

mod advertised;
#[cfg(target_os = "linux")]
mod command_pages;
#[cfg(target_os = "macos")]
mod macos_pages;
