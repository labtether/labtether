//! `build-web`: compiles the app for browsers and writes the files the Hub carries.
//!
//! Every file but `index.html` gets a hash of its content in its name, so a browser can keep it
//! for good. Files are stored Brotli-compressed (`<name>.br`) so the Hub binary embeds one copy
//! and decompresses on the fly only for the rare client that does not accept Brotli.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use data_encoding::HEXLOWER;
use sha2::{Digest, Sha256};
use wasm_bindgen_cli_support::Bindgen;

const TARGET: &str = "wasm32-unknown-unknown";
const APP: &str = "labtether-web";
/// The page around the app: HTML, style, start script, icon and fonts.
const PAGE_DIR: &str = "apps/labtether-web/page";
const HASH_LENGTH: usize = 16;

/// `rust_root` is the workspace, `args` the rest of the command line.
pub fn cmd_build_web(rust_root: &Path, args: &[String]) -> Result<(), String> {
    let out_dir = match args {
        [flag, dir] if flag == "--out-dir" => PathBuf::from(dir),
        _ => return Err("usage: build-web --out-dir <dir>".to_owned()),
    };
    let mut files = bind(&compile(rust_root)?)?;
    read_page(&rust_root.join(PAGE_DIR), &mut files)?;
    write_site(files, &out_dir)
}

fn compile(rust_root: &Path) -> Result<PathBuf, String> {
    let built = Command::new("cargo")
        .args(["build", "--locked", "--profile", "web", "--target", TARGET])
        .args(["-p", APP])
        .current_dir(rust_root)
        // Linker settings for the machine that builds are no use for WebAssembly.
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .status()
        .map_err(|e| format!("could not start cargo: {e}"))?;
    if !built.success() {
        return Err(format!("{APP} did not compile for {TARGET}"));
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| rust_root.join("target"), PathBuf::from);
    Ok(target.join(TARGET).join("web").join(format!("{APP}.wasm")))
}

/// Makes the JavaScript that starts the app and hands it the browser.
fn bind(wasm: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let bound = Bindgen::new()
        .input_path(wasm)
        .web(true)
        .map_err(|e| format!("{e:#}"))?
        .typescript(false)
        .omit_default_module_path(true)
        .remove_name_section(true)
        .remove_producers_section(true)
        .generate_output()
        .map_err(|e| format!("wasm-bindgen: {e:#}"))?;
    let mut bound = bound;
    // Every crate is listed, most of them with nothing.
    let scripts = bound.snippets().values().any(|scripts| !scripts.is_empty());
    if scripts || !bound.local_modules().is_empty() {
        return Err("a crate brings its own JavaScript, which build-web does not copy".to_owned());
    }
    let optimized = optimize_wasm(bound.wasm_mut().emit_wasm())?;
    Ok(BTreeMap::from([
        ("app.js".to_owned(), bound.js().as_bytes().to_vec()),
        ("app.wasm".to_owned(), optimized),
    ]))
}

/// Shrinks `app.wasm` with `wasm-opt -Oz` when Binaryen is installed on `PATH`.
fn optimize_wasm(raw: Vec<u8>) -> Result<Vec<u8>, String> {
    let temp = std::env::temp_dir().join(format!("lt-wasm-opt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp);
    fs::create_dir_all(&temp).map_err(|e| format!("create wasm-opt temp dir: {e}"))?;
    let input = temp.join("in.wasm");
    let output = temp.join("out.wasm");
    fs::write(&input, &raw).map_err(|e| format!("write wasm-opt input: {e}"))?;

    let ran = Command::new("wasm-opt")
        .args([
            "-Oz",
            "--enable-bulk-memory",
            "--enable-nontrapping-float-to-int",
            "--enable-sign-ext",
            "--enable-mutable-globals",
            "--enable-reference-types",
            "--enable-multivalue",
            "--enable-simd",
        ])
        .arg(&input)
        .arg("-o")
        .arg(&output)
        .status();
    let result = match ran {
        Ok(status) if status.success() => {
            let shrunk = fs::read(&output).map_err(|e| format!("read wasm-opt output: {e}"))?;
            let saved = raw.len().saturating_sub(shrunk.len());
            println!(
                "app.wasm: wasm-opt -Oz reduced {} -> {} bytes (saved {} bytes)",
                raw.len(),
                shrunk.len(),
                saved
            );
            Ok(shrunk)
        }
        Ok(status) => Err(format!("wasm-opt exited with {status}")),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            eprintln!("build-web: wasm-opt not found on PATH; skipping size optimization");
            Ok(raw)
        }
        Err(err) => Err(format!("could not run wasm-opt: {err}")),
    };
    let _ = fs::remove_dir_all(&temp);
    result
}

fn read_page(dir: &Path, files: &mut BTreeMap<String, Vec<u8>>) -> Result<(), String> {
    let unreadable = |e| format!("could not read {}: {e}", dir.display());
    for entry in fs::read_dir(dir).map_err(unreadable)? {
        let path = entry.map_err(unreadable)?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        // Licence texts stay in the source.
        if path.is_file() && !name.ends_with(".txt") {
            files.insert(name.into_owned(), fs::read(&path).map_err(unreadable)?);
        }
    }
    Ok(())
}

fn write_site(mut files: BTreeMap<String, Vec<u8>>, out_dir: &Path) -> Result<(), String> {
    let index = files.remove("index.html").ok_or("index.html is missing")?;
    let mut index = String::from_utf8(index).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(out_dir);
    let unwritable = |e| format!("could not write to {}: {e}", out_dir.display());
    fs::create_dir_all(out_dir).map_err(unwritable)?;
    for (name, content) in &files {
        let hashed = hashed_name(name, content);
        let place = format!("{{{{{name}}}}}");
        if !index.contains(&place) {
            return Err(format!("index.html does not use {name}"));
        }
        index = index.replace(&place, &format!("/assets/{hashed}"));
        write_compressed(out_dir, &hashed, content).map_err(unwritable)?;
    }
    if let Some((_, rest)) = index.split_once("{{") {
        let name = rest.split("}}").next().unwrap_or_default();
        return Err(format!("index.html uses {name}, which does not exist"));
    }
    write_compressed(out_dir, "index.html", index.as_bytes()).map_err(unwritable)
}

/// `app.wasm` becomes `app-0123456789abcdef.wasm`.
fn hashed_name(name: &str, content: &[u8]) -> String {
    let hash = HEXLOWER.encode(&Sha256::digest(content));
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, "bin"));
    format!("{stem}-{}.{extension}", &hash[..HASH_LENGTH])
}

fn write_compressed(dir: &Path, name: &str, content: &[u8]) -> std::io::Result<()> {
    let mut br = Vec::new();
    let settings = brotli::enc::BrotliEncoderParams {
        quality: 11,
        lgwin: 24,
        size_hint: content.len(),
        ..Default::default()
    };
    brotli::BrotliCompress(&mut &content[..], &mut br, &settings)?;
    println!("{name}: {} bytes, {} with Brotli", content.len(), br.len());
    fs::write(dir.join(format!("{name}.br")), br)
}
