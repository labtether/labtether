//! Automated readiness audit for the LabTether v3 Rust + GPUI cutover.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::gpui_version::parse_locked_versions;

const PQ_CONSUMERS: &[&str] = &[
    "crates/hub-server",
    "crates/client-core",
    "crates/agent/core",
    "crates/ui-desktop",
];
const OFFICIAL_PAGES: &[&str] = &[
    "Dashboard",
    "Devices",
    "Topology",
    "Services",
    "Containers",
    "Terminal",
    "Files",
    "Remote View",
    "Logs",
    "Alerts",
    "Actions",
    "Webhooks",
    "Schedules",
    "Groups",
    "Health",
    "Users",
    "Security",
    "Audit Log",
    "Settings",
];
const PG_TESTS: &[&str] = &[
    "pg_core.rs",
    "pg_domains.rs",
    "pg_suite/core_roundtrip.rs",
    "pg_suite/auth_roundtrip.rs",
    "pg_suite/secrets_roundtrip.rs",
    "pg_suite/groups_roundtrip.rs",
    "pg_suite/alerting_roundtrip.rs",
    "pg_suite/automation_roundtrip.rs",
    "pg_suite/telemetry_ops_roundtrip.rs",
];
const CONNECTORS: &[(&str, &str)] = &[
    ("crates/connectors/proxmox", "labtether-connector-proxmox"),
    ("crates/connectors/docker", "labtether-connector-docker"),
    ("crates/connectors/storage", "labtether-connector-storage"),
    (
        "crates/connectors/integrations",
        "labtether-connector-integrations",
    ),
];
const DEPLOY: &[&str] = &[
    "deploy/Dockerfile.hub",
    "deploy/Dockerfile.agent",
    "deploy/docker-compose.v3.yml",
];

/// Outcome of one cutover readiness verification check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditCheck {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

/// Aggregated result of running every v3 cutover readiness check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CutoverAuditReport {
    pub passed: bool,
    pub checks: Vec<AuditCheck>,
}

/// Runs all v3 cutover readiness checks against files on disk under `rust_root`.
pub fn run_cutover_audit(rust_root: &Path) -> Result<CutoverAuditReport, String> {
    if !rust_root.is_dir() {
        return Err(format!("rust root not found: {}", rust_root.display()));
    }
    let checks = vec![
        check_no_ring(rust_root),
        check_toml(
            rust_root,
            "forbid_unsafe_workspace",
            "Cargo.toml",
            "workspace.lints.rust",
            "unsafe_code",
            "forbid",
        ),
        check_toml(
            rust_root,
            "latest_stable_toolchain",
            "rust-toolchain.toml",
            "toolchain",
            "channel",
            "stable",
        ),
        check_pq_tls(rust_root),
        check_pages(rust_root),
        check_db(rust_root),
        check_connectors(rust_root),
        check_deploy(rust_root),
    ];
    let passed = checks.iter().all(|c| c.passed);
    Ok(CutoverAuditReport { passed, checks })
}

/// Renders a plain-text table summarizing pass/fail status for each audit check.
pub fn format_audit_report(report: &CutoverAuditReport) -> String {
    let w = report
        .checks
        .iter()
        .map(|c| c.name.len())
        .max()
        .unwrap_or(0)
        .max(5);
    let mut out = format!("{:<6}  {:<w$}  DETAIL", "STATUS", "CHECK");
    let mut ok = 0usize;
    for c in &report.checks {
        ok += usize::from(c.passed);
        out.push_str(&format!(
            "\n{:<6}  {:<w$}  {}",
            if c.passed { "PASS" } else { "FAIL" },
            c.name,
            c.detail
        ));
    }
    let s = if report.passed { "PASS" } else { "FAIL" };
    format!(
        "{out}\nResult: {s} ({ok}/{} checks passed)",
        report.checks.len()
    )
}

fn done(name: &str, ok: &str, bad: Vec<String>) -> AuditCheck {
    let detail = if bad.is_empty() {
        ok.into()
    } else {
        bad.join("; ")
    };
    AuditCheck {
        name: name.into(),
        passed: bad.is_empty(),
        detail,
    }
}

fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap_or_default()
}

fn exists(p: &Path) -> bool {
    fs::metadata(p).is_ok_and(|m| m.is_file() && m.len() > 0)
}

