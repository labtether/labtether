//! Workspace task runner (`cargo xtask`) replacing bash/Python CI glue for Rust + GPUI.

#[cfg(feature = "web")]
mod build_push_relay;
#[cfg(feature = "web")]
mod build_web;
mod cutover_audit;
mod gpui_version;
mod graph;
mod policy;
mod release;
mod shards;
mod smoke_docker;
mod workflow_costs;
mod xcframework;

use std::env;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use graph::{AffectedPlan, CargoMetadata, WorkspaceGraph};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("xtask error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print_usage();
        return Err("missing subcommand".to_owned());
    };
    let rest = &args[1..];

    match cmd {
        "verify-workspace" => cmd_verify_workspace(),
        "cutover-audit" => cmd_cutover_audit(),
        "workflow-costs" => cmd_workflow_costs(),
        "check-policy" => cmd_check_policy(),
        "smoke-docker" => smoke_docker::cmd_smoke_docker(rest),
        "smoke-desktop" => release::smoke_desktop::cmd_smoke_desktop(rest),
        "check-latest-gpui" => gpui_version::check_latest_gpui(&rust_root()),
        "build-ios-xcframework" => xcframework::cmd_build_ios_xcframework(rest),
        #[cfg(feature = "web")]
        "build-web" => build_web::cmd_build_web(&rust_root(), rest),
        #[cfg(not(feature = "web"))]
        "build-web" => Err("run: cargo run -p xtask --features web -- build-web ...".to_owned()),
        #[cfg(feature = "web")]
        "build-push-relay" => build_push_relay::cmd_build_push_relay(&rust_root(), rest),
        #[cfg(not(feature = "web"))]
        "build-push-relay" => {
            Err("run: cargo run -p xtask --features web -- build-push-relay ...".to_owned())
        }
        "package-release" => cmd_package_release(rest),
        "seal-candidate" => release::seal::cmd_seal_candidate(&rust_root(), rest),
        "verify-seal" => release::promote::cmd_verify_seal(rest),
        "sign-file" => release::minisign::cmd_sign_file(rest),
        "verify-sig" => release::minisign::cmd_verify_sig(rest),
        "pack-linux" => release::pack_linux::cmd_pack_linux(rest),
        "pack-macos" => release::pack_macos::cmd_pack_macos(rest),
        "pack-windows" => release::pack_windows::cmd_pack_windows(rest),
        "visual-parity" => release::visual_parity::cmd_visual_parity(rest),
        "affected" => cmd_affected(rest),
        "check" => cmd_check(rest),
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        other => {
            print_usage();
            Err(format!("unknown subcommand: {other}"))
        }
    }
}

fn print_usage() {
    println!(
        "Usage:\n  \
         cargo xtask verify-workspace\n  \
         cargo xtask cutover-audit\n  \
         cargo xtask workflow-costs\n  \
         cargo xtask check-policy\n  \
         cargo xtask smoke-docker --image <image_ref> [--dry-run]\n  \
         cargo xtask smoke-desktop --binary <path> [--bundle-dir <dir>] [--platform linux|macos|windows] [--expected-version <ver>] [--exec-version] [--dry-run]\n  \
         cargo xtask check-latest-gpui\n  \
         cargo xtask build-ios-xcframework [--out-dir <path>] [--dry-run] [--bindings-only]\n  \
         cargo run -p xtask --features web -- build-web --out-dir <path>\n  \
         cargo run -p xtask --features web -- build-push-relay --out-dir <path>\n  \
         cargo xtask package-release --version <semver> --target <triple> --bin-dir <dir> --out-dir <dir> [--binary <name>] [--git-sha <sha>] [--dry-run]\n  \
         cargo xtask seal-candidate --artifacts-dir <dir> --version <semver> --git-sha <sha> [--out <path>] [--docker-image <repo@sha256:...>] [--verify-only]\n  \
         cargo xtask verify-seal --candidate-dir <dir> --version <semver> --git-sha <sha> [--ref main] [--rc-conclusion success] [--docker-digest sha256:...]\n  \
         cargo xtask sign-file --file <path> --version <semver> [--out <sig>] [--key-env <VAR>]\n  \
         cargo xtask verify-sig --file <path> --sig <path> --pubkey <path> [--updater-feed]\n  \
         cargo xtask pack-linux --version <semver> --arch <amd64|arm64> --binary <path> --out-dir <dir> [--dry-run]\n  \
         cargo xtask pack-macos --version <semver> --binary <path> --out-dir <dir> [--dry-run]\n  \
         cargo xtask pack-windows --version <semver> --bin-dir <dir> --out-dir <dir> [--ledger <path>] [--max-signs <n>] [--dry-run]\n  \
         cargo xtask visual-parity --baseline <png> --candidate <png> [--diff-out <png>] [--min-parity <pct>] [--threshold <f64>]\n  \
         cargo xtask affected [--base <ref>] [--head <ref>] [--all] [--github-output <path>]\n  \
         cargo xtask check [--base <ref>] [--head <ref>] [--all] [--include-gpui]"
    );
}

