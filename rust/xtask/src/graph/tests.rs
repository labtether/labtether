use super::{
    CargoMetadata, DESKTOP_PLATFORM_FEATURES, DependencyInfo, PackageInfo, TargetInfo,
    WorkspaceGraph,
};

fn dep(name: &str, path: Option<&str>) -> DependencyInfo {
    DependencyInfo {
        name: name.to_owned(),
        source: path.is_none().then(|| "registry".to_owned()),
        path: path.map(str::to_owned),
        kind: None,
        features: vec![],
    }
}

fn dev_dep(name: &str, path: &str) -> DependencyInfo {
    DependencyInfo {
        kind: Some("dev".to_owned()),
        ..dep(name, Some(path))
    }
}

fn test_target(_name: &str) -> TargetInfo {
    TargetInfo {
        kind: vec!["test".to_owned()],
    }
}

fn sample_graph() -> WorkspaceGraph {
    WorkspaceGraph::from_metadata(CargoMetadata {
        workspace_root: "/repo/rust".to_owned(),
        packages: vec![
            PackageInfo {
                name: "labtether-protocol".to_owned(),
                edition: "2024".to_owned(),
                manifest_path: "/repo/rust/crates/protocol/Cargo.toml".to_owned(),
                publish: Some(vec![]),
                dependencies: vec![],
                targets: vec![test_target("conformance"), test_target("validation")],
            },
            PackageInfo {
                name: "labtether-client-core".to_owned(),
                edition: "2024".to_owned(),
                manifest_path: "/repo/rust/crates/client-core/Cargo.toml".to_owned(),
                publish: Some(vec![]),
                dependencies: vec![dep(
                    "labtether-protocol",
                    Some("/repo/rust/crates/protocol"),
                )],
                targets: vec![],
            },
            PackageInfo {
                name: "labtether-ui-state".to_owned(),
                edition: "2024".to_owned(),
                manifest_path: "/repo/rust/crates/ui-state/Cargo.toml".to_owned(),
                publish: Some(vec![]),
                dependencies: vec![dep(
                    "labtether-client-core",
                    Some("/repo/rust/crates/client-core"),
                )],
                targets: vec![],
            },
            PackageInfo {
                name: "labtether-ui-desktop".to_owned(),
                edition: "2024".to_owned(),
                manifest_path: "/repo/rust/crates/ui-desktop/Cargo.toml".to_owned(),
                publish: Some(vec![]),
                dependencies: vec![
                    dep("labtether-ui-state", Some("/repo/rust/crates/ui-state")),
                    dep("gpui", None),
                ],
                targets: vec![test_target("desktop_suite")],
            },
            PackageInfo {
                name: "labtether-cli-rs".to_owned(),
                edition: "2024".to_owned(),
                manifest_path: "/repo/rust/apps/labtether-cli/Cargo.toml".to_owned(),
                publish: Some(vec![]),
                dependencies: vec![],
                targets: vec![test_target("integration")],
            },
        ],
    })
}

/// Risk: editing a shared core crate skips downstream crates, or editing a leaf CLI crate
/// skips Windows CLI checks or unnecessarily triggers GPUI/macOS jobs.
/// Risk: a broken setup script reaches main, because the pull request that broke it ran no check.
#[test]
fn a_change_to_the_check_setup_runs_every_check() {
    let graph = sample_graph();
    let all = graph.select_all(true);
    for path in [
        ".github/actions/setup-rust-build/action.yml",
        ".github/actions/setup-sccache/action.yml",
        ".github/actions/install-rust-tools/action.yml",
        ".github/workflows/rust-ci.yml",
        ".github/workflows/rust-ci-platform.yml",
        "scripts/ci/apt-install-missing.sh",
    ] {
        assert_eq!(graph.select_affected(&[path.to_owned()]), all, "{path}");
    }
    let release = graph.select_affected(&["scripts/ci/rc-release.sh".to_owned()]);
    assert!(release.headless_packages.is_empty() && release.gpui_packages.is_empty());
}

#[test]
fn affected_selection_propagates_reverse_deps_and_isolates_leaf_edits() {
    let graph = sample_graph();

    let leaf = graph.select_affected(&["rust/apps/labtether-cli/src/main.rs".to_owned()]);
    assert_eq!(leaf.headless_packages, vec!["labtether-cli-rs"]);
    assert!(leaf.gpui_packages.is_empty());
    assert!(!leaf.run_macos);
    assert!(leaf.run_windows);

    let core = graph.select_affected(&["rust/crates/protocol/src/wire.rs".to_owned()]);
    assert_eq!(
        core.headless_packages,
        vec![
            "labtether-client-core",
            "labtether-protocol",
            "labtether-ui-state",
        ]
    );
    assert_eq!(core.gpui_packages, vec!["labtether-ui-desktop"]);
    assert!(core.run_macos);
    assert!(core.run_windows);
}

