//! Cargo workspace dependency graph, affected-crate selection, and architectural invariants.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::Deserialize;

const GPUI_CRATES: &[&str] = &["labtether-ui-desktop", "labtether-desktop"];
const MACOS_CHECK_CRATES: &[&str] = &[
    "labtether-agent-macos-sys",
    "labtether-agent-platform",
    "labtether-agent-rs",
    "labtether-agent-screen",
    "labtether-agent-app",
    "labtether-mobile-ffi",
    "labtether-ui-desktop",
    "labtether-desktop",
];
const WINDOWS_CHECK_CRATES: &[&str] = &[
    "labtether-agent-windows-sys",
    "labtether-cli-platform",
    "labtether-cli-rs",
    "labtether-agent-platform",
    "labtether-agent-rs",
    "labtether-agent-screen",
    "labtether-agent-app",
    "labtether-ui-desktop",
    "labtether-desktop",
];
/// Without `x11` and `wayland` the Linux app opens no window. Without `font-kit` the macOS app
/// draws no text. Neither is on by default, and the build and headless tests pass without them.
const DESKTOP_PLATFORM_FEATURES: &[&str] = &["font-kit", "wayland", "x11"];
const MAX_TEST_BINARIES: usize = 2;
const POSTGRES_CHECK_CRATES: &[&str] = &[
    "labtether-hub-db",
    "labtether-hub-core",
    "labtether-hub-server",
    "labtether-hub-rs",
];
const MOBILE_FFI_CRATES: &[&str] = &["labtether-mobile-ffi"];
const FORBIDDEN_PROTOCOL_DEPS: &[&str] = &["tokio", "hyper", "axum", "ureq", "gpui"];