fn check_no_ring(root: &Path) -> AuditCheck {
    let p = root.join("Cargo.lock");
    if !exists(&p) {
        return done("no_ring_in_lockfile", "", vec!["missing Cargo.lock".into()]);
    }
    let text = read(&p);
    let hits = parse_locked_versions(&text)
        .remove("ring")
        .unwrap_or_default();
    if hits.is_empty() {
        return done(
            "no_ring_in_lockfile",
            "0 ring entries in Cargo.lock",
            vec![],
        );
    }
    match crate::release::verify_lockfile_no_ring(&text) {
        Ok(()) => done(
            "no_ring_in_lockfile",
            "0 active ring crates (only disabled rustls-webpki weak optional entry)",
            vec![],
        ),
        Err(_) => done(
            "no_ring_in_lockfile",
            "",
            vec![format!("ring {}", hits.join(", "))],
        ),
    }
}

fn check_toml(r: &Path, name: &str, rel: &str, sec: &str, key: &str, want: &str) -> AuditCheck {
    let p = r.join(rel);
    if !exists(&p) {
        return done(name, "", vec![format!("missing {rel}")]);
    }
    let text = read(&p);
    let got = section(&text, sec).into_iter().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        if k.trim() == key {
            v.trim().strip_prefix('"')?.split_once('"').map(|(s, _)| s)
        } else {
            None
        }
    });
    let bad = match got {
        Some(v) if v == want => vec![],
        Some(v) => vec![format!("found {key}=\"{v}\"")],
        None => vec![format!("missing {key}=\"{want}\" in [{sec}]")],
    };
    done(name, &format!("[{sec}] {key}=\"{want}\""), bad)
}

fn check_pq_tls(root: &Path) -> AuditCheck {
    let mut bad = Vec::new();
    let pq = strip_rs(&read(&root.join("crates/pq-crypto/src/tls.rs")));
    if ![
        "aws_lc_rs::kx_group::X25519MLKEM768",
        "kx_groups",
        "pq_strict_crypto_provider",
    ]
    .iter()
    .all(|s| pq.contains(s))
    {
        bad.push("pq-crypto missing strict X25519MLKEM768".into());
    }
    for c in PQ_CONSUMERS {
        let d = root.join(c);
        if !toml_deps(&read(&d.join("Cargo.toml"))).contains("labtether-pq-crypto") {
            bad.push(format!("{c} missing dep"));
        }
        if !uses_pq(&d.join("src")) {
            bad.push(format!("{c} missing usage"));
        }
    }
    done(
        "pq_tls_everywhere",
        "X25519MLKEM768 wired in all 5 crates",
        bad,
    )
}

fn check_pages(root: &Path) -> AuditCheck {
    let ui_state = root.join("crates/ui-state/src");
    let code = read(&ui_state.join("pages.rs")) + &read(&ui_state.join("lib.rs"));
    let code = strip_rs(&code);
    let body = code
        .split_once("pub enum Page")
        .and_then(|(_, r)| r.split_once('{'))
        .and_then(|(_, r)| r.split_once('}'))
        .map_or("", |(b, _)| b);
    let views = root.join("crates/ui-desktop/src/views");
    let mut bad = Vec::new();
    for &t in OFFICIAL_PAGES {
        let var = t.replace(' ', "");
        let view = format!("{}.rs", t.to_ascii_lowercase().replace(' ', "_"));
        let w = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if !body
            .match_indices(&var)
            .any(|(i, _)| !body[..i].ends_with(w) && !body[i + var.len()..].starts_with(w))
        {
            bad.push(format!("Page::{var}"));
        }
        let (lhs, rhs) = (format!("Page::{var}"), format!("\"{t}\""));
        if !code.lines().any(|l| {
            l.split_once("=>")
                .is_some_and(|(a, b)| a.trim() == lhs && b.trim().trim_end_matches(',') == rhs)
        }) {
            bad.push(format!("{var}=>{rhs}"));
        }
        if !exists(&views.join(&view)) {
            bad.push(format!("views/{view}"));
        }
    }
    done(
        "all_19_gpui_pages",
        "all 19 official pages and view files present",
        bad,
    )
}

