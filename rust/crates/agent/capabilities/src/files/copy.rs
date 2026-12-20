//! Bounded recursive `file.copy` handler for Linux.
//! Ported from Go's `internal/agentcore/files/copy.go`.

use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, Instant};

use labtether_agent_core::ReplySink;
use labtether_agent_platform::scoped_fs::{FileStat, ScopedRoot};
use labtether_protocol::{FileCopyData, Message};

use super::FileManager;
use super::scope::{clean_path, join_clean, path_dir, path_within_base_dir};
use super::upload::MAX_FILE_SIZE;

const ERR_COPY_LIMIT: &str = "copy exceeds safe limits";

#[derive(Debug, Clone, Copy)]
pub(crate) struct CopyLimits {
    pub max_entries: usize,
    pub max_bytes: i64,
    pub max_file_size: i64,
    pub max_depth: usize,
    pub max_duration: Duration,
    pub read_batch: usize,
    pub buffer_size: usize,
}

pub(crate) const DEFAULT_COPY_LIMITS: CopyLimits = CopyLimits {
    max_entries: 20_000,
    max_bytes: MAX_FILE_SIZE,
    max_file_size: MAX_FILE_SIZE,
    max_depth: 64,
    max_duration: Duration::from_secs(5 * 60),
    read_batch: 256,
    buffer_size: 64 * 1024,
};

struct CopyState<'a> {
    root: &'a ScopedRoot,
    limits: CopyLimits,
    deadline: Option<Instant>,
    is_cancelled: &'a dyn Fn() -> bool,
    entries: usize,
    bytes: i64,
    destination_created: bool,
}

impl FileManager {
    pub fn handle_copy(&self, msg: &Message, sink: &dyn ReplySink) {
        let req: FileCopyData = match msg.decode() {
            Ok(req) => req,
            Err(err) => {
                log::warn!("file: invalid copy request: {err}");
                return;
            }
        };

        let source = match self.open_scoped_path(&req.src_path) {
            Ok(target) => target,
            Err(err) => {
                self.send_file_result(sink, &req.request_id, false, &err);
                return;
            }
        };
        let destination = match self.open_scoped_path(&req.dst_path) {
            Ok(target) => target,
            Err(err) => {
                self.send_file_result(sink, &req.request_id, false, &err);
                return;
            }
        };

        if source.display == destination.display {
            self.send_file_result(
                sink,
                &req.request_id,
                false,
                "source and destination are identical",
            );
            return;
        }
        if let Err(err) = source.root.lstat(&source.rel) {
            self.send_file_result(sink, &req.request_id, false, &err.to_string());
            return;
        }
        match destination.root.lstat(&destination.rel) {
            Ok(_) => {
                self.send_file_result(sink, &req.request_id, false, "destination already exists");
                return;
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                self.send_file_result(sink, &req.request_id, false, &err.to_string());
                return;
            }
        }

        let cancelled = || sink.is_closed();
        match copy_path_recursive(
            &source.root,
            &source.rel,
            &destination.rel,
            DEFAULT_COPY_LIMITS,
            &cancelled,
        ) {
            Ok(()) => self.send_file_result(sink, &req.request_id, true, ""),
            Err(err) => self.send_file_result(sink, &req.request_id, false, &err),
        }
    }
}

pub(crate) fn copy_path_recursive(
    root: &ScopedRoot,
    src_rel: &str,
    dst_rel: &str,
    limits: CopyLimits,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    let src_rel = clean_path(src_rel);
    let dst_rel = clean_path(dst_rel);
    if src_rel == dst_rel {
        return Err("source and destination are identical".to_owned());
    }
    if path_within_base_dir(&src_rel, &dst_rel) {
        return Err("destination cannot be inside source directory".to_owned());
    }
    validate_limits(limits)?;

    let deadline = if limits.max_duration.is_zero() {
        None
    } else {
        Some(Instant::now() + limits.max_duration)
    };
    let mut state = CopyState {
        root,
        limits,
        deadline,
        is_cancelled,
        entries: 0,
        bytes: 0,
        destination_created: false,
    };
    let result = state.copy_path(&src_rel, &dst_rel, 0);
    if let Err(err) = result {
        if state.destination_created
            && let Err(clean_err) = root.remove_all(&dst_rel)
            && clean_err.kind() != ErrorKind::NotFound
        {
            return Err(format!(
                "{err}; remove partial copy destination: {clean_err}"
            ));
        }
        return Err(err);
    }
    Ok(())
}

fn validate_limits(limits: CopyLimits) -> Result<(), String> {
    if limits.max_entries == 0 {
        return Err("copy entry limit must be positive".to_owned());
    }
    if limits.max_bytes <= 0 {
        return Err("copy byte limit must be positive".to_owned());
    }
    if limits.max_file_size <= 0 {
        return Err("copy file-size limit must be positive".to_owned());
    }
    if limits.read_batch == 0 {
        return Err("copy directory batch size must be positive".to_owned());
    }
    if limits.buffer_size == 0 {
        return Err("copy buffer size must be positive".to_owned());
    }
    Ok(())
}

