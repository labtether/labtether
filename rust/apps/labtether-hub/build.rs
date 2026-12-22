//! Puts the pages for the browser into the Hub.
//!
//! `LABTETHER_WEB_DIR` names the folder that `cargo xtask build-web` wrote. Without it the Hub
//! has no pages, which is enough for tests and for the API.

use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::{env, fs};

const FOLDER: &str = "LABTETHER_WEB_DIR";

fn main() {
    println!("cargo::rerun-if-env-changed={FOLDER}");
    println!("cargo::rerun-if-changed=build.rs");
    let mut files = String::new();
    if let Some(folder) = env::var_os(FOLDER).filter(|folder| !folder.is_empty()) {
        let folder = PathBuf::from(folder);
        println!("cargo::rerun-if-changed={}", folder.display());
        for name in names(&folder) {
            let path = match name.as_str() {
                "index.html" => format!("/{name}"),
                _ => format!("/assets/{name}"),
            };
            let brotli = folder.join(format!("{name}.br"));
            let gzip = folder.join(format!("{name}.gz"));
            writeln!(
                files,
                "labtether_hub_server::WebFile {{ path: {path:?}, brotli: include_bytes!({brotli:?}), gzip: include_bytes!({gzip:?}) }},"
            )
            .expect("write to a string");
        }
        assert!(
            files.contains("\"/index.html\""),
            "{FOLDER} has no index.html.br. Run `cargo xtask build-web` first."
        );
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let code = format!("pub static PAGES: WebApp = WebApp {{ files: &[\n{files}] }};\n");
    fs::write(out.join("web_pages.rs"), code).expect("write web_pages.rs");
}

/// The files without their `.br` or `.gz`, in a stable order.
fn names(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder)
        .unwrap_or_else(|error| panic!("{FOLDER}: cannot read {}: {error}", folder.display()));
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter_map(|name| name.strip_suffix(".br").map(str::to_owned))
        .collect();
    names.sort();
    names
}