fn check_db(root: &Path) -> AuditCheck {
    let files: Vec<String> = fs::read_dir(root.join("crates/hub-db/migrations"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| exists(&e.path()))
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    let mut bad: Vec<String> = (1..=8)
        .map(|v| format!("{v:04}_"))
        .filter(|p| {
            !files
                .iter()
                .any(|f| f.starts_with(p) && f.ends_with(".sql"))
        })
        .map(|p| format!("{p}*.sql"))
        .collect();
    let td = root.join("crates/hub-db/tests");
    bad.extend(
        PG_TESTS
            .iter()
            .copied()
            .filter(|t| !exists(&td.join(t)))
            .map(Into::into),
    );
    done(
        "postgres_migrations_and_tests",
        "migrations 0001-0008 and consolidated Postgres suites present",
        bad,
    )
}

fn check_connectors(root: &Path) -> AuditCheck {
    let mem = toml_array(&read(&root.join("Cargo.toml")), "workspace", "members");
    let deps = toml_deps(&read(&root.join("crates/hub-server/Cargo.toml")));
    let mut bad = Vec::new();
    for &(path, krate) in CONNECTORS {
        if !mem.contains(path) {
            bad.push(format!("{path} not in members"));
        }
        if !deps.contains(krate) {
            bad.push(format!("{krate} not in hub-server"));
        }
    }
    done(
        "connectors_wired",
        "all 4 connectors in workspace and hub-server",
        bad,
    )
}

fn check_deploy(root: &Path) -> AuditCheck {
    let bad = DEPLOY
        .iter()
        .copied()
        .filter(|r| !exists(&root.join(r)))
        .map(|r| format!("missing {r}"))
        .collect();
    done("production_deploy_assets", &DEPLOY.join(", "), bad)
}

fn strip_comment<'a>(line: &'a str, marker: &str) -> &'a str {
    let (mut q, mut esc) = (false, false);
    for (i, ch) in line.char_indices() {
        if esc {
            esc = false;
        } else if ch == '\\' && q {
            esc = true;
        } else if ch == '"' {
            q = !q;
        } else if !q && line[i..].starts_with(marker) {
            return &line[..i];
        }
    }
    line
}

fn section<'a>(text: &'a str, target: &str) -> Vec<&'a str> {
    let hdr = format!("[{target}]");
    lines_under(text, |l| l == hdr)
}

/// The lines below every header that `wanted` accepts.
fn lines_under(text: &str, wanted: impl Fn(&str) -> bool) -> Vec<&str> {
    let mut on = false;
    text.lines()
        .map(|l| strip_comment(l, "#").trim())
        .filter(|l| {
            if l.starts_with('[') && l.ends_with(']') {
                on = wanted(l);
                false
            } else {
                on && !l.is_empty()
            }
        })
        .collect()
}

/// What a crate depends on, on every platform or on some (`[target.'...'.dependencies]`).
fn toml_deps(text: &str) -> BTreeSet<String> {
    let dependencies = |l: &str| {
        l == "[dependencies]" || (l.starts_with("[target.") && l.ends_with(".dependencies]"))
    };
    lines_under(text, dependencies)
        .into_iter()
        .filter_map(|l| Some(l.split_once('=')?.0.trim().split('.').next()?.trim().into()))
        .collect()
}

fn toml_array(text: &str, sec: &str, key: &str) -> BTreeSet<String> {
    let lines = section(text, sec);
    let Some(idx) = lines
        .iter()
        .position(|l| l.split_once('=').is_some_and(|(k, _)| k.trim() == key))
    else {
        return BTreeSet::new();
    };
    let joined = lines[idx..].join(" ");
    let Some(body) = joined
        .split_once('[')
        .and_then(|(_, r)| r.split_once(']'))
        .map(|(b, _)| b)
    else {
        return BTreeSet::new();
    };
    body.split('"').skip(1).step_by(2).map(Into::into).collect()
}

fn strip_rs(text: &str) -> String {
    text.lines()
        .take_while(|l| !l.trim().starts_with("#[cfg(test)]"))
        .map(|l| strip_comment(l, "//").trim_end())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn uses_pq(dir: &Path) -> bool {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .any(|e| {
            let p = e.path();
            if p.is_dir() {
                return p.file_name().is_none_or(|n| n != "tests") && uses_pq(&p);
            }
            p.extension().is_some_and(|x| x == "rs")
                && p.file_name().is_none_or(|n| n != "tests.rs")
                && strip_rs(&read(&p)).contains("labtether_pq_crypto::")
        })
}

#[cfg(test)]
mod tests;
