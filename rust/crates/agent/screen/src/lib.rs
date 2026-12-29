//! The helper of the agent, `labtether-agent-rs screen`. It runs in the session of the person
//! who is signed in, because only there the screen, the mouse and the keyboard are in reach.
//!
//! - `helper` listens for the agent. What they say is in
//!   [`labtether_agent_platform::screen`].
//! - `session` is one open screen: it asks the person at the device, shows who is watching and
//!   speaks VNC with the viewer. It captures only what the viewer asks for.
//! - `source` is what a system has to offer for that, with one module for each system.
//! - `notice` draws the question and the line that says who is watching.
//! - `program` notices an update of the agent.
//! - `clipboard` passes on copied text while somebody may control the device.

#![forbid(unsafe_code)]

mod clipboard;
mod dirty;
mod door;
mod helper;
mod lock;
mod notice;
mod program;
mod session;
mod source;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "linux")]
mod x11;

pub use helper::run;
