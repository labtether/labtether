//! Standalone Remote View screen helper binary (`labtether-screen-helper`).
//!
//! Runs inside the signed-in desktop session so headless `labtether-agent-rs`
//! builds do not carry GUI, windowing, or font-shaping crates.

#![forbid(unsafe_code)]

use std::io::Write;
use std::process::ExitCode;

use log::{Level, LevelFilter, Log, Metadata, Record};

const VERSION: &str = match option_env!("LABTETHER_AGENT_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

struct StderrLogger;

impl Log for StderrLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= log::max_level() && metadata.target().starts_with("labtether")
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let level = match record.level() {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
            Level::Trace => "TRACE",
        };
        let line = format!("{level} {}\n", record.args());
        let _ = std::io::stderr().lock().write_all(line.as_bytes());
    }

    fn flush(&self) {}
}

static LOGGER: StderrLogger = StderrLogger;

fn init_logger() {
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(LevelFilter::Info);
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["-v" | "--version"] => {
            println!("labtether-screen-helper {VERSION}");
            ExitCode::SUCCESS
        }
        // Accept an optional "screen" arg so Linux self-reexec (`become_helper`)
        // works identically whether invoked as `labtether-agent-rs screen` or
        // `labtether-screen-helper`.
        [] | ["screen"] => {
            init_logger();
            labtether_agent_screen::run()
        }
        _ => {
            eprintln!("Usage: labtether-screen-helper [screen | --version]");
            ExitCode::from(2)
        }
    }
}
