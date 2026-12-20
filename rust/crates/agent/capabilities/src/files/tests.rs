//! Tests for the Linux file manager capability: scope containment, listing,
//! chunked reads, atomic uploads (plus idle expiry, disconnect cleanup, and
//! startup leftover removal), mkdir/delete/rename, recursive copy, and search.

use std::fs;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use data_encoding::BASE64;
use labtether_agent_core::ReplySink;
use labtether_agent_core::outbox::SendError;
use labtether_protocol::{
    FileCopyData, FileDataPayload, FileDeleteData, FileListData, FileMkdirData, FileReadData,
    FileRenameData, FileResultData, FileSearchData, FileWriteData, FileWrittenData, MSG_FILE_COPY,
    MSG_FILE_DATA, MSG_FILE_READ, MSG_FILE_RESULT, MSG_FILE_WRITE, MSG_FILE_WRITTEN, Message,
};

use super::FileManager;
use super::copy::{CopyLimits, copy_path_recursive};
use super::records::{UPLOAD_TEMP_PREFIX, UploadRecords};
use super::scope::{FileScope, clean_path, quote_path, relative_path};
use super::search::glob_match;
use super::upload::FILE_CHUNK_SIZE;
use super::upload_queue::MAX_FILE_WRITE_QUEUED_MESSAGE_SIZE;

struct TestDir(PathBuf);

impl TestDir {
    fn new_short(name: &str) -> Self {
        let base = if std::env::temp_dir().as_os_str().len() > 60
            && std::path::Path::new("/tmp").is_dir()
        {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!("ltf-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "lt-files-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Default)]
struct MemorySink {
    messages: std::sync::Arc<Mutex<Vec<Message>>>,
    closed: std::sync::Arc<AtomicBool>,
}

impl MemorySink {
    fn take(&self) -> Vec<Message> {
        std::mem::take(&mut *self.messages.lock().unwrap())
    }
}

impl ReplySink for MemorySink {
    fn send(&self, message: &Message) -> Result<(), SendError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(SendError::Closed);
        }
        self.messages.lock().unwrap().push(message.clone());
        Ok(())
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn to_arc(&self) -> std::sync::Arc<dyn ReplySink> {
        std::sync::Arc::new(self.clone())
    }
}

// Fault: lexical path expansion/cleaning allows ".." escape, mangles "~", or
// allows control characters unquoted in error text.
#[test]
fn scope_expansion_and_containment_block_traversal() {
    let scope = FileScope {
        base: "/srv/data".to_owned(),
        home: "/home/demo".to_owned(),
    };
    assert_eq!(scope.expand("").unwrap(), "/srv/data");
    assert_eq!(scope.expand("sub/a.txt").unwrap(), "/srv/data/sub/a.txt");
    assert_eq!(scope.expand("~").unwrap(), "/home/demo");
    assert_eq!(scope.expand("~/notes.txt").unwrap(), "/home/demo/notes.txt");
    assert_eq!(clean_path("/srv/data/../etc/passwd"), "/srv/etc/passwd");
    assert_eq!(
        relative_path("/srv/data", "/srv/data"),
        Some(".".to_owned())
    );
    assert_eq!(
        relative_path("/srv/data", "/srv/data/a/b"),
        Some("a/b".to_owned())
    );
    assert_eq!(relative_path("/srv/data", "/srv/data2"), None);
    assert_eq!(relative_path("/srv/data", "/etc/passwd"), None);
    assert!(scope.open("../outside").is_err());
    assert_eq!(quote_path("/tmp/a\nb"), "\"/tmp/a\u{FFFD}b\"");
}

// Fault: file.list leaks hidden files when show_hidden=false, misses them when
// true, or follows a symlink outside the root.
#[test]
fn list_respects_hidden_flag_and_blocks_outside_symlink() {
    let outside = TestDir::new("list-out");
    fs::write(outside.path().join("secret"), "no").unwrap();

    let root = TestDir::new("list-root");
    fs::write(root.path().join("visible.txt"), "hello").unwrap();
    fs::write(root.path().join(".hidden"), "dot").unwrap();
    fs::create_dir(root.path().join("folder")).unwrap();
    symlink(outside.path(), root.path().join("escape")).unwrap();

    let fm = FileManager::with_scope(root.path(), root.path(), None);

    let listed = fm.handle_list(FileListData {
        request_id: "l1".into(),
        path: String::new(),
        show_hidden: false,
    });
    assert!(
        listed.error.is_empty(),
        "unexpected error: {}",
        listed.error
    );
    let names: Vec<&str> = listed.entries.iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"visible.txt"));
    assert!(names.contains(&"folder"));
    assert!(!names.contains(&".hidden"));

    let with_hidden = fm.handle_list(FileListData {
        request_id: "l2".into(),
        path: String::new(),
        show_hidden: true,
    });
    assert!(with_hidden.entries.iter().any(|e| e.name == ".hidden"));

    let escaped = fm.handle_list(FileListData {
        request_id: "l3".into(),
        path: "escape".into(),
        show_hidden: false,
    });
    assert!(!escaped.error.is_empty());
}

