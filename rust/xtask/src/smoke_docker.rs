//! Live Docker container smoke verification (`cargo xtask smoke-docker --image <ref>`).
//!
//! Verifies non-root UID, `no-new-privileges`, absence of `curl`/`gosu`/`tini`,
//! PostgreSQL `migrate`/`backup`/`restore`, strict PQ TLS 1.3 `healthcheck`, and
//! clean `SIGTERM` exit code `0` against an ephemeral container stack.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const POSTGRES_IMAGE: &str = "postgres:19-alpine";
const PG_USER: &str = "labtether";
const PG_PASS: &str = "smoke_test_pw";
const PG_DB: &str = "labtether_smoke";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmokeDockerOptions {
    pub image: String,
    pub dry_run: bool,
}

pub fn parse_args(args: &[String]) -> Result<SmokeDockerOptions, String> {
    let mut image: Option<String> = None;
    let mut dry_run = false;
    let mut idx = 0;
    while idx < args.len() {
        let arg = args[idx].as_str();
        if arg == "--image" {
            idx += 1;
            image = Some(
                args.get(idx)
                    .ok_or_else(|| "missing value for --image".to_owned())?
                    .trim()
                    .to_owned(),
            );
        } else if let Some(val) = arg.strip_prefix("--image=") {
            image = Some(val.trim().to_owned());
        } else if arg == "--dry-run" {
            dry_run = true;
        } else {
            return Err(format!("unknown flag for smoke-docker: {arg}"));
        }
        idx += 1;
    }
    let image = image.filter(|s| !s.is_empty()).ok_or_else(|| {
        "usage: cargo xtask smoke-docker --image <image_ref> [--dry-run]".to_owned()
    })?;
    Ok(SmokeDockerOptions { image, dry_run })
}

pub fn validate_non_root_user(user_spec: &str) -> Result<(), String> {
    let trimmed = user_spec.trim();
    if trimmed.is_empty() || trimmed == "0" || trimmed == "0:0" || trimmed.starts_with("root") {
        return Err(format!(
            "image Config.User must be non-root, got '{trimmed}'"
        ));
    }
    Ok(())
}

pub fn validate_healthcheck_stdout(stdout: &str) -> Result<(), String> {
    let trimmed = stdout.trim();
    if !trimmed.starts_with("ok ") || !trimmed.contains("strict_pq=true") {
        return Err(format!(
            "expected strict PQ healthcheck output ('ok ... strict_pq=true'), got '{trimmed}'"
        ));
    }
    Ok(())
}

struct SmokeResources {
    network: String,
    pg_container: String,
    hub_container: String,
    temp_dir: PathBuf,
}

impl Drop for SmokeResources {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.hub_container, &self.pg_container])
            .output();
        let _ = Command::new("docker")
            .args(["network", "rm", &self.network])
            .output();
        let _ = fs::remove_dir_all(&self.temp_dir);
    }
}

pub fn cmd_smoke_docker(args: &[String]) -> Result<(), String> {
    let opts = parse_args(args)?;
    if opts.dry_run {
        println!("[dry-run] smoke-docker image={}", opts.image);
        return Ok(());
    }

    let user = docker_stdout(&[
        "image",
        "inspect",
        "--format",
        "{{.Config.User}}",
        &opts.image,
    ])?;
    validate_non_root_user(&user)?;
    println!("PASS  non-root image user: {}", user.trim());

    verify_no_forbidden_binaries(&opts.image)?;
    println!("PASS  non-root runtime uid and zero curl/gosu/tini binaries");

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let suffix = format!("{}-{stamp}", std::process::id());
    let temp_dir = std::env::temp_dir().join(format!("lt-smoke-docker-{suffix}"));
    let certs_dir = temp_dir.join("certs");
    let backups_dir = temp_dir.join("backups");
    fs::create_dir_all(&certs_dir).map_err(|e| format!("create certs dir: {e}"))?;
    fs::create_dir_all(&backups_dir).map_err(|e| format!("create backups dir: {e}"))?;
    set_dir_mode(&certs_dir, 0o755)?;
    set_dir_mode(&backups_dir, 0o777)?;

    let res = SmokeResources {
        network: format!("lt-smoke-net-{suffix}"),
        pg_container: format!("lt-smoke-pg-{suffix}"),
        hub_container: format!("lt-smoke-hub-{suffix}"),
        temp_dir,
    };

    generate_self_signed_tls(&certs_dir)?;
    docker_ok(&["network", "create", &res.network])?;
    start_postgres(&res)?;

    let db_url = format!(
        "postgres://{PG_USER}:{PG_PASS}@{}:5432/{PG_DB}",
        res.pg_container
    );
    run_db_lifecycle_checks(&opts.image, &res, &db_url, &backups_dir)?;
    println!("PASS  migrate, backup, and restore succeeded");

    start_hub_and_verify_pq_healthcheck(&opts.image, &res, &db_url, &certs_dir)?;
    println!("PASS  strict PQ TLS 1.3 healthcheck succeeded");

    docker_ok(&["stop", "-t", "10", &res.hub_container])?;
    let exit_code = docker_stdout(&[
        "inspect",
        "--format",
        "{{.State.ExitCode}}",
        &res.hub_container,
    ])?;
    if exit_code.trim() != "0" {
        return Err(format!(
            "hub container did not exit 0 on SIGTERM (exit code: {})",
            exit_code.trim()
        ));
    }
    println!("PASS  clean SIGTERM shutdown (exit 0)");
    Ok(())
}