impl CopyState<'_> {
    fn check_active(&self) -> Result<(), String> {
        if (self.is_cancelled)() {
            return Err("copy canceled: connection closed".to_owned());
        }
        if let Some(deadline) = self.deadline
            && Instant::now() >= deadline
        {
            return Err("copy canceled: deadline exceeded".to_owned());
        }
        Ok(())
    }

    fn copy_path(&mut self, src_rel: &str, dst_rel: &str, depth: usize) -> Result<(), String> {
        self.check_active()?;
        if depth > self.limits.max_depth {
            return Err(format!(
                "{ERR_COPY_LIMIT}: directory depth exceeds {}",
                self.limits.max_depth
            ));
        }
        self.entries += 1;
        if self.entries > self.limits.max_entries {
            return Err(format!(
                "{ERR_COPY_LIMIT}: more than {} entries",
                self.limits.max_entries
            ));
        }

        let src_info = self.root.lstat(src_rel).map_err(|err| err.to_string())?;
        if src_info.is_symlink() {
            return Err("copying symlinks is not supported".to_owned());
        }
        if depth == 0 {
            let parent = path_dir(dst_rel);
            self.root
                .mkdir_if_missing(&parent, 0o750)
                .map_err(|err| err.to_string())?;
        }

        if src_info.is_dir() {
            self.root
                .mkdir(dst_rel, src_info.perm())
                .map_err(|err| err.to_string())?;
            if depth == 0 {
                self.destination_created = true;
            }
            let mut dir = self
                .root
                .open_dir_nofollow(src_rel)
                .map_err(|err| err.to_string())?;
            loop {
                self.check_active()?;
                let batch = dir
                    .read_batch(self.limits.read_batch)
                    .map_err(|err| err.to_string())?;
                if batch.is_empty() {
                    return Ok(());
                }
                for entry in batch {
                    let child_src = join_clean(src_rel, &entry.name);
                    let child_dst = join_clean(dst_rel, &entry.name);
                    self.copy_path(&child_src, &child_dst, depth + 1)?;
                }
            }
        }

        if !src_info.is_regular() {
            return Err("copying special files is not supported".to_owned());
        }
        if src_info.size < 0 {
            return Err("copy source reported a negative file size".to_owned());
        }
        if src_info.size > self.limits.max_file_size {
            return Err(format!(
                "{ERR_COPY_LIMIT}: file exceeds {} bytes",
                self.limits.max_file_size
            ));
        }
        if src_info.size > self.limits.max_bytes - self.bytes {
            return Err(format!(
                "{ERR_COPY_LIMIT}: total data exceeds {} bytes",
                self.limits.max_bytes
            ));
        }

        let mut src = self
            .root
            .open_file_read_nonblock(src_rel)
            .map_err(|err| err.to_string())?;
        let opened_stat = FileStat::from_file(&src).map_err(|err| err.to_string())?;
        if !opened_stat.is_regular() {
            return Err("copying special files is not supported".to_owned());
        }
        let mut dst = self
            .root
            .open_file_create_excl_wronly(dst_rel, src_info.perm())
            .map_err(|err| err.to_string())?;
        if depth == 0 {
            self.destination_created = true;
        }

        self.copy_regular_file(&mut dst, &mut src)?;
        dst.sync_all().map_err(|err| err.to_string())?;
        self.check_active()
    }

    fn copy_regular_file(
        &mut self,
        dst: &mut impl Write,
        src: &mut impl Read,
    ) -> Result<(), String> {
        let mut buf = vec![0u8; self.limits.buffer_size];
        let mut file_bytes: i64 = 0;
        loop {
            self.check_active()?;
            let file_remaining = self.limits.max_file_size - file_bytes;
            let total_remaining = self.limits.max_bytes - self.bytes;
            let read_size = (buf.len() as i64)
                .min(file_remaining.saturating_add(1))
                .min(total_remaining.saturating_add(1))
                .max(1) as usize;
            let n = match src.read(&mut buf[..read_size]) {
                Ok(n) => n,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) => return Err(err.to_string()),
            };
            self.check_active()?;
            if n == 0 {
                return Ok(());
            }
            if n as i64 > file_remaining {
                return Err(format!(
                    "{ERR_COPY_LIMIT}: file exceeds {} bytes",
                    self.limits.max_file_size
                ));
            }
            if n as i64 > total_remaining {
                return Err(format!(
                    "{ERR_COPY_LIMIT}: total data exceeds {} bytes",
                    self.limits.max_bytes
                ));
            }
            dst.write_all(&buf[..n]).map_err(|err| err.to_string())?;
            file_bytes += n as i64;
            self.bytes += n as i64;
        }
    }
}
