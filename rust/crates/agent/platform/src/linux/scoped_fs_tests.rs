use super::*;
use rustix::fs::mknodat;
use std::os::unix::fs::symlink;

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "lt-scoped-fs-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// Fault: a symlink pointing outside the root escapes openat2 RESOLVE_BENEATH,
// or a FIFO blocks open_file_read_nonblock instead of returning a non-regular fd,
// or remove_all follows a symlinked directory outside the root.
#[test]
fn scoped_root_blocks_symlink_escape_fifo_blocking_and_symlink_remove_all() {
    let outside = temp_dir("outside");
    let outside_file = outside.join("secret.txt");
    std::fs::write(&outside_file, "secret").unwrap();
    let outside_dir = outside.join("target-dir");
    std::fs::create_dir_all(&outside_dir).unwrap();
    std::fs::write(outside_dir.join("keep.txt"), "keep").unwrap();

    let base = temp_dir("base");
    symlink(&outside_file, base.join("escape.txt")).unwrap();
    symlink(&outside_dir, base.join("escape-dir")).unwrap();
    std::fs::create_dir_all(base.join("sub")).unwrap();
    symlink(&outside_dir, base.join("sub/link-out")).unwrap();

    let root = ScopedRoot::open(&base).unwrap();
    assert!(root.open_file_read_nonblock("escape.txt").is_err());
    assert!(root.stat("escape.txt").is_err());
    assert!(root.open_dir("escape-dir").is_err());
    assert!(
        root.open_file_create_excl("escape-dir/new.txt", 0o600)
            .is_err()
    );

    // FIFO open with O_NONBLOCK returns immediately without hanging, and fstat marks it non-regular.
    mknodat(
        &root.dir,
        "myfifo",
        FileType::Fifo,
        Mode::from_bits_truncate(0o600),
        0,
    )
    .unwrap();
    let fifo = root.open_file_read_nonblock("myfifo").unwrap();
    let fifo_stat = FileStat::from_file(&fifo).unwrap();
    assert!(!fifo_stat.is_regular());
    assert_eq!(fifo_stat.go_mode_string(), "prw-------");

    // remove_all removes the symlink itself without touching outside_dir/keep.txt.
    root.remove_all("sub").unwrap();
    assert!(!base.join("sub").exists());
    assert!(outside_dir.join("keep.txt").exists());

    let _ = std::fs::remove_dir_all(&base);
    let _ = std::fs::remove_dir_all(&outside);
}

// Fault: with the whole computer on offer, an absolute link (`/srv/media -> /tank/media`)
// counts as a way out, and what it leads to cannot be opened.
#[test]
fn an_absolute_link_is_followed_when_the_root_is_the_whole_computer() {
    let base = temp_dir("whole");
    std::fs::create_dir_all(base.join("tank")).unwrap();
    symlink(base.join("tank"), base.join("media")).unwrap();
    let link = base.join("media");
    let rel = link.strip_prefix("/").unwrap().to_str().unwrap();

    assert!(ScopedRoot::open(&base).unwrap().open_dir("media").is_err());
    let whole = ScopedRoot::open(Path::new("/")).unwrap();
    assert!(whole.stat(rel).unwrap().is_dir());
    drop(
        whole
            .open_file_create_excl(&format!("{rel}/new.txt"), 0o600)
            .unwrap(),
    );
    assert!(base.join("tank/new.txt").exists());

    let _ = std::fs::remove_dir_all(&base);
}

// Fault: go_mode_string diverges from Go's io/fs.FileMode.String().
#[test]
fn go_mode_string_matches_go_format() {
    let mk = |raw_mode, file_type| FileStat {
        size: 0,
        raw_mode,
        file_type,
        mtime_sec: 0,
        uid: 0,
        gid: 0,
    };
    assert_eq!(
        mk(0o100644, FileType::RegularFile).go_mode_string(),
        "-rw-r--r--"
    );
    assert_eq!(
        mk(0o040755, FileType::Directory).go_mode_string(),
        "drwxr-xr-x"
    );
    assert_eq!(
        mk(0o120777, FileType::Symlink).go_mode_string(),
        "Lrwxrwxrwx"
    );
    assert_eq!(
        mk(0o041777, FileType::Directory).go_mode_string(),
        "dtrwxrwxrwx"
    );
    assert_eq!(
        mk(0o104755, FileType::RegularFile).go_mode_string(),
        "urwxr-xr-x"
    );
    assert_eq!(
        mk(0o020666, FileType::CharacterDevice).go_mode_string(),
        "Dcrw-rw-rw-"
    );
}