fn verify_no_forbidden_binaries(image: &str) -> Result<(), String> {
    let out = docker_stdout(&[
        "run",
        "--rm",
        "--security-opt",
        "no-new-privileges:true",
        "--cap-drop",
        "ALL",
        "--read-only",
        "--entrypoint",
        "/bin/sh",
        image,
        "-ec",
        "uid=$(id -u); test \"$uid\" -ne 0; for bin in curl gosu tini; do if command -v \"$bin\" >/dev/null 2>&1; then echo \"forbidden:$bin\"; exit 1; fi; done; echo \"uid=$uid\"",
    ])?;
    if !out.contains("uid=") {
        return Err(format!("unexpected uid check output: {out}"));
    }
    Ok(())
}

fn generate_self_signed_tls(certs_dir: &Path) -> Result<(), String> {
    let ca_key = certs_dir.join("ca.key");
    let ca_cert = certs_dir.join("ca.pem");
    let leaf_key = certs_dir.join("hub.key");
    let leaf_csr = certs_dir.join("hub.csr");
    let leaf_cert = certs_dir.join("hub.crt");
    let ext_file = certs_dir.join("leaf.ext");

    run_openssl(&[
        "req",
        "-x509",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-nodes",
        "-days",
        "1",
        "-subj",
        "/CN=labtether-smoke-ca",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign,cRLSign",
        "-keyout",
        &ca_key.to_string_lossy(),
        "-out",
        &ca_cert.to_string_lossy(),
    ])?;

    run_openssl(&[
        "req",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-nodes",
        "-subj",
        "/CN=hub01.example.test",
        "-keyout",
        &leaf_key.to_string_lossy(),
        "-out",
        &leaf_csr.to_string_lossy(),
    ])?;

    fs::write(
        &ext_file,
        "basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:hub01.example.test\n",
    )
    .map_err(|e| format!("write leaf ext: {e}"))?;

    run_openssl(&[
        "x509",
        "-req",
        "-in",
        &leaf_csr.to_string_lossy(),
        "-CA",
        &ca_cert.to_string_lossy(),
        "-CAkey",
        &ca_key.to_string_lossy(),
        "-CAcreateserial",
        "-days",
        "1",
        "-extfile",
        &ext_file.to_string_lossy(),
        "-out",
        &leaf_cert.to_string_lossy(),
    ])?;

    for file in [&ca_cert, &leaf_cert, &leaf_key] {
        set_file_world_read(file)?;
    }
    Ok(())
}

