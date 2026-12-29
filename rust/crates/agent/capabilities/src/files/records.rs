//! Crash-safe upload temp-file tracking under the agent's own state folder.
//! Ported from Go's `internal/agentcore/files/upload_records.go`.

use std::fs::{self, File};
use std::io::{ErrorKind, Read};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use super::scope::{FileScope, clean_path, path_base};

pub const UPLOAD_TEMP_PREFIX: &str = ".lt-upload-";
const UPLOAD_TEMP_ID_LEN: usize = 32;
const UPLOAD_RECORD_DIR_NAME: &str = "upload-temp";
const MAX_UPLOAD_RECORD_BYTES: usize = 8 * 1024;
const MAX_UPLOAD_RECORDS_START: usize = 1024;

/// Tracks unfinished upload temporary files in `<state_dir>/upload-temp/`.
#[derive(Debug, Clone, Default)]
pub struct UploadRecords {
    dir: Option<PathBuf>,
}

impl UploadRecords {
    pub fn new(state_dir: Option<&Path>) -> Self {
        let dir = state_dir
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.join(UPLOAD_RECORD_DIR_NAME));
        Self { dir }
    }

    fn record_path(&self, tmp_path: &str) -> Option<PathBuf> {
        let dir = self.dir.as_ref()?;
        let base = path_base(tmp_path);
        let id = base.strip_prefix(UPLOAD_TEMP_PREFIX)?;
        if !is_upload_temp_id(id) {
            return None;
        }
        Some(dir.join(id))
    }

    /// Notes a newly allocated temporary upload file. If the state directory is
    /// unwritable, the upload continues unrecorded (matching Go).
    pub fn record(&self, tmp_path: &str) {
        let Some(record_path) = self.record_path(tmp_path) else {
            return;
        };
        let Some(dir) = self.dir.as_ref() else {
            return;
        };
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        if builder.create(dir).is_err() {
            return;
        }
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let written = opts
            .open(&record_path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, tmp_path.as_bytes()));
        if written.is_err() {
            let _ = fs::remove_file(&record_path);
        }
    }

    /// Removes the record for a temporary upload file that is gone.
    pub fn forget(&self, tmp_path: &str) {
        if let Some(record_path) = self.record_path(tmp_path) {
            let _ = fs::remove_file(record_path);
        }
    }

    /// Lists up to 1024 valid 32-hex-digit record IDs currently stored.
    pub fn list_ids(&self) -> Vec<String> {
        let Some(dir) = self.dir.as_ref() else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        for entry in entries.flatten().take(MAX_UPLOAD_RECORDS_START) {
            let name = entry.file_name();
            if let Some(s) = name.to_str()
                && is_upload_temp_id(s)
            {
                ids.push(s.to_owned());
            }
        }
        ids
    }

    /// Removes the temporary files named by `ids` when they are regular files
    /// beneath `scope`. Never walks shared directories.
    pub fn remove_recorded_leftovers(&self, scope: &FileScope, ids: &[String]) {
        let Some(dir) = self.dir.as_ref() else {
            return;
        };
        for id in ids {
            let record_path = dir.join(id);
            if let Some(tmp_path) = read_upload_record(&record_path, id)
                && remove_upload_leftover(scope, &tmp_path)
            {
                let _ = fs::remove_file(&record_path);
            }
        }
    }
}

pub fn is_upload_temp_id(id: &str) -> bool {
    id.len() == UPLOAD_TEMP_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn read_upload_record(record_path: &Path, id: &str) -> Option<String> {
    let meta = fs::symlink_metadata(record_path).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_UPLOAD_RECORD_BYTES as u64 {
        return None;
    }
    let file = File::open(record_path).ok()?;
    let mut raw = Vec::new();
    file.take((MAX_UPLOAD_RECORD_BYTES + 1) as u64)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() > MAX_UPLOAD_RECORD_BYTES {
        return None;
    }
    let tmp_path = String::from_utf8(raw).ok()?;
    let expected_name = format!("{UPLOAD_TEMP_PREFIX}{id}");
    if !tmp_path.starts_with('/')
        || clean_path(&tmp_path) != tmp_path
        || path_base(&tmp_path) != expected_name
    {
        return None;
    }
    Some(tmp_path)
}

fn remove_upload_leftover(scope: &FileScope, tmp_path: &str) -> bool {
    let Ok(target) = scope.open(tmp_path) else {
        return false;
    };
    let info = match target.root.lstat(&target.rel) {
        Ok(info) => info,
        Err(err) if err.kind() == ErrorKind::NotFound => return true,
        Err(_) => return false,
    };
    if !info.is_regular() {
        return true;
    }
    match target.root.remove(&target.rel) {
        Ok(()) => {
            log::info!("file: removed leftover upload file {tmp_path}");
            true
        }
        Err(err) if err.kind() == ErrorKind::NotFound => true,
        Err(err) => {
            log::warn!("file: could not remove leftover upload file {tmp_path}: {err}");
            false
        }
    }
}
