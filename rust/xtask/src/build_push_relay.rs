//! `build-push-relay`: compiles the Cloudflare Worker APNs push relay to WebAssembly
//! and emits `worker.mjs`, `relay.js`, and `relay.wasm` for `wrangler deploy`.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use wasm_bindgen_cli_support::Bindgen;

const TARGET: &str = "wasm32-unknown-unknown";
const APP: &str = "labtether-push-relay-worker";
const ARTIFACT_STEM: &str = "labtether_push_relay_worker";

/// Static ES module entry point for Cloudflare `workerd`.
///
/// Uses a static `.wasm` import (`CompiledWasm` module) with `initSync` so `workerd`
/// never attempts dynamic `WebAssembly.compile()`.
const WORKER_BOOTSTRAP_MJS: &str = r#"import wasm from "./relay.wasm";
import { initSync, handle_fetch } from "./relay.js";

let ready = false;

export default {
  fetch(request, env, ctx) {
    if (!ready) {
      initSync({ module: wasm });
      ready = true;
    }
    return handle_fetch(request, env, ctx);
  },
};
"#;

/// Compiles `labtether-push-relay-worker` to `wasm32-unknown-unknown` and writes the
/// deployable Worker bundle to `--out-dir`.
pub fn cmd_build_push_relay(rust_root: &Path, args: &[String]) -> Result<(), String> {
    let out_dir = match args {
        [flag, dir] if flag == "--out-dir" => PathBuf::from(dir),
        _ => return Err("usage: build-push-relay --out-dir <dir>".to_owned()),
    };
    let wasm = compile(rust_root)?;
    let (js, optimized_wasm) = bind(&wasm)?;
    write_bundle(&out_dir, &js, &optimized_wasm)
}

fn compile(rust_root: &Path) -> Result<PathBuf, String> {
    let built = Command::new("cargo")
        .args(["build", "--locked", "--profile", "web", "--target", TARGET])
        .args(["-p", APP])
        .current_dir(rust_root)
        // Native host linker flags do not apply to wasm32.
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .status()
        .map_err(|e| format!("could not start cargo: {e}"))?;
    if !built.success() {
        return Err(format!("{APP} did not compile for {TARGET}"));
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| rust_root.join("target"), PathBuf::from);
    Ok(target
        .join(TARGET)
        .join("web")
        .join(format!("{ARTIFACT_STEM}.wasm")))
}

fn bind(wasm: &Path) -> Result<(Vec<u8>, Vec<u8>), String> {
    let mut bound = Bindgen::new()
        .input_path(wasm)
        .web(true)
        .map_err(|e| format!("{e:#}"))?
        .typescript(false)
        .omit_default_module_path(true)
        .remove_name_section(true)
        .remove_producers_section(true)
        .generate_output()
        .map_err(|e| format!("wasm-bindgen: {e:#}"))?;
    let scripts = bound.snippets().values().any(|scripts| !scripts.is_empty());
    if scripts || !bound.local_modules().is_empty() {
        return Err("a crate brought JS snippets that build-push-relay does not copy".to_owned());
    }
    let optimized = optimize_wasm(bound.wasm_mut().emit_wasm())?;
    Ok((bound.js().as_bytes().to_vec(), optimized))
}

fn optimize_wasm(raw: Vec<u8>) -> Result<Vec<u8>, String> {
    let temp = std::env::temp_dir().join(format!("lt-relay-wasm-opt-{}", std::process::id()));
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
                "relay.wasm: wasm-opt -Oz reduced {} -> {} bytes (saved {} bytes)",
                raw.len(),
                shrunk.len(),
                saved
            );
            Ok(shrunk)
        }
        Ok(status) => Err(format!("wasm-opt exited with {status}")),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            eprintln!("build-push-relay: wasm-opt not found on PATH; skipping size optimization");
            Ok(raw)
        }
        Err(err) => Err(format!("could not run wasm-opt: {err}")),
    };
    let _ = fs::remove_dir_all(&temp);
    result
}

fn write_bundle(out_dir: &Path, js: &[u8], wasm: &[u8]) -> Result<(), String> {
    let _ = fs::remove_dir_all(out_dir);
    fs::create_dir_all(out_dir)
        .map_err(|e| format!("could not create {}: {e}", out_dir.display()))?;
    fs::write(out_dir.join("relay.js"), js).map_err(|e| format!("write relay.js: {e}"))?;
    fs::write(out_dir.join("relay.wasm"), wasm).map_err(|e| format!("write relay.wasm: {e}"))?;
    fs::write(out_dir.join("worker.mjs"), WORKER_BOOTSTRAP_MJS)
        .map_err(|e| format!("write worker.mjs: {e}"))?;
    println!(
        "push-relay bundle -> {} (relay.wasm: {} bytes, relay.js: {} bytes)",
        out_dir.display(),
        wasm.len(),
        js.len()
    );
    Ok(())
}