/// Risk: transitive dev-dependency walks cause mobile-ffi or server edits to trigger
/// macOS/Windows/WASM desktop jobs even though no desktop library code changed.
#[test]
fn dev_dependencies_trigger_one_hop_tests_without_propagating_to_downstream_apps() {
    let graph = WorkspaceGraph::from_metadata(CargoMetadata {
        workspace_root: "/repo/rust".to_owned(),
        packages: vec![
            PackageInfo {
                name: "labtether-mobile-ffi".to_owned(),
                edition: "2024".to_owned(),
                manifest_path: "/repo/rust/crates/mobile-ffi/Cargo.toml".to_owned(),
                publish: Some(vec![]),
                dependencies: vec![],
                targets: vec![],
            },
            PackageInfo {
                name: "labtether-hub-server".to_owned(),
                edition: "2024".to_owned(),
                manifest_path: "/repo/rust/crates/hub-server/Cargo.toml".to_owned(),
                publish: Some(vec![]),
                dependencies: vec![dev_dep(
                    "labtether-mobile-ffi",
                    "/repo/rust/crates/mobile-ffi",
                )],
                targets: vec![],
            },
            PackageInfo {
                name: "labtether-ui-desktop".to_owned(),
                edition: "2024".to_owned(),
                manifest_path: "/repo/rust/crates/ui-desktop/Cargo.toml".to_owned(),
                publish: Some(vec![]),
                dependencies: vec![
                    dev_dep("labtether-hub-server", "/repo/rust/crates/hub-server"),
                    dep("gpui", None),
                ],
                targets: vec![],
            },
            PackageInfo {
                name: "labtether-desktop".to_owned(),
                edition: "2024".to_owned(),
                manifest_path: "/repo/rust/apps/labtether-desktop/Cargo.toml".to_owned(),
                publish: Some(vec![]),
                dependencies: vec![dep(
                    "labtether-ui-desktop",
                    Some("/repo/rust/crates/ui-desktop"),
                )],
                targets: vec![],
            },
            PackageInfo {
                name: "labtether-web".to_owned(),
                edition: "2024".to_owned(),
                manifest_path: "/repo/rust/apps/labtether-web/Cargo.toml".to_owned(),
                publish: Some(vec![]),
                dependencies: vec![dep(
                    "labtether-ui-desktop",
                    Some("/repo/rust/crates/ui-desktop"),
                )],
                targets: vec![],
            },
        ],
    });

    let mobile = graph.select_affected(&["rust/crates/mobile-ffi/src/lib.rs".to_owned()]);
    assert_eq!(
        mobile.headless_packages,
        vec!["labtether-hub-server", "labtether-mobile-ffi"]
    );
    assert!(mobile.gpui_packages.is_empty());
    assert!(mobile.run_postgres);
    assert!(mobile.run_mobile_bindings);
    assert!(mobile.run_macos);
    assert!(!mobile.run_windows);

    let server = graph.select_affected(&["rust/crates/hub-server/src/lib.rs".to_owned()]);
    assert_eq!(server.headless_packages, vec!["labtether-hub-server"]);
    assert_eq!(server.gpui_packages, vec!["labtether-ui-desktop"]);
    assert!(server.run_postgres);
    assert!(!server.run_mobile_bindings);
    assert!(!server.run_macos);
    assert!(!server.run_windows);
}

/// Risk: accidental `gpui` import in `ui-state`, IO deps in `protocol`, or proliferating
/// integration test binaries break build isolation and link speed. A dropped
/// `gpui_platform` feature ships a desktop app with no window or no text.
#[test]
fn invariants_catch_forbidden_dependencies_and_excess_test_binaries() {
    let graph = sample_graph();
    assert!(graph.verify_invariants().is_empty());

    let bad = WorkspaceGraph::from_metadata(CargoMetadata {
        workspace_root: "/repo/rust".to_owned(),
        packages: vec![
            PackageInfo {
                name: "labtether-protocol".to_owned(),
                edition: "2024".to_owned(),
                manifest_path: "/repo/rust/crates/protocol/Cargo.toml".to_owned(),
                publish: Some(vec![]),
                dependencies: vec![dep("tokio", None)],
                targets: vec![test_target("a"), test_target("b"), test_target("c")],
            },
            PackageInfo {
                name: "labtether-ui-state".to_owned(),
                edition: "2024".to_owned(),
                manifest_path: "/repo/rust/crates/ui-state/Cargo.toml".to_owned(),
                publish: Some(vec![]),
                dependencies: vec![dep("gpui", None), dep("gpui_platform", None)],
                targets: vec![],
            },
        ],
    });
    let errs = bad.verify_invariants();
    assert_eq!(errs.len(), 3 + DESKTOP_PLATFORM_FEATURES.len());
    assert!(errs.iter().any(|e| e.contains("integration test binaries")));
}