#[derive(Debug, Clone, Deserialize)]
pub struct CargoMetadata {
    pub workspace_root: String,
    pub packages: Vec<PackageInfo>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PackageInfo {
    pub name: String,
    pub edition: String,
    pub manifest_path: String,
    pub publish: Option<Vec<String>>,
    pub dependencies: Vec<DependencyInfo>,
    #[serde(default)]
    pub targets: Vec<TargetInfo>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TargetInfo {
    pub kind: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DependencyInfo {
    pub name: String,
    pub source: Option<String>,
    pub path: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub features: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct WorkspaceGraph {
    packages: BTreeMap<String, PackageNode>,
    normal_reverse_deps: BTreeMap<String, BTreeSet<String>>,
    dev_reverse_deps: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone)]
struct PackageNode {
    rel_dir: String,
    edition: String,
    publish_disabled: bool,
    deps: Vec<DependencyInfo>,
    test_binaries: usize,
    is_gpui: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AffectedPlan {
    pub headless_packages: Vec<String>,
    pub gpui_packages: Vec<String>,
    pub run_postgres: bool,
    pub run_mobile_bindings: bool,
    pub run_macos: bool,
    pub run_windows: bool,
}

impl WorkspaceGraph {
    pub fn from_metadata(meta: CargoMetadata) -> Self {
        let root = normalize_path(&meta.workspace_root);
        let root_prefix = format!("{root}/");
        let names: BTreeSet<String> = meta.packages.iter().map(|p| p.name.clone()).collect();

        let mut packages = BTreeMap::new();
        let mut normal_reverse_deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut dev_reverse_deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

        for pkg in meta.packages {
            let manifest = normalize_path(&pkg.manifest_path);
            let rel_manifest = manifest.strip_prefix(&root_prefix).unwrap_or(&manifest);
            let rel_dir = rel_manifest
                .rsplit_once('/')
                .map(|(dir, _)| dir.to_owned())
                .unwrap_or_default();

            let is_gpui = GPUI_CRATES.contains(&pkg.name.as_str())
                || pkg
                    .dependencies
                    .iter()
                    .any(|d| d.name == "gpui" && !is_ui_kit(&pkg.name));

            for dep in &pkg.dependencies {
                if names.contains(&dep.name) {
                    let target = if dep.kind.as_deref() == Some("dev") {
                        &mut dev_reverse_deps
                    } else {
                        &mut normal_reverse_deps
                    };
                    target
                        .entry(dep.name.clone())
                        .or_default()
                        .insert(pkg.name.clone());
                }
            }

            let publish_disabled = matches!(pkg.publish.as_deref(), Some([]));
            let test_binaries = pkg
                .targets
                .iter()
                .filter(|t| t.kind.iter().any(|k| k == "test"))
                .count();
            packages.insert(
                pkg.name,
                PackageNode {
                    rel_dir,
                    edition: pkg.edition,
                    publish_disabled,
                    deps: pkg.dependencies,
                    test_binaries,
                    is_gpui,
                },
            );
        }

        Self {
            packages,
            normal_reverse_deps,
            dev_reverse_deps,
        }
    }

    pub fn select_all(&self, include_gpui: bool) -> AffectedPlan {
        let mut headless = Vec::new();
        let mut gpui = Vec::new();
        for (name, node) in &self.packages {
            if node.is_gpui {
                if include_gpui {
                    gpui.push(name.clone());
                }
            } else {
                headless.push(name.clone());
            }
        }
        AffectedPlan {
            run_postgres: self
                .packages
                .keys()
                .any(|p| POSTGRES_CHECK_CRATES.contains(&p.as_str())),
            run_mobile_bindings: self
                .packages
                .keys()
                .any(|p| MOBILE_FFI_CRATES.contains(&p.as_str())),
            run_macos: !headless.is_empty() || !gpui.is_empty(),
            run_windows: !headless.is_empty() || !gpui.is_empty(),
            headless_packages: headless,
            gpui_packages: gpui,
        }
    }

    pub fn select_affected(&self, repo_changed_paths: &[String]) -> AffectedPlan {
        let mut direct = BTreeSet::new();
        let mut full_workspace = false;

        for raw in repo_changed_paths {
            let path = normalize_path(raw);
            if is_check_setup(&path) {
                full_workspace = true;
                continue;
            }
            let Some(rel) = path.strip_prefix("rust/") else {
                continue;
            };
            if is_workspace_global(rel) {
                full_workspace = true;
                continue;
            }
            if let Some(pkg) = self.owner_package(rel) {
                direct.insert(pkg);
            }
        }

        if full_workspace {
            return self.select_all(true);
        }

        // Propagate only normal/build dependencies transitively; a dev-dependency means the
        // dependent's tests must re-run, not that its library output changed for downstream crates.
        let mut runtime_affected = BTreeSet::new();
        let mut queue: VecDeque<String> = direct.into_iter().collect();
        while let Some(pkg) = queue.pop_front() {
            if !runtime_affected.insert(pkg.clone()) {
                continue;
            }
            if let Some(dependents) = self.normal_reverse_deps.get(&pkg) {
                for dep in dependents {
                    if !runtime_affected.contains(dep) {
                        queue.push_back(dep.clone());
                    }
                }
            }
        }

        let mut affected = runtime_affected.clone();
        for pkg in &runtime_affected {
            if let Some(dev_dependents) = self.dev_reverse_deps.get(pkg) {
                affected.extend(dev_dependents.iter().cloned());
            }
        }

        let mut headless_packages = Vec::new();
        let mut gpui_packages = Vec::new();
        for name in &affected {
            if let Some(node) = self.packages.get(name) {
                if node.is_gpui {
                    gpui_packages.push(name.clone());
                } else {
                    headless_packages.push(name.clone());
                }
            }
        }

        let run_postgres = affected
            .iter()
            .any(|p| POSTGRES_CHECK_CRATES.contains(&p.as_str()));
        let run_mobile_bindings = runtime_affected
            .iter()
            .any(|p| MOBILE_FFI_CRATES.contains(&p.as_str()));
        let run_macos = runtime_affected
            .iter()
            .any(|p| MACOS_CHECK_CRATES.contains(&p.as_str()));
        let run_windows = runtime_affected
            .iter()
            .any(|p| WINDOWS_CHECK_CRATES.contains(&p.as_str()));

        AffectedPlan {
            headless_packages,
            gpui_packages,
            run_postgres,
            run_mobile_bindings,
            run_macos,
            run_windows,
        }
    }

    /// Verifies structural workspace boundaries that keep builds and tests fast.
    pub fn verify_invariants(&self) -> Vec<String> {
        let mut errors = Vec::new();
        for (name, node) in &self.packages {
            if node.edition != "2024" {
                errors.push(format!(
                    "{name}: expected edition 2024, found {}",
                    node.edition
                ));
            }
            if !node.publish_disabled {
                errors.push(format!("{name}: must set publish = false"));
            }
            if node.test_binaries > MAX_TEST_BINARIES {
                errors.push(format!(
                    "{name}: has {} integration test binaries (max {MAX_TEST_BINARIES}); consolidate into shared suite binaries",
                    node.test_binaries
                ));
            }
            for dep in &node.deps {
                if dep.name == "labtether-protocol" && dep.path.is_none() {
                    errors.push(format!(
                        "{name}: labtether-protocol must use local workspace path, not {:?}",
                        dep.source
                    ));
                }
                if dep.name == "gpui_platform" {
                    for feature in DESKTOP_PLATFORM_FEATURES {
                        if !dep.features.iter().any(|f| f == feature) {
                            errors
                                .push(format!("{name}: gpui_platform needs the {feature} feature"));
                        }
                    }
                }
                if dep.name == "ring" {
                    errors.push(format!(
                        "{name}: direct dependency on ring is forbidden; use labtether-pq-crypto / aws-lc-rs for post-quantum TLS"
                    ));
                }
            }
        }

        if let Some(ui_state) = self.packages.get("labtether-ui-state")
            && ui_state.deps.iter().any(|d| d.name == "gpui")
        {
            errors.push("labtether-ui-state must not depend on gpui".to_owned());
        }
        if let Some(protocol) = self.packages.get("labtether-protocol") {
            for dep in &protocol.deps {
                if FORBIDDEN_PROTOCOL_DEPS.contains(&dep.name.as_str()) {
                    errors.push(format!(
                        "labtether-protocol must remain IO-free (found dependency {})",
                        dep.name
                    ));
                }
            }
        }
        errors
    }

    fn owner_package(&self, rust_rel_path: &str) -> Option<String> {
        let mut best: Option<(&str, usize)> = None;
        for (name, node) in &self.packages {
            if node.rel_dir.is_empty() {
                continue;
            }
            let prefix = format!("{}/", node.rel_dir);
            if rust_rel_path == node.rel_dir || rust_rel_path.starts_with(&prefix) {
                let len = node.rel_dir.len();
                if best.is_none_or(|(_, prev)| len > prev) {
                    best = Some((name.as_str(), len));
                }
            }
        }
        best.map(|(name, _)| name.to_owned())
    }
}

fn is_ui_kit(name: &str) -> bool {
    name == "labtether-ui-kit"
}

/// The checks run through these files, so a change to one of them needs every check.
fn is_check_setup(path: &str) -> bool {
    path == ".github/workflows/rust-ci.yml"
        || path == ".github/workflows/rust-ci-platform.yml"
        || path.starts_with(".github/actions/setup-rust-build/")
        || path.starts_with(".github/actions/setup-gpui-build/")
        || path.starts_with(".github/actions/setup-sccache/")
        || path.starts_with(".github/actions/install-rust-tools/")
        || matches!(
            path,
            "scripts/ci/apt-install-missing.sh"
                | "scripts/ci/ensure-stable-rust.sh"
                | "scripts/ci/in-background.sh"
                | "scripts/ci/install-rust-tools.sh"
                | "scripts/ci/select-rust-affected.sh"
                | "scripts/ci/start-test-postgres.sh"
        )
}

fn is_workspace_global(rel: &str) -> bool {
    matches!(
        rel,
        "Cargo.toml"
            | "Cargo.lock"
            | "rust-toolchain.toml"
            | "deny.toml"
            | "clippy.toml"
            | ".cargo/config.toml"
            | ".config/nextest.toml"
            | "crates/agent/clippy.toml"
            | "apps/labtether-agent/clippy.toml"
    ) || rel.starts_with("crates/vendor/")
}

fn normalize_path(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned()
}

#[cfg(test)]
mod tests;
