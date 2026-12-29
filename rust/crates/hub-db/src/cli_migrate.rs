//! CLI parsing and execution for Hub database migrate, backup, and restore subcommands.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::backup::HubSnapshot;
use crate::db_pool::PersistentStore;
use crate::store::{StoreError, unix_now};

/// Database administration subcommand accepted by `labtether-hub-rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbCliCommand {
    Migrate,
    Backup { output_path: PathBuf },
    Restore { input_path: PathBuf },
}

/// Parses a database CLI subcommand from process arguments (excluding argv[0]).
///
/// Returns `Ok(None)` when `args` is empty or does not start with `migrate`,
/// `backup`, or `restore`, allowing `labtether-hub-rs` to fall through to server mode.
pub fn parse_db_cli_command(args: &[String]) -> Result<Option<DbCliCommand>, String> {
    let Some((first, rest)) = args.split_first() else {
        return Ok(None);
    };
    match first.as_str() {
        "migrate" => {
            if let Some(extra) = rest.first() {
                return Err(format!("unexpected argument '{extra}' for migrate"));
            }
            Ok(Some(DbCliCommand::Migrate))
        }
        "backup" => {
            let output_path = parse_single_path_arg("backup", "--output", "-o", rest)?;
            Ok(Some(DbCliCommand::Backup { output_path }))
        }
        "restore" => {
            let input_path = parse_single_path_arg("restore", "--input", "-i", rest)?;
            Ok(Some(DbCliCommand::Restore { input_path }))
        }
        _ => Ok(None),
    }
}

/// Connects to SQLite or PostgreSQL, applies migrations, and runs a database subcommand.
pub async fn run_db_cli_command(
    database_url: &str,
    cmd: DbCliCommand,
) -> Result<String, StoreError> {
    if database_url.trim().is_empty() {
        return Err(StoreError::Database(sqlx::Error::Configuration(
            "DATABASE_URL must not be empty".into(),
        )));
    }
    let store = PersistentStore::connect_and_migrate(database_url)
        .await?
        .into_hub_store();
    match cmd {
        DbCliCommand::Migrate => Ok("migrations applied".to_owned()),
        DbCliCommand::Backup { output_path } => {
            let snapshot = store.export_snapshot().await?;
            let asset_count = snapshot.assets.len();
            let alert_count = snapshot.alerts.len();
            let table_count = snapshot.tables.len();
            let bytes = snapshot.to_json_vec()?;
            write_snapshot_file(&output_path, &bytes)?;
            Ok(format!(
                "backup written to {} ({asset_count} assets, {alert_count} alerts, {table_count} tables)",
                output_path.display()
            ))
        }
        DbCliCommand::Restore { input_path } => {
            let bytes = read_snapshot_file(&input_path)?;
            let snapshot = HubSnapshot::from_json_slice(&bytes)?;
            let asset_count = snapshot.assets.len();
            let alert_count = snapshot.alerts.len();
            let table_count = snapshot.tables.len();
            store.restore_snapshot(snapshot).await?;
            Ok(format!(
                "restored snapshot from {} ({asset_count} assets, {alert_count} alerts, {table_count} tables)",
                input_path.display()
            ))
        }
    }
}

fn parse_single_path_arg(
    subcommand: &str,
    long_flag: &str,
    short_flag: &str,
    args: &[String],
) -> Result<PathBuf, String> {
    let long_eq = format!("{long_flag}=");
    let mut selected: Option<PathBuf> = None;
    let mut idx = 0;

    while idx < args.len() {
        let arg = &args[idx];
        let raw_path = if arg == long_flag || arg == short_flag {
            idx += 1;
            let Some(value) = args.get(idx) else {
                return Err(format!("missing path after {arg} for {subcommand}"));
            };
            if value.trim().is_empty() || value.starts_with('-') {
                return Err(format!("missing path after {arg} for {subcommand}"));
            }
            value.as_str()
        } else if let Some(value) = arg.strip_prefix(&long_eq) {
            if value.trim().is_empty() {
                return Err(format!("missing path for {long_flag} in {subcommand}"));
            }
            value
        } else {
            return Err(format!(
                "unknown argument '{arg}' for {subcommand} (expected {long_flag} <path>)"
            ));
        };

        if selected.is_some() {
            return Err(format!("duplicate {long_flag} flag for {subcommand}"));
        }
        selected = Some(PathBuf::from(raw_path));
        idx += 1;
    }

    selected.ok_or_else(|| format!("missing required {long_flag} <path> for {subcommand}"))
}

fn write_snapshot_file(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let Some(file_name) = path.file_name() else {
        return Err(StoreError::InvalidSnapshot(format!(
            "backup path '{}' must name a file",
            path.display()
        )));
    };
    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    if parent != Path::new(".") {
        fs::create_dir_all(parent).map_err(|err| {
            StoreError::InvalidSnapshot(format!(
                "failed to create backup directory '{}': {err}",
                parent.display()
            ))
        })?;
    }

    let (temp_path, mut file) = create_temp_snapshot_file(parent, file_name, path)?;
    let write_result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(StoreError::InvalidSnapshot(format!(
            "failed to write snapshot '{}': {err}",
            path.display()
        )));
    }
    if let Err(err) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(StoreError::InvalidSnapshot(format!(
            "failed to finalize snapshot '{}': {err}",
            path.display()
        )));
    }
    Ok(())
}