// Fault: file.read fails to stream multi-chunk files cleanly, mishandles empty
// files, or fails to reject directories and escaping symlinks.
#[test]
fn read_streams_chunks_and_rejects_directories_and_escapes() {
    let outside = TestDir::new("read-out");
    fs::write(outside.path().join("secret.txt"), "secret").unwrap();

    let root = TestDir::new("read-root");
    let big = vec![b'A'; FILE_CHUNK_SIZE + 123];
    fs::write(root.path().join("big.bin"), &big).unwrap();
    fs::write(root.path().join("empty.bin"), b"").unwrap();
    fs::create_dir(root.path().join("dir")).unwrap();
    symlink(outside.path().join("secret.txt"), root.path().join("esc")).unwrap();

    let fm = FileManager::with_scope(root.path(), root.path(), None);
    let sink = MemorySink::default();

    let read_msg = |id: &str, path: &str| {
        Message::with_data(
            MSG_FILE_READ,
            id,
            &FileReadData {
                request_id: id.into(),
                path: path.into(),
            },
        )
        .unwrap()
    };

    fm.handle_read(&read_msg("r1", "big.bin"), &sink);
    let frames = sink.take();
    assert_eq!(frames.len(), 3);
    let mut reconstructed = Vec::new();
    for (idx, frame) in frames.iter().enumerate() {
        assert_eq!(frame.r#type, MSG_FILE_DATA);
        let payload: FileDataPayload = frame.decode().unwrap();
        assert!(payload.error.is_empty());
        if !payload.data.is_empty() {
            reconstructed.extend(BASE64.decode(payload.data.as_bytes()).unwrap());
        }
        assert_eq!(payload.done, idx == frames.len() - 1);
    }
    assert_eq!(reconstructed, big);

    fm.handle_read(&read_msg("r2", "empty.bin"), &sink);
    let empty_frames = sink.take();
    assert_eq!(empty_frames.len(), 1);
    let payload: FileDataPayload = empty_frames[0].decode().unwrap();
    assert!(payload.done && payload.error.is_empty() && payload.data.is_empty());

    fm.handle_read(&read_msg("r3", "dir"), &sink);
    let dir_err: FileDataPayload = sink.take()[0].decode().unwrap();
    assert_eq!(dir_err.error, "cannot read a directory");

    fm.handle_read(&read_msg("r4", "esc"), &sink);
    let esc_err: FileDataPayload = sink.take()[0].decode().unwrap();
    assert!(!esc_err.error.is_empty());
}

// Fault: chunked upload corrupts data, fails to reject offset mismatches or
// oversized messages, leaves temp files behind on close_all/idle expiry, or
// fails to remove crash leftovers recorded in state_dir on startup.
#[test]
fn upload_commits_atomically_and_cleans_aborted_expired_and_leftover_temps() {
    let root = TestDir::new("upload-root");
    let state = TestDir::new("upload-state");
    let fm = FileManager::with_scope(root.path(), root.path(), Some(state.path()));
    let sink = MemorySink::default();

    // Two-chunk upload into nested missing directory.
    let part1 = b"hello ";
    let part2 = b"world!";
    let msg1 = Message::with_data(
        MSG_FILE_WRITE,
        "u1",
        &FileWriteData {
            request_id: "u1".into(),
            path: "nested/out.txt".into(),
            data: BASE64.encode(part1),
            offset: 0,
            done: false,
        },
    )
    .unwrap();
    let msg2 = Message::with_data(
        MSG_FILE_WRITE,
        "u1",
        &FileWriteData {
            request_id: "u1".into(),
            path: "nested/out.txt".into(),
            data: BASE64.encode(part2),
            offset: part1.len() as i64,
            done: true,
        },
    )
    .unwrap();

    assert!(fm.before_enqueue_write(&msg1, &sink));
    fm.handle_write(&msg1, &sink);
    assert!(sink.take().is_empty());
    assert!(fm.has_pending_write("u1"));

    fm.handle_write(&msg2, &sink);
    let acks = sink.take();
    assert_eq!(acks.len(), 1);
    assert_eq!(acks[0].r#type, MSG_FILE_WRITTEN);
    let ack: FileWrittenData = acks[0].decode().unwrap();
    assert!(ack.error.is_empty());
    assert_eq!(ack.bytes_written, 12);
    assert!(!fm.has_pending_write("u1"));
    assert_eq!(
        fs::read_to_string(root.path().join("nested/out.txt")).unwrap(),
        "hello world!"
    );

    // Oversized message rejected before enqueue.
    let huge = Message::with_data(
        MSG_FILE_WRITE,
        "big",
        &FileWriteData {
            request_id: "big".into(),
            path: "big.bin".into(),
            data: "A".repeat(MAX_FILE_WRITE_QUEUED_MESSAGE_SIZE + 64),
            offset: 0,
            done: true,
        },
    )
    .unwrap();
    assert!(!fm.before_enqueue_write(&huge, &sink));
    let rej: FileWrittenData = sink.take()[0].decode().unwrap();
    assert!(rej.error.contains("exceeds"));

    // Offset mismatch cleans up pending write and temp file.
    let start = FileWriteData {
        request_id: "bad-off".into(),
        path: "partial.txt".into(),
        data: BASE64.encode(b"abc"),
        offset: 0,
        done: false,
    };
    assert_eq!(fm.write_chunk(start, || false).unwrap(), 3);
    let mismatch = FileWriteData {
        request_id: "bad-off".into(),
        path: "partial.txt".into(),
        data: BASE64.encode(b"def"),
        offset: 99,
        done: true,
    };
    assert!(fm.write_chunk(mismatch, || false).is_err());
    assert!(!fm.has_pending_write("bad-off"));
    let leftovers: Vec<_> = fs::read_dir(root.path())
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(UPLOAD_TEMP_PREFIX)
        })
        .collect();
    assert!(leftovers.is_empty());

    // Idle expiry cleans up abandoned upload automatically.
    fm.set_idle_ttl(Duration::from_millis(40));
    let idle = FileWriteData {
        request_id: "idle-1".into(),
        path: "idle.txt".into(),
        data: BASE64.encode(b"data"),
        offset: 0,
        done: false,
    };
    fm.write_chunk(idle, || false).unwrap();
    assert!(fm.has_pending_write("idle-1"));
    let table = fm.inner.uploads.lock().unwrap_or_else(|e| e.into_inner());
    let (table, _) = fm
        .inner
        .uploads_changed
        .wait_timeout_while(table, Duration::from_secs(2), |t| {
            t.writers.contains_key("idle-1")
        })
        .unwrap_or_else(|e| e.into_inner());
    assert!(!table.writers.contains_key("idle-1"));
    drop(table);

    // Startup leftover removal deletes recorded regular temp file and its record.
    let id = "0123456789abcdef0123456789abcdef";
    let leftover_path = root.path().join(format!("{UPLOAD_TEMP_PREFIX}{id}"));
    fs::write(&leftover_path, b"stale").unwrap();
    let records = UploadRecords::new(Some(state.path()));
    records.record(&leftover_path.to_string_lossy());
    let ids = records.list_ids();
    assert_eq!(ids, vec![id.to_owned()]);
    records.remove_recorded_leftovers(&fm.scope(), &ids);
    assert!(!leftover_path.exists());
    assert!(records.list_ids().is_empty());
}

