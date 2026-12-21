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
