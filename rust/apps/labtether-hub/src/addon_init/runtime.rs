//! Child process privilege drop, local PostgreSQL startup, and SIGTERM supervision
//! for `labtether-hub-rs addon-init`.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use super::{AddonInitConfig, DEFAULT_LOCAL_PG_USER, PreparedAddonEnv, prepare_addon_environment};

/// Configures child process privilege drop (`uid`/`gid`) in safe Rust via `CommandExt`.
pub fn apply_privilege_drop(cmd: &mut Command, uid: u32, gid: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if is_running_as_root() {
            cmd.uid(uid).gid(gid);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (cmd, uid, gid);
    }
}

/// Runs the Home Assistant add-on supervisor until `SIGTERM`/`SIGINT` or child exit.
pub async fn run_addon_init(cfg: &AddonInitConfig) -> Result<(), String> {
    let prepared = prepare_addon_environment(cfg)?;
    if cfg.dry_run {
        println!(
            "addon-init dry-run ok: data_dir={} local_postgres={} uid={} gid={}",
            cfg.data_dir.display(),
            prepared.use_local_postgres,
            cfg.uid,
            cfg.gid
        );
        return Ok(());
    }

    let mut pg_child: Option<Child> = None;
    if prepared.use_local_postgres {
        ensure_local_postgres_initialized(cfg, &prepared)?;
        pg_child = Some(spawn_local_postgres(cfg, &prepared)?);
        wait_for_local_postgres(&cfg.postgres_bin_dir, Duration::from_secs(30)).await?;
    }

    let hub_exe = match &cfg.hub_bin {
        Some(path) => path.clone(),
        None => std::env::current_exe().map_err(|e| format!("resolve hub binary path: {e}"))?,
    };
    let mut hub_cmd = Command::new(&hub_exe);
    hub_cmd.envs(&prepared.env_vars);
    apply_privilege_drop(&mut hub_cmd, cfg.uid, cfg.gid);
    let mut hub_child = hub_cmd
        .spawn()
        .map_err(|e| format!("spawn labtether-hub '{}': {e}", hub_exe.display()))?;

    supervise_children(&mut hub_child, pg_child.as_mut()).await
}

async fn supervise_children(
    hub_child: &mut Child,
    mut pg_child: Option<&mut Child>,
) -> Result<(), String> {
    let mut sigterm = install_sigterm();
    loop {
        if let Some(status) = hub_child
            .try_wait()
            .map_err(|e| format!("poll hub child: {e}"))?
        {
            if let Some(pg) = pg_child.as_deref_mut() {
                terminate_child(pg);
            }
            return if status.success() {
                Ok(())
            } else {
                Err(format!("hub child exited with status {status}"))
            };
        }

        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                terminate_child(hub_child);
                if let Some(pg) = pg_child.as_deref_mut() {
                    terminate_child(pg);
                }
                return Ok(());
            }
            _ = wait_sigterm(&mut sigterm) => {
                terminate_child(hub_child);
                if let Some(pg) = pg_child.as_deref_mut() {
                    terminate_child(pg);
                }
                return Ok(());
            }
            _ = tokio::time::sleep(Duration::from_millis(200)) => {}
        }
    }
}

fn ensure_local_postgres_initialized(
    cfg: &AddonInitConfig,
    prepared: &PreparedAddonEnv,
) -> Result<(), String> {
    if prepared.pgdata_dir.join("PG_VERSION").exists() {
        return Ok(());
    }
    let initdb = cfg.postgres_bin_dir.join("initdb");
    let mut cmd = Command::new(&initdb);
    cmd.args([
        "-D",
        &prepared.pgdata_dir.to_string_lossy(),
        "-U",
        DEFAULT_LOCAL_PG_USER,
        "--encoding=UTF8",
        "--auth=scram-sha-256",
    ]);
    apply_privilege_drop(&mut cmd, cfg.uid, cfg.gid);
    let status = cmd
        .status()
        .map_err(|e| format!("run initdb '{}': {e}", initdb.display()))?;
    if !status.success() {
        return Err(format!("initdb failed with status {status}"));
    }
    Ok(())
}

fn spawn_local_postgres(
    cfg: &AddonInitConfig,
    prepared: &PreparedAddonEnv,
) -> Result<Child, String> {
    let postgres = cfg.postgres_bin_dir.join("postgres");
    let mut cmd = Command::new(&postgres);
    cmd.args([
        "-D",
        &prepared.pgdata_dir.to_string_lossy(),
        "-h",
        "127.0.0.1",
        "-p",
        "5432",
        "-k",
        &prepared.run_dir.to_string_lossy(),
    ]);
    apply_privilege_drop(&mut cmd, cfg.uid, cfg.gid);
    cmd.spawn()
        .map_err(|e| format!("spawn postgres '{}': {e}", postgres.display()))
}

async fn wait_for_local_postgres(pg_bin_dir: &Path, timeout: Duration) -> Result<(), String> {
    let pg_isready = pg_bin_dir.join("pg_isready");
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        let ready = Command::new(&pg_isready)
            .args(["-h", "127.0.0.1", "-p", "5432", "-U", DEFAULT_LOCAL_PG_USER])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ready {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    Err("local postgres did not become ready in time".to_owned())
}

fn terminate_child(child: &mut Child) {
    #[cfg(unix)]
    {
        let pid = child.id().to_string();
        let _ = Command::new("kill")
            .args(["-TERM", &pid])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    for _ in 0..50 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
fn install_sigterm() -> Option<tokio::signal::unix::Signal> {
    use tokio::signal::unix::{SignalKind, signal};
    signal(SignalKind::terminate()).ok()
}

#[cfg(not(unix))]
fn install_sigterm() -> Option<()> {
    None
}

#[cfg(unix)]
async fn wait_sigterm(sig: &mut Option<tokio::signal::unix::Signal>) {
    match sig {
        Some(stream) => {
            let _ = stream.recv().await;
        }
        None => std::future::pending::<()>().await,
    }
}

#[cfg(not(unix))]
async fn wait_sigterm(_sig: &mut Option<()>) {
    std::future::pending::<()>().await
}

#[cfg(unix)]
fn is_running_as_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Uid:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<u32>().ok())
        })
        .is_some_and(|euid| euid == 0)
}
