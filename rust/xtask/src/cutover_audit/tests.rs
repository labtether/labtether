//! Unit tests for `cutover_audit`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;

static SEQ: AtomicU64 = AtomicU64::new(0);
struct Tmp(PathBuf);
impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn put(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

fn fixture(tag: &str) -> Tmp {
    let pid = std::process::id();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("lt-audit-{tag}-{pid}-{seq}"));
    let _ = fs::remove_dir_all(&dir);
    let w = |p: &str, s: &str| put(&dir, p, s);
    let (mut mem, mut cdep) = (String::new(), String::new());
    for &(p, n) in CONNECTORS {
        mem.push_str(&format!("\"{p}\","));
        cdep.push_str(&format!("{n}.workspace=true\n"));
    }
    let (mut vars, mut arms) = (String::new(), String::new());
    for &t in OFFICIAL_PAGES {
        let v = t.replace(' ', "");
        let f = t.to_ascii_lowercase().replace(' ', "_");
        vars.push_str(&format!("{v},\n"));
        arms.push_str(&format!("Page::{v}=>\"{t}\",\n"));
        w(&format!("crates/ui-desktop/src/views/{f}.rs"), "fn v(){}");
    }
    let ct =
        format!("[workspace]\nmembers=[{mem}]\n[workspace.lints.rust]\nunsafe_code=\"forbid\"");
    let ui = format!("pub enum Page{{\n{vars}}}\nmatch p{{\n{arms}}}");
    let lk = "# name=\"ring\"\n[[package]]\nname=\"aws-lc-rs\"\nversion=\"1.20.0\"";
    let tls =
        "fn pq_strict_crypto_provider(){kx_groups=vec![aws_lc_rs::kx_group::X25519MLKEM768];}";
    w("Cargo.toml", &ct);
    w("Cargo.lock", lk);
    w("rust-toolchain.toml", "[toolchain]\nchannel=\"stable\"");
    w("crates/pq-crypto/src/tls.rs", tls);
    w("crates/ui-state/src/lib.rs", &ui);
    for c in PQ_CONSUMERS {
        let ex = if *c == "crates/hub-server" { &cdep } else { "" };
        let m = format!("[dependencies]\nlabtether-pq-crypto.workspace=true\n{ex}");
        w(&format!("{c}/Cargo.toml"), &m);
        w(&format!("{c}/src/lib.rs"), "use labtether_pq_crypto::x;");
    }
    for v in 1..=8 {
        w(
            &format!("crates/hub-db/migrations/{v:04}_m.sql"),
            "SELECT 1;",
        );
    }
    for t in PG_TESTS {
        w(&format!("crates/hub-db/tests/{t}"), "fn ok(){}");
    }
    for a in DEPLOY {
        w(a, "FROM scratch");
    }
    Tmp(dir)
}

/// Risk: a broken auditor rejects a compliant workspace or misfires on comments.
#[test]
fn valid_fixture_passes() {
    let f = fixture("ok");
    let r = run_cutover_audit(&f.0).unwrap();
    let text = format_audit_report(&r);
    assert!(r.passed && r.checks.len() == 8);
    assert!(text.contains("Result: PASS (8/8 checks passed)"));
}

/// Risk: policy drift, missing PQ wiring, dropped pages, DB gaps, unwired connectors,
/// or missing deploy files pass cutover verification.
#[test]
fn detects_failures_on_synthetic_fixtures() {
    let (f, f2) = (fixture("drift"), fixture("miss"));
    let w = |r: &Path, p, s| put(r, p, s);
    let bt = "[workspace]\nmembers=[]\n[workspace.lints.rust]\n# unsafe_code=\"forbid\"\nunsafe_code=\"allow\"";
    w(
        &f.0,
        "Cargo.lock",
        "[[package]]\nname=\"ring\"\nversion=\"0.17.14\"",
    );
    w(&f.0, "Cargo.toml", bt);
    w(
        &f.0,
        "rust-toolchain.toml",
        "[toolchain]\nchannel=\"nightly\"",
    );
    let r = run_cutover_audit(&f.0).unwrap();
    let fail = |n: &str| !r.checks.iter().find(|c| c.name == n).unwrap().passed;
    assert!(fail("no_ring_in_lockfile") && fail("forbid_unsafe_workspace"));
    assert!(fail("latest_stable_toolchain") && fail("connectors_wired"));
    assert!(format_audit_report(&r).contains("0.17.14"));

    let pq = "// labtether_pq_crypto::x\n#[cfg(test)]\nuse labtether_pq_crypto::y;";
    let hs = "[dependencies]\nlabtether-pq-crypto.workspace=true";
    w(&f2.0, "crates/ui-desktop/src/lib.rs", pq);
    w(&f2.0, "crates/hub-server/Cargo.toml", hs);
    let gone = [
        "crates/ui-desktop/src/views/remote_view.rs",
        "crates/hub-db/migrations/0008_m.sql",
        "crates/hub-db/tests/pg_suite/auth_roundtrip.rs",
        "deploy/docker-compose.v3.yml",
    ];
    for rel in gone {
        fs::remove_file(f2.0.join(rel)).unwrap();
    }
    let r2 = run_cutover_audit(&f2.0).unwrap();
    let d = |n| &r2.checks.iter().find(|x| x.name == n).unwrap().detail;
    assert!(!r2.passed && d("pq_tls_everywhere").contains("ui-desktop"));
    assert!(d("all_19_gpui_pages").contains("remote_view.rs"));
    assert!(d("postgres_migrations_and_tests").contains("0008_*.sql"));
    assert!(d("postgres_migrations_and_tests").contains("pg_suite/auth_roundtrip.rs"));
    assert!(d("connectors_wired").contains("labtether-connector-storage"));
    assert!(d("production_deploy_assets").contains("docker-compose.v3.yml"));
}