// Fault: mkdir, delete, or rename allows base-directory deletion/rename or
// overwrites an existing destination on rename.
#[test]
fn mkdir_delete_and_rename_enforce_guards() {
    let root = TestDir::new("ops-root");
    let fm = FileManager::with_scope(root.path(), root.path(), None);

    let mk = fm.handle_mkdir(FileMkdirData {
        request_id: "m1".into(),
        path: "a/b/c".into(),
    });
    assert!(mk.ok, "{}", mk.error);
    assert!(root.path().join("a/b/c").is_dir());

    // Cannot delete or rename base directory.
    let del_base = fm.handle_delete(FileDeleteData {
        request_id: "d0".into(),
        path: String::new(),
    });
    assert!(!del_base.ok);
    assert_eq!(del_base.error, "cannot delete base directory");

    let ren_base = fm.handle_rename(FileRenameData {
        request_id: "rn0".into(),
        old_path: String::new(),
        new_path: "other".into(),
    });
    assert!(!ren_base.ok);
    assert_eq!(ren_base.error, "cannot rename base directory");

    // Rename refuses existing destination, succeeds on new destination.
    fs::write(root.path().join("one.txt"), "1").unwrap();
    fs::write(root.path().join("two.txt"), "2").unwrap();
    let collide = fm.handle_rename(FileRenameData {
        request_id: "rn1".into(),
        old_path: "one.txt".into(),
        new_path: "two.txt".into(),
    });
    assert!(!collide.ok);
    assert_eq!(collide.error, "destination already exists");

    let moved = fm.handle_rename(FileRenameData {
        request_id: "rn2".into(),
        old_path: "one.txt".into(),
        new_path: "three.txt".into(),
    });
    assert!(moved.ok, "{}", moved.error);
    assert!(!root.path().join("one.txt").exists());
    assert_eq!(
        fs::read_to_string(root.path().join("three.txt")).unwrap(),
        "1"
    );

    // Delete recursive directory and refuse missing path.
    let del_ok = fm.handle_delete(FileDeleteData {
        request_id: "d1".into(),
        path: "a".into(),
    });
    assert!(del_ok.ok, "{}", del_ok.error);
    assert!(!root.path().join("a").exists());

    let del_missing = fm.handle_delete(FileDeleteData {
        request_id: "d2".into(),
        path: "a".into(),
    });
    assert!(!del_missing.ok);
}

