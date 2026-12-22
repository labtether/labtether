//! LabTether in a browser: the app of the desktop, compiled to WebAssembly. The Hub sends it
//! together with the page in `page/`. `cargo run -p xtask --features web -- build-web` builds
//! both.

#[cfg(target_family = "wasm")]
mod app;

#[cfg(target_family = "wasm")]
fn main() {
    app::start();
}

#[cfg(not(target_family = "wasm"))]
fn main() {
    eprintln!(
        "LabTether for the browser is built with `cargo run -p xtask --features web -- build-web`."
    );
}