fn rust_root() -> PathBuf {
    if let Some(raw) = env::var_os("LABTETHER_RUST_ROOT").filter(|v| !v.is_empty()) {
        return PathBuf::from(raw);
    }
    if let Ok(cwd) = env::current_dir() {
        if cwd.join("Cargo.toml").is_file() && cwd.join("xtask/Cargo.toml").is_file() {
            return cwd;
        }
        let nested = cwd.join("rust");
        if nested.join("Cargo.toml").is_file() && nested.join("xtask/Cargo.toml").is_file() {
            return nested;
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives inside rust/")
        .to_path_buf()
}

fn repo_root() -> PathBuf {
    rust_root()
        .parent()
        .expect("rust/ lives inside repo root")
        .to_path_buf()
}

fn load_graph() -> Result<WorkspaceGraph, String> {
    let out = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(rust_root())
        .output()
        .map_err(|e| format!("failed to run cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let meta: CargoMetadata =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("parse metadata: {e}"))?;
    Ok(WorkspaceGraph::from_metadata(meta))
}

fn git_changed_files(base: &str, head: &str) -> Result<Vec<String>, String> {
    let out = Command::new("git")
        .args([
            "diff",
            "--name-only",
            "--no-renames",
            "--diff-filter=ACDMRTUXB",
            base,
            head,
        ])
        .current_dir(repo_root())
        .output()
        .map_err(|e| format!("failed to run git diff: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git diff {base} {head} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

fn cmd_verify_workspace() -> Result<(), String> {
    let graph = load_graph()?;
    let errors = graph.verify_invariants();
    if errors.is_empty() {
        println!("workspace invariants ok");
        return Ok(());
    }
    for err in &errors {
        eprintln!("  - {err}");
    }
    Err(format!("{} workspace invariant violation(s)", errors.len()))
}

fn cmd_cutover_audit() -> Result<(), String> {
    let report = cutover_audit::run_cutover_audit(&rust_root())?;
    println!("{}", cutover_audit::format_audit_report(&report));
    if report.passed {
        Ok(())
    } else {
        Err("v3 cutover audit failed".to_owned())
    }
}

fn cmd_workflow_costs() -> Result<(), String> {
    let violations = workflow_costs::check_workflow_costs(&repo_root())?;
    if violations.is_empty() {
        println!("workflow cost checks ok (R1-R8)");
        return Ok(());
    }
    for err in &violations {
        eprintln!("  - {err}");
    }
    Err(format!("{} workflow cost violation(s)", violations.len()))
}

fn cmd_check_policy() -> Result<(), String> {
    let graph = load_graph()?;
    let results = policy::run_all_policies(&graph, &rust_root(), &repo_root());
    match policy::summarize_results(&results) {
        Ok(report) => {
            println!("{report}");
            Ok(())
        }
        Err(report) => Err(report),
    }
}

fn cmd_package_release(args: &[String]) -> Result<(), String> {
    let opts = release::parse_release_args(args)?;
    let manifest = release::run_package_release(&rust_root(), &opts)?;
    let mode = if opts.dry_run { "dry-run" } else { "staged" };
    println!(
        "[{mode}] {} ({}) -> {} ({} artifact(s), gpui {}, {}, {})",
        manifest.version,
        manifest.target_triple,
        opts.out_dir.display(),
        manifest.artifacts.len(),
        manifest.gpui_version,
        manifest.tls_key_exchange,
        manifest.at_rest_cipher,
    );
    Ok(())
}

fn resolve_plan(
    graph: &WorkspaceGraph,
    args: &[String],
) -> Result<(AffectedPlan, Option<PathBuf>, bool), String> {
    let mut base: Option<String> = None;
    let mut head = "HEAD".to_owned();
    let mut all = false;
    let mut include_gpui = false;
    let mut github_output: Option<PathBuf> = None;

    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--all" => {
                all = true;
                idx += 1;
            }
            "--include-gpui" => {
                include_gpui = true;
                idx += 1;
            }
            "--base" => {
                base = Some(next_value(args, &mut idx, "--base")?);
            }
            "--head" => {
                head = next_value(args, &mut idx, "--head")?;
            }
            "--github-output" => {
                github_output = Some(PathBuf::from(next_value(
                    args,
                    &mut idx,
                    "--github-output",
                )?));
            }
            other => return Err(format!("unknown flag: {other}")),
        }
    }

    let plan = if all || base.is_none() {
        graph.select_all(include_gpui || all)
    } else {
        let changed = git_changed_files(base.as_deref().unwrap_or("origin/main"), &head)?;
        graph.select_affected(&changed)
    };
    Ok((plan, github_output, include_gpui))
}

fn next_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    let val = args
        .get(*idx + 1)
        .ok_or_else(|| format!("missing value for {flag}"))?
        .clone();
    *idx += 2;
    Ok(val)
}

fn cmd_affected(args: &[String]) -> Result<(), String> {
    let graph = load_graph()?;
    let (plan, github_output, _) = resolve_plan(&graph, args)?;

    println!("headless: {}", plan.headless_packages.join(" "));
    println!("gpui: {}", plan.gpui_packages.join(" "));
    println!("postgres: {}", plan.run_postgres);
    println!("mobile_bindings: {}", plan.run_mobile_bindings);
    println!("macos: {}", plan.run_macos);
    println!("windows: {}", plan.run_windows);

    if let Some(path) = github_output {
        write_github_outputs(&path, &plan)?;
    }
    Ok(())
}

fn write_github_outputs(path: &Path, plan: &AffectedPlan) -> Result<(), String> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    let shards = shards::test_shards(&plan.headless_packages, plan.run_postgres);
    let shards = serde_json::to_string(&shards).map_err(|e| format!("write test shards: {e}"))?;
    let lines = [
        format!("run_headless={}", !plan.headless_packages.is_empty()),
        format!("run_gpui={}", !plan.gpui_packages.is_empty()),
        format!("test_shards={shards}"),
        format!("run_mobile_bindings={}", plan.run_mobile_bindings),
        format!("run_macos={}", plan.run_macos),
        format!("run_windows={}", plan.run_windows),
        format!("headless_packages={}", plan.headless_packages.join(" ")),
        format!("gpui_packages={}", plan.gpui_packages.join(" ")),
    ];
    for line in lines {
        writeln!(file, "{line}").map_err(|e| format!("write {}: {e}", path.display()))?;
    }
    Ok(())
}

fn cmd_check(args: &[String]) -> Result<(), String> {
    cmd_verify_workspace()?;
    let graph = load_graph()?;
    let (plan, _, include_gpui) = resolve_plan(&graph, args)?;

    let mut packages = plan.headless_packages;
    if include_gpui {
        packages.extend(plan.gpui_packages);
    }
    if packages.is_empty() {
        println!("no affected Rust crates");
        return Ok(());
    }

    run_cargo(&["fmt", "--all", "--", "--check"])?;

    let mut clippy_args = vec!["clippy", "--all-targets"];
    for pkg in &packages {
        clippy_args.push("-p");
        clippy_args.push(pkg);
    }
    clippy_args.extend(["--", "-D", "warnings"]);
    run_cargo(&clippy_args)?;

    let has_nextest = Command::new("cargo")
        .args(["nextest", "--version"])
        .current_dir(rust_root())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    let mut test_args: Vec<&str> = if has_nextest {
        vec!["nextest", "run", "--no-tests=pass"]
    } else {
        vec!["test"]
    };
    for pkg in &packages {
        test_args.push("-p");
        test_args.push(pkg);
    }
    run_cargo(&test_args)
}

fn run_cargo(args: &[&str]) -> Result<(), String> {
    println!("+ cargo {}", args.join(" "));
    let status = Command::new("cargo")
        .args(args)
        .current_dir(rust_root())
        .status()
        .map_err(|e| format!("spawn cargo {}: {e}", args.join(" ")))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("cargo {} exited with {status}", args.join(" ")))
    }
}