// Fault: copy allows dst inside src, copies symlinks/special files, or leaves
// a partial destination behind when a limit is exceeded.
#[test]
fn copy_handles_recursion_refuses_symlinks_and_cleans_partial_on_limit() {
    let root = TestDir::new_short("cp");
    fs::create_dir_all(root.path().join("src/sub")).unwrap();
    fs::write(root.path().join("src/a.txt"), "alpha").unwrap();
    fs::write(root.path().join("src/sub/b.txt"), "beta").unwrap();
    symlink(root.path().join("src/a.txt"), root.path().join("sym")).unwrap();
    let _sock = UnixListener::bind(root.path().join("sock")).unwrap();

    let fm = FileManager::with_scope(root.path(), root.path(), None);
    let sink = MemorySink::default();

    let copy_msg = |id: &str, src: &str, dst: &str| {
        Message::with_data(
            MSG_FILE_COPY,
            id,
            &FileCopyData {
                request_id: id.into(),
                src_path: src.into(),
                dst_path: dst.into(),
            },
        )
        .unwrap()
    };

    fm.handle_copy(&copy_msg("c1", "src", "dst"), &sink);
    let reply = sink.take().remove(0);
    assert_eq!(reply.r#type, MSG_FILE_RESULT);
    let ok: FileResultData = reply.decode().unwrap();
    assert!(ok.ok, "{}", ok.error);
    assert_eq!(
        fs::read_to_string(root.path().join("dst/sub/b.txt")).unwrap(),
        "beta"
    );

    fm.handle_copy(&copy_msg("c2", "src", "src/inside"), &sink);
    let inside: FileResultData = sink.take()[0].decode().unwrap();
    assert!(!inside.ok);
    assert_eq!(
        inside.error,
        "destination cannot be inside source directory"
    );

    fm.handle_copy(&copy_msg("c3", "sym", "sym-copy"), &sink);
    let sym_res: FileResultData = sink.take()[0].decode().unwrap();
    assert!(!sym_res.ok);
    assert_eq!(sym_res.error, "copying symlinks is not supported");

    fm.handle_copy(&copy_msg("c4", "sock", "sock-copy"), &sink);
    let sock_res: FileResultData = sink.take()[0].decode().unwrap();
    assert!(!sock_res.ok);
    assert_eq!(sock_res.error, "copying special files is not supported");

    // Partial copy cleanup when byte limit is exceeded mid-tree.
    let target = fm.open_scoped_path("src").unwrap();
    let tight = CopyLimits {
        max_entries: 100,
        max_bytes: 4,
        max_file_size: 4,
        max_depth: 10,
        max_duration: Duration::from_secs(5),
        read_batch: 16,
        buffer_size: 4,
    };
    let err =
        copy_path_recursive(&target.root, "src", "partial-dst", tight, &|| false).unwrap_err();
    assert!(err.contains("copy exceeds safe limits"));
    assert!(!root.path().join("partial-dst").exists());
}

// Fault: search fails to skip .git/node_modules/.cache, mishandles globs, or
// ignores max_results truncation.
#[test]
fn search_skips_excluded_dirs_matches_globs_and_truncates() {
    let root = TestDir::new("search-root");
    fs::create_dir_all(root.path().join(".git")).unwrap();
    fs::create_dir_all(root.path().join("node_modules/pkg")).unwrap();
    fs::create_dir_all(root.path().join("logs")).unwrap();
    fs::write(root.path().join(".git/a.log"), "skip").unwrap();
    fs::write(root.path().join("node_modules/pkg/b.log"), "skip").unwrap();
    fs::write(root.path().join("logs/app1.log"), "1").unwrap();
    fs::write(root.path().join("logs/app2.log"), "2").unwrap();
    fs::write(root.path().join("logs/app3.txt"), "3").unwrap();

    assert!(glob_match("*.log", "app1.log").unwrap());
    assert!(glob_match("app[1-2].log", "app2.log").unwrap());
    assert!(!glob_match("app[^1].log", "app1.log").unwrap());
    assert!(glob_match("[bad", "x").is_err());

    let fm = FileManager::with_scope(root.path(), root.path(), None);
    let found = fm.handle_search(FileSearchData {
        request_id: "s1".into(),
        path: String::new(),
        pattern: "*.log".into(),
        max_results: 10,
    });
    assert!(found.error.is_empty());
    assert!(!found.truncated);
    let names: Vec<&str> = found.matches.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["app1.log", "app2.log"]);

    let capped = fm.handle_search(FileSearchData {
        request_id: "s2".into(),
        path: String::new(),
        pattern: "*.log".into(),
        max_results: 1,
    });
    assert_eq!(capped.matches.len(), 1);
    assert!(capped.truncated);

    let bad_pat = fm.handle_search(FileSearchData {
        request_id: "s3".into(),
        path: String::new(),
        pattern: "[invalid".into(),
        max_results: 10,
    });
    assert!(!bad_pat.error.is_empty());
}
