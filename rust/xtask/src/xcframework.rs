//! UniFFI Swift bindings and `LabTetherCore.xcframework` packaging for iOS.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const PACKAGE_NAME: &str = "labtether-mobile-ffi";
const STATICLIB_NAME: &str = "liblabtether_mobile_ffi.a";
const XCFRAMEWORK_NAME: &str = "LabTetherCore.xcframework";
const DEFAULT_FFI_HEADER: &str = "labtether_mobile_ffiFFI.h";
const IOS_TARGETS: [&str; 3] = [
    "aarch64-apple-ios",
    "aarch64-apple-ios-sim",
    "x86_64-apple-ios",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostOs {
    Macos,
    Linux,
    Windows,
}

impl HostOs {
    pub fn current() -> Result<Self, String> {
        match env::consts::OS {
            "macos" => Ok(Self::Macos),
            "linux" => Ok(Self::Linux),
            "windows" => Ok(Self::Windows),
            other => Err(format!("unsupported host OS for iOS FFI tooling: {other}")),
        }
    }

    pub fn cdylib_filename(self) -> &'static str {
        match self {
            Self::Macos => "liblabtether_mobile_ffi.dylib",
            Self::Linux => "liblabtether_mobile_ffi.so",
            Self::Windows => "labtether_mobile_ffi.dll",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildOptions {
    pub out_dir: PathBuf,
    pub dry_run: bool,
    pub bindings_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl PlannedCommand {
    fn new(program: &str, args: &[&str]) -> Self {
        Self {
            program: program.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        }
    }

    fn flag(mut self, name: &str, value: &str) -> Self {
        self.args.push(name.to_owned());
        self.args.push(value.to_owned());
        self
    }

    fn flag_path(self, name: &str, path: &Path) -> Self {
        self.flag(name, &path.to_string_lossy())
    }

    pub fn display_line(&self) -> String {
        std::iter::once(shell_quote(&self.program))
            .chain(self.args.iter().map(|arg| shell_quote(arg)))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildPlan {
    pub swift_dir: PathBuf,
    pub headers_dir: PathBuf,
    pub sim_universal_lib: PathBuf,
    pub xcframework_path: PathBuf,
    pub host_cdylib: PathBuf,
    pub host_build_cmd: PlannedCommand,
    pub bindgen_cmd: PlannedCommand,
    pub ios_build_cmds: Vec<PlannedCommand>,
    pub lipo_cmd: Option<PlannedCommand>,
    pub xcodebuild_cmd: Option<PlannedCommand>,
}

pub fn cmd_build_ios_xcframework(args: &[String]) -> Result<(), String> {
    let rust_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives inside rust/")
        .to_path_buf();
    let default_out = rust_root
        .parent()
        .map(|repo| repo.join("dist").join("ios"))
        .unwrap_or_else(|| rust_root.join("../dist/ios"));
    let cwd = env::current_dir().unwrap_or_else(|_| rust_root.clone());

    let Some(options) = parse_args(args, &cwd, &default_out)? else {
        println!(
            "Usage:\n  cargo xtask build-ios-xcframework [--out-dir <path>] [--dry-run] [--bindings-only]\n\
             Default output: ../dist/ios"
        );
        return Ok(());
    };

    let host_os = HostOs::current()?;
    let env_target = env::var("CARGO_TARGET_DIR").ok();
    let target_dir = resolve_target_dir(&rust_root, env_target.as_deref());
    let plan = plan_xcframework_build(&options, &target_dir, host_os);

    if options.dry_run {
        print_plan(&plan, &options);
        return Ok(());
    }
    if !options.bindings_only && host_os != HostOs::Macos {
        return Err(
            "full XCFramework packaging requires macOS with Xcode; pass --bindings-only to \
             emit Swift bindings on this host, or --dry-run to inspect the build steps"
                .to_owned(),
        );
    }

    run_command(&plan.host_build_cmd, &rust_root)?;
    if !plan.host_cdylib.is_file() {
        return Err(format!(
            "host cdylib missing: {}",
            plan.host_cdylib.display()
        ));
    }

    ensure_dir(&plan.swift_dir)?;
    run_command(&plan.bindgen_cmd, &rust_root)?;
    let (header, modulemap) = stage_headers(&plan.swift_dir, &plan.headers_dir)?;
    if options.bindings_only {
        println!(
            "swift bindings: {}\nheader: {}\nmodulemap: {}",
            plan.swift_dir.display(),
            header.display(),
            modulemap.display()
        );
        return Ok(());
    }

    for cmd in &plan.ios_build_cmds {
        run_command(cmd, &rust_root)?;
    }
    if let Some(sim_dir) = plan.sim_universal_lib.parent() {
        ensure_dir(sim_dir)?;
    }
    if let Some(lipo) = &plan.lipo_cmd {
        run_command(lipo, &rust_root)?;
    }
    if plan.xcframework_path.exists() {
        fs::remove_dir_all(&plan.xcframework_path)
            .map_err(|e| format!("remove {}: {e}", plan.xcframework_path.display()))?;
    }
    if let Some(xcb) = &plan.xcodebuild_cmd {
        run_command(xcb, &rust_root)?;
    }
    println!(
        "xcframework: {}\nswift bindings: {}",
        plan.xcframework_path.display(),
        plan.swift_dir.display()
    );
    Ok(())
}

pub fn parse_args(
    args: &[String],
    cwd: &Path,
    default_out_dir: &Path,
) -> Result<Option<BuildOptions>, String> {
    let mut out_dir = default_out_dir.to_path_buf();
    let mut dry_run = false;
    let mut bindings_only = false;
    let mut iter = args.iter();

    while let Some(arg) = iter.next() {
        if let Some(raw) = arg.strip_prefix("--out-dir=") {
            out_dir = resolve_out_dir(cwd, raw)?;
            continue;
        }
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--dry-run" => dry_run = true,
            "--bindings-only" => bindings_only = true,
            "--out-dir" => {
                let raw = iter.next().ok_or("missing value for --out-dir")?;
                out_dir = resolve_out_dir(cwd, raw)?;
            }
            other => return Err(format!("unknown flag: {other}")),
        }
    }

    Ok(Some(BuildOptions {
        out_dir,
        dry_run,
        bindings_only,
    }))
}

pub fn resolve_target_dir(rust_root: &Path, cargo_target_dir: Option<&str>) -> PathBuf {
    match cargo_target_dir.map(str::trim).filter(|v| !v.is_empty()) {
        Some(raw) => resolve_path(rust_root, raw),
        None => rust_root.join("target"),
    }
}

pub fn plan_xcframework_build(
    options: &BuildOptions,
    target_dir: &Path,
    host_os: HostOs,
) -> BuildPlan {
    let swift_dir = options.out_dir.join("swift");
    let headers_dir = options.out_dir.join("headers");
    let sim_universal_lib = options.out_dir.join("sim-universal").join(STATICLIB_NAME);
    let xcframework_path = options.out_dir.join(XCFRAMEWORK_NAME);

    // Use the unstripped dev cdylib for metadata inspection because `[profile.release]`
    // strips symbols needed by `uniffi-bindgen generate --library`.
    let host_cdylib = target_dir.join("debug").join(host_os.cdylib_filename());
    let host_build_cmd = PlannedCommand::new("cargo", &["build", "-p", PACKAGE_NAME, "--lib"]);
    let bindgen_cmd = PlannedCommand::new("cargo", &["run", "-p", PACKAGE_NAME])
        .flag("--features", "bindgen-cli")
        .flag("--bin", "uniffi-bindgen")
        .flag("--", "generate")
        .flag_path("--library", &host_cdylib)
        .flag("--language", "swift")
        .flag_path("--out-dir", &swift_dir);

    let [device, sim_arm64, sim_x86_64] = IOS_TARGETS;
    let (ios_build_cmds, lipo_cmd, xcodebuild_cmd) = if options.bindings_only {
        (Vec::new(), None, None)
    } else {
        // Emit only static libraries for iOS targets so cross-compilation never attempts
        // to link an unneeded iOS cdylib against a host sysroot.
        let ios_cmds = IOS_TARGETS
            .iter()
            .map(|target| {
                PlannedCommand::new(
                    "cargo",
                    &[
                        "rustc",
                        "-p",
                        PACKAGE_NAME,
                        "--release",
                        "--lib",
                        "--crate-type",
                        "staticlib",
                    ],
                )
                .flag("--target", target)
            })
            .collect();
        let lib = |t: &str| target_dir.join(t).join("release").join(STATICLIB_NAME);
        let lipo = PlannedCommand::new(
            "lipo",
            &[
                "-create",
                &lib(sim_arm64).to_string_lossy(),
                &lib(sim_x86_64).to_string_lossy(),
            ],
        )
        .flag_path("-output", &sim_universal_lib);
        let xcb = PlannedCommand::new("xcodebuild", &["-create-xcframework"])
            .flag_path("-library", &lib(device))
            .flag_path("-headers", &headers_dir)
            .flag_path("-library", &sim_universal_lib)
            .flag_path("-headers", &headers_dir)
            .flag_path("-output", &xcframework_path);
        (ios_cmds, Some(lipo), Some(xcb))
    };

    BuildPlan {
        swift_dir,
        headers_dir,
        sim_universal_lib,
        xcframework_path,
        host_cdylib,
        host_build_cmd,
        bindgen_cmd,
        ios_build_cmds,
        lipo_cmd,
        xcodebuild_cmd,
    }
}

pub fn render_modulemap(module_name: &str, header_filename: &str) -> Result<String, String> {
    let valid_module = !module_name.is_empty()
        && !module_name.as_bytes()[0].is_ascii_digit()
        && module_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !valid_module {
        return Err(format!(
            "invalid C module name for modulemap: {module_name}"
        ));
    }
    if !header_filename.ends_with(".h") || header_filename.contains(['/', '\\', '"', '\n', '\r']) {
        return Err(format!(
            "invalid header filename for modulemap: {header_filename}"
        ));
    }
    Ok(format!(
        "module {module_name} {{\n    header \"{header_filename}\"\n    export *\n}}\n"
    ))
}

fn stage_headers(swift_dir: &Path, headers_dir: &Path) -> Result<(PathBuf, PathBuf), String> {
    let entries =
        fs::read_dir(swift_dir).map_err(|e| format!("read {}: {e}", swift_dir.display()))?;
    let mut has_swift = false;
    let mut headers = Vec::new();
    for entry in entries {
        let name = entry
            .map_err(|e| format!("list {}: {e}", swift_dir.display()))?
            .file_name();
        if let Ok(name) = name.into_string() {
            has_swift |= name.ends_with(".swift");
            if name.ends_with("FFI.h") {
                headers.push(name);
            }
        }
    }
    if !has_swift {
        return Err(format!("no .swift generated in {}", swift_dir.display()));
    }
    headers.sort();
    let header = if headers.iter().any(|n| n == DEFAULT_FFI_HEADER) {
        DEFAULT_FFI_HEADER.to_owned()
    } else if headers.len() == 1 {
        headers.remove(0)
    } else {
        return Err(format!(
            "expected one *FFI.h in {}, found [{}]",
            swift_dir.display(),
            headers.join(", ")
        ));
    };

    let module_name = header.strip_suffix(".h").ok_or("missing .h suffix")?;
    ensure_dir(headers_dir)?;
    let (src, dst) = (swift_dir.join(&header), headers_dir.join(&header));
    fs::copy(&src, &dst)
        .map_err(|e| format!("copy {} -> {}: {e}", src.display(), dst.display()))?;
    let modulemap = headers_dir.join("module.modulemap");
    fs::write(&modulemap, render_modulemap(module_name, &header)?)
        .map_err(|e| format!("write {}: {e}", modulemap.display()))?;
    Ok((dst, modulemap))
}

fn print_plan(plan: &BuildPlan, options: &BuildOptions) {
    let mode = if options.bindings_only {
        "bindings-only"
    } else {
        "full xcframework"
    };
    println!(
        "[dry-run] mode: {mode}\n[dry-run] output: {}",
        options.out_dir.display()
    );
    for cmd in [&plan.host_build_cmd, &plan.bindgen_cmd] {
        println!("+ {}", cmd.display_line());
    }
    println!(
        "+ stage headers -> {} and {}",
        plan.headers_dir.join(DEFAULT_FFI_HEADER).display(),
        plan.headers_dir.join("module.modulemap").display()
    );
    for cmd in plan
        .ios_build_cmds
        .iter()
        .chain(&plan.lipo_cmd)
        .chain(&plan.xcodebuild_cmd)
    {
        println!("+ {}", cmd.display_line());
    }
}

fn run_command(cmd: &PlannedCommand, cwd: &Path) -> Result<(), String> {
    let line = cmd.display_line();
    println!("+ {line}");
    let mut proc_cmd = Command::new(&cmd.program);
    proc_cmd.args(&cmd.args).current_dir(cwd);
    if cmd.program == "cargo" && env::var_os("IPHONEOS_DEPLOYMENT_TARGET").is_none() {
        proc_cmd.env("IPHONEOS_DEPLOYMENT_TARGET", "17.0");
    }
    let status = proc_cmd
        .status()
        .map_err(|e| format!("spawn {}: {e}", cmd.program))?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| format!("{line} exited with {status}"))
}

fn ensure_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("create {}: {e}", path.display()))
}

fn shell_quote(raw: &str) -> String {
    if raw.is_empty()
        || raw
            .bytes()
            .any(|b| b.is_ascii_whitespace() || matches!(b, b'\'' | b'"'))
    {
        format!("'{}'", raw.replace('\'', "'\\''"))
    } else {
        raw.to_owned()
    }
}

fn resolve_out_dir(cwd: &Path, raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty value for --out-dir".to_owned());
    }
    Ok(resolve_path(cwd, trimmed))
}

fn resolve_path(base: &Path, raw: &str) -> PathBuf {
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        BuildOptions, HostOs, PlannedCommand, parse_args, plan_xcframework_build, render_modulemap,
        resolve_target_dir,
    };

    /// Risk: missing an iOS target slice, wrong `lipo` inputs, or bad `xcodebuild` flags
    /// break iOS device/simulator builds only on macOS.
    #[test]
    fn plans_full_xcframework_targets_lipo_and_xcodebuild_steps() {
        let opts = BuildOptions {
            out_dir: PathBuf::from("/repo/dist/ios"),
            dry_run: false,
            bindings_only: false,
        };
        let plan = plan_xcframework_build(&opts, Path::new("/repo/rust/target"), HostOs::Macos);
        assert_eq!(
            plan.bindgen_cmd.display_line(),
            "cargo run -p labtether-mobile-ffi --features bindgen-cli --bin uniffi-bindgen -- \
             generate --library /repo/rust/target/debug/liblabtether_mobile_ffi.dylib \
             --language swift --out-dir /repo/dist/ios/swift"
        );
        let ios_lines: Vec<String> = plan
            .ios_build_cmds
            .iter()
            .map(PlannedCommand::display_line)
            .collect();
        assert_eq!(
            ios_lines,
            [
                "cargo rustc -p labtether-mobile-ffi --release --lib --crate-type staticlib --target aarch64-apple-ios",
                "cargo rustc -p labtether-mobile-ffi --release --lib --crate-type staticlib --target aarch64-apple-ios-sim",
                "cargo rustc -p labtether-mobile-ffi --release --lib --crate-type staticlib --target x86_64-apple-ios",
            ]
        );
        assert_eq!(
            plan.lipo_cmd.expect("lipo planned").display_line(),
            "lipo -create /repo/rust/target/aarch64-apple-ios-sim/release/liblabtether_mobile_ffi.a \
             /repo/rust/target/x86_64-apple-ios/release/liblabtether_mobile_ffi.a \
             -output /repo/dist/ios/sim-universal/liblabtether_mobile_ffi.a"
        );
        assert_eq!(
            plan.xcodebuild_cmd
                .expect("xcodebuild planned")
                .display_line(),
            "xcodebuild -create-xcframework \
             -library /repo/rust/target/aarch64-apple-ios/release/liblabtether_mobile_ffi.a \
             -headers /repo/dist/ios/headers \
             -library /repo/dist/ios/sim-universal/liblabtether_mobile_ffi.a \
             -headers /repo/dist/ios/headers \
             -output /repo/dist/ios/LabTetherCore.xcframework"
        );
    }

    /// Risk: `--bindings-only` scheduling Apple packaging or using `.dylib` on Linux/Windows
    /// breaks cross-platform Swift binding checks.
    #[test]
    fn bindings_only_plan_uses_host_cdylib_and_skips_apple_packaging() {
        let target_dir = resolve_target_dir(Path::new("/repo/rust"), Some("/cache/cargo-target"));
        let opts = BuildOptions {
            out_dir: PathBuf::from("/repo/dist/ios"),
            dry_run: false,
            bindings_only: true,
        };
        let linux = plan_xcframework_build(&opts, &target_dir, HostOs::Linux);
        assert_eq!(
            linux.host_cdylib,
            PathBuf::from("/cache/cargo-target/debug/liblabtether_mobile_ffi.so")
        );
        assert!(linux.ios_build_cmds.is_empty());
        assert!(linux.lipo_cmd.is_none() && linux.xcodebuild_cmd.is_none());

        let windows = plan_xcframework_build(&opts, &target_dir, HostOs::Windows);
        assert_eq!(
            windows.host_cdylib,
            PathBuf::from("/cache/cargo-target/debug/labtether_mobile_ffi.dll")
        );
    }

    /// Risk: malformed CLI flags silently write outputs to unexpected paths.
    #[test]
    fn parses_cli_flags_and_rejects_invalid_arguments() {
        let (cwd, default_out) = (Path::new("/repo/rust"), Path::new("/repo/dist/ios"));
        let args = ["--out-dir", "custom-out", "--dry-run", "--bindings-only"].map(str::to_owned);
        assert_eq!(
            parse_args(&args, cwd, default_out).expect("valid flags parse"),
            Some(BuildOptions {
                out_dir: PathBuf::from("/repo/rust/custom-out"),
                dry_run: true,
                bindings_only: true,
            })
        );
        assert!(parse_args(&["--out-dir".to_owned()], cwd, default_out).is_err());
        assert!(parse_args(&["--unknown".to_owned()], cwd, default_out).is_err());
    }

    /// Risk: an invalid `module.modulemap` breaks Clang/Swift header imports inside Xcode.
    #[test]
    fn renders_valid_modulemap_and_rejects_unsafe_names() {
        assert_eq!(
            render_modulemap("labtether_mobile_ffiFFI", "labtether_mobile_ffiFFI.h")
                .expect("valid modulemap renders"),
            "module labtether_mobile_ffiFFI {\n    header \"labtether_mobile_ffiFFI.h\"\n    export *\n}\n"
        );
        assert!(render_modulemap("123bad", "labtether_mobile_ffiFFI.h").is_err());
        assert!(render_modulemap("labtether_mobile_ffiFFI", "../evil.h").is_err());
        assert!(render_modulemap("labtether_mobile_ffiFFI", "not_a_header.txt").is_err());
    }
}