fn create_temp_snapshot_file(
    parent: &Path,
    file_name: &std::ffi::OsStr,
    target_path: &Path,
) -> Result<(PathBuf, fs::File), StoreError> {
    let pid = std::process::id();
    let now = unix_now();
    let base = file_name.to_string_lossy();
    for attempt in 0_u32..100 {
        let temp_path = parent.join(format!(".{base}.tmp-{pid}-{now}-{attempt}"));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&temp_path) {
            Ok(file) => return Ok((temp_path, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(StoreError::InvalidSnapshot(format!(
                    "failed to create snapshot '{}': {err}",
                    target_path.display()
                )));
            }
        }
    }
    Err(StoreError::InvalidSnapshot(format!(
        "failed to allocate temporary file for snapshot '{}'",
        target_path.display()
    )))
}

fn read_snapshot_file(path: &Path) -> Result<Vec<u8>, StoreError> {
    fs::read(path).map_err(|err| {
        StoreError::InvalidSnapshot(format!(
            "failed to read snapshot '{}': {err}",
            path.display()
        ))
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::backup::HubSnapshot;
    use crate::store::{StoreError, StoredAsset};

    use super::{DbCliCommand, parse_db_cli_command, read_snapshot_file, write_snapshot_file};

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// Risk: misclassifying server flags or empty arguments as DB subcommands prevents
    /// `labtether-hub-rs` from starting in HTTP/TLS server mode.
    #[test]
    fn returns_none_for_empty_or_server_args() {
        assert_eq!(parse_db_cli_command(&[]), Ok(None));
        assert_eq!(parse_db_cli_command(&args(&["serve"])), Ok(None));
        assert_eq!(
            parse_db_cli_command(&args(&["--listen", "127.0.0.1:8080"])),
            Ok(None)
        );
    }

    /// Risk: broken flag parsing for `migrate`, `backup`, or `restore` blocks automated
    /// schema upgrades and disaster recovery runs.
    #[test]
    fn parses_migrate_backup_and_restore_commands() {
        assert_eq!(
            parse_db_cli_command(&args(&["migrate"])),
            Ok(Some(DbCliCommand::Migrate))
        );

        let expected_path = PathBuf::from("/var/lib/labtether/backups/snap.json");
        for backup_args in [
            args(&["backup", "--output", "/var/lib/labtether/backups/snap.json"]),
            args(&["backup", "-o", "/var/lib/labtether/backups/snap.json"]),
            args(&["backup", "--output=/var/lib/labtether/backups/snap.json"]),
        ] {
            assert_eq!(
                parse_db_cli_command(&backup_args),
                Ok(Some(DbCliCommand::Backup {
                    output_path: expected_path.clone(),
                }))
            );
        }

        for restore_args in [
            args(&["restore", "--input", "/var/lib/labtether/backups/snap.json"]),
            args(&["restore", "-i", "/var/lib/labtether/backups/snap.json"]),
            args(&["restore", "--input=/var/lib/labtether/backups/snap.json"]),
        ] {
            assert_eq!(
                parse_db_cli_command(&restore_args),
                Ok(Some(DbCliCommand::Restore {
                    input_path: expected_path.clone(),
                }))
            );
        }
    }

    /// Risk: accepting missing paths, duplicate flags, or unknown flags silently targets
    /// the wrong file or skips a backup/restore flag typo.
    #[test]
    fn rejects_missing_paths_duplicates_and_unknown_flags() {
        for bad in [
            args(&["migrate", "--force"]),
            args(&["backup"]),
            args(&["backup", "--output"]),
            args(&["backup", "-o"]),
            args(&["backup", "--output="]),
            args(&["backup", "--output", "   "]),
            args(&["backup", "--output", "--other"]),
            args(&["backup", "-o", "a.json", "--output", "b.json"]),
            args(&["backup", "--input", "a.json"]),
            args(&["backup", "a.json"]),
            args(&["restore"]),
            args(&["restore", "--input"]),
            args(&["restore", "-i"]),
            args(&["restore", "--input="]),
            args(&["restore", "--input", "--other"]),
            args(&["restore", "-i", "a.json", "--input", "b.json"]),
            args(&["restore", "--output", "a.json"]),
            args(&["restore", "a.json"]),
        ] {
            assert!(
                parse_db_cli_command(&bad).is_err(),
                "expected error for {bad:?}"
            );
        }
    }

    /// Risk: partial backup writes, world-readable snapshot files, or unreadable missing
    /// restore paths compromise Hub backup confidentiality and recovery reliability.
    #[test]
    fn snapshot_file_round_trip_and_missing_restore_input() {
        let dir = std::env::temp_dir().join(format!("lt-cli-migrate-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let target = dir.join("nested").join("hub-snapshot.json");

        let snapshot = HubSnapshot::new(
            vec![StoredAsset {
                asset_id: "node-01".to_owned(),
                name: "nas01".to_owned(),
                status: "online".to_owned(),
                platform: "linux".to_owned(),
                capabilities: vec!["terminal".to_owned()],
                last_seen_unix: 1_700_000_000,
                ..StoredAsset::default()
            }],
            Vec::new(),
        );
        let encoded = snapshot.to_json_vec().expect("encode snapshot");
        write_snapshot_file(&target, &encoded).expect("write snapshot");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target)
                .expect("snapshot metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let loaded = read_snapshot_file(&target).expect("read snapshot");
        let decoded = HubSnapshot::from_json_slice(&loaded).expect("decode snapshot");
        assert_eq!(decoded, snapshot);

        let missing = dir.join("does-not-exist.json");
        assert!(matches!(
            read_snapshot_file(&missing),
            Err(StoreError::InvalidSnapshot(_))
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