fn run_openssl(args: &[&str]) -> Result<(), String> {
    let out = Command::new("openssl")
        .args(args)
        .output()
        .map_err(|e| format!("run openssl: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "openssl {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn start_postgres(res: &SmokeResources) -> Result<(), String> {
    docker_ok(&[
        "run",
        "-d",
        "--name",
        &res.pg_container,
        "--network",
        &res.network,
        "--tmpfs",
        "/var/lib/postgresql",
        "-e",
        &format!("POSTGRES_USER={PG_USER}"),
        "-e",
        &format!("POSTGRES_PASSWORD={PG_PASS}"),
        "-e",
        &format!("POSTGRES_DB={PG_DB}"),
        POSTGRES_IMAGE,
    ])?;

    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let ready = Command::new("docker")
            .args([
                "exec",
                &res.pg_container,
                "pg_isready",
                "-h",
                "127.0.0.1",
                "-U",
                PG_USER,
                "-d",
                PG_DB,
            ])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ready {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(500));
    }
    Err("postgres smoke container did not become ready within 30s".to_owned())
}

fn run_db_lifecycle_checks(
    image: &str,
    res: &SmokeResources,
    db_url: &str,
    backups_dir: &Path,
) -> Result<(), String> {
    let backup_mount = format!("{}:/var/lib/labtether/backups", backups_dir.display());
    let db_env = format!("DATABASE_URL={db_url}");
    for sub_args in [
        vec!["migrate"],
        vec![
            "backup",
            "--output",
            "/var/lib/labtether/backups/smoke.json",
        ],
        vec![
            "restore",
            "--input",
            "/var/lib/labtether/backups/smoke.json",
        ],
    ] {
        let mut args = vec![
            "run",
            "--rm",
            "--network",
            &res.network,
            "--security-opt",
            "no-new-privileges:true",
            "--cap-drop",
            "ALL",
            "--read-only",
            "--tmpfs",
            "/tmp",
            "-v",
            &backup_mount,
            "-e",
            &db_env,
            image,
        ];
        args.extend(sub_args);
        docker_ok(&args)?;
    }
    Ok(())
}

fn start_hub_and_verify_pq_healthcheck(
    image: &str,
    res: &SmokeResources,
    db_url: &str,
    certs_dir: &Path,
) -> Result<(), String> {
    let cert_mount = format!("{}:/etc/labtether/certs:ro", certs_dir.display());
    docker_ok(&[
        "run",
        "-d",
        "--name",
        &res.hub_container,
        "--network",
        &res.network,
        "--security-opt",
        "no-new-privileges:true",
        "--cap-drop",
        "ALL",
        "--read-only",
        "--tmpfs",
        "/tmp",
        "-v",
        &cert_mount,
        "-e",
        &format!("DATABASE_URL={db_url}"),
        "-e",
        "LABTETHER_API_TOKEN=smoke-api-token",
        "-e",
        "LABTETHER_AGENT_TOKEN=smoke-agent-token",
        "-e",
        "LABTETHER_TLS_CERT=/etc/labtether/certs/hub.crt",
        "-e",
        "LABTETHER_TLS_KEY=/etc/labtether/certs/hub.key",
        "-e",
        "LABTETHER_HEALTHCHECK_CA=/etc/labtether/certs/ca.pem",
        "-e",
        "LABTETHER_TLS_STRICT_PQ=true",
        image,
    ])?;

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut last_err = String::new();
    while Instant::now() < deadline {
        match docker_stdout(&[
            "exec",
            &res.hub_container,
            "/usr/local/bin/labtether-hub-rs",
            "healthcheck",
            "--timeout-secs",
            "4",
        ]) {
            Ok(out) => {
                validate_healthcheck_stdout(&out)?;
                return Ok(());
            }
            Err(err) => {
                last_err = err;
                thread::sleep(Duration::from_millis(400));
            }
        }
    }
    let logs = docker_stdout(&["logs", &res.hub_container]).unwrap_or_default();
    Err(format!(
        "hub PQ healthcheck failed within 20s: {last_err}\nhub logs:\n{}",
        logs.trim()
    ))
}

fn docker_ok(args: &[&str]) -> Result<(), String> {
    let _ = docker_stdout(args)?;
    Ok(())
}

fn docker_stdout(args: &[&str]) -> Result<String, String> {
    let out = Command::new("docker")
        .args(args)
        .output()
        .map_err(|e| format!("spawn docker {}: {e}", args.join(" ")))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "docker {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

#[cfg(unix)]
fn set_dir_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|e| format!("chmod {}: {e}", path.display()))
}

#[cfg(not(unix))]
fn set_dir_mode(_path: &Path, _mode: u32) -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
fn set_file_world_read(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o644))
        .map_err(|e| format!("chmod {}: {e}", path.display()))
}

#[cfg(not(unix))]
fn set_file_world_read(_path: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        SmokeDockerOptions, parse_args, validate_healthcheck_stdout, validate_non_root_user,
    };

    /// Risk: accepting root users, non-PQ healthcheck output, or missing `--image` flags
    /// would let insecure Docker images pass container smoke verification.
    #[test]
    fn validates_args_non_root_user_and_pq_healthcheck_output() {
        let parsed = parse_args(&[
            "--image".into(),
            "labtether-hub-rs:test".into(),
            "--dry-run".into(),
        ])
        .expect("parse smoke-docker args");
        assert_eq!(
            parsed,
            SmokeDockerOptions {
                image: "labtether-hub-rs:test".into(),
                dry_run: true,
            }
        );
        assert!(parse_args(&[]).is_err());

        assert!(validate_non_root_user("65532:65532").is_ok());
        assert!(validate_non_root_user("").is_err());
        assert!(validate_non_root_user("0:0").is_err());
        assert!(validate_non_root_user("root").is_err());

        assert!(
            validate_healthcheck_stdout("ok version=0.1.0 latency_ms=2 strict_pq=true").is_ok()
        );
        assert!(
            validate_healthcheck_stdout("ok version=0.1.0 latency_ms=2 strict_pq=false").is_err()
        );
    }
}
