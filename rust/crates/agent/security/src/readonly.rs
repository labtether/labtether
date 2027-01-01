//! Go's `command_readonly.go`: the allowlisted readers stay read-only and
//! away from secrets. `journalctl` may not rotate, vacuum or write files;
//! `cat`, `head`, `tail` and `grep` may not read the agent's own files or
//! common system secrets, and `grep` may not recurse.

use labtether_agent_config::gopath;

use crate::error::Refusal;
use crate::gotext::lower;
use crate::lists::{
    BUILTIN_PROTECTED_READ_PATHS, JOURNALCTL_CHANGING_OPTIONS,
    JOURNALCTL_READ_OPTIONS_LIKE_CHANGING, MACOS_PROTECTED_READ_PATHS,
};
use crate::parse::normalize_executable_name;

/// Go's `SetProtectedReadPaths` cleaning: trimmed, absolute, cleaned.
pub fn clean_protected_paths(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .map(|path| comparable(path.trim()))
        .filter(|path| is_abs(path))
        .map(|path| gopath::clean(&path))
        .collect()
}

/// A path in the form in which these rules compare paths.
fn comparable(path: &str) -> String {
    if cfg!(windows) {
        windows_comparable(path)
    } else {
        path.to_owned()
    }
}

/// Windows takes either slash, ignores case, and writes a real path as `\\?\C:\...`.
fn windows_comparable(path: &str) -> String {
    let slashed = lower(&path.replace('\\', "/"));
    let plain = slashed.strip_prefix("//?/").map(str::to_owned);
    plain.unwrap_or(slashed)
}

fn is_abs(path: &str) -> bool {
    gopath::is_abs(path) || (cfg!(windows) && path.get(1..3) == Some(":/"))
}

/// Go's `validateReadOnlyCommand`, for a command an allowlist rule matched.
pub fn validate_read_only_command(args: &[String], protected: &[String]) -> Result<(), Refusal> {
    let name = normalize_executable_name(&args[0]);
    let rest = &args[1..];
    match name.as_str() {
        "journalctl" => {
            for arg in rest {
                journalctl_changing_option(arg)?;
            }
        }
        "cat" | "head" | "tail" | "grep" => {
            for (index, arg) in rest.iter().enumerate() {
                if name == "grep" && grep_arg_recurses(arg, rest, index) {
                    return Err(Refusal::RecursiveGrep);
                }
                if let Some(candidate) = reader_path_candidates(&name, arg)
                    && read_path_protected(candidate, protected)
                {
                    return Err(Refusal::ProtectedRead(candidate.to_owned()));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Go's `journalctlChangingOptionError`: journalctl accepts any unambiguous
/// start of a long option (`--rot` is `--rotate`), so every start of a
/// changing option's name is refused, except the exact names of read options
/// in [`JOURNALCTL_READ_OPTIONS_LIKE_CHANGING`]. A start journalctl finds
/// ambiguous is refused too; journalctl rejects it anyway.
fn journalctl_changing_option(arg: &str) -> Result<(), Refusal> {
    let option = lower(arg.split('=').next().unwrap_or(""));
    if option.len() <= 2
        || !option.starts_with("--")
        || JOURNALCTL_READ_OPTIONS_LIKE_CHANGING.contains(&option.as_str())
    {
        return Ok(());
    }
    let mut matches = Vec::new();
    for changing in JOURNALCTL_CHANGING_OPTIONS {
        if *changing == option {
            return Err(Refusal::JournalctlChangesLogs(changing));
        }
        if changing.starts_with(option.as_str()) {
            matches.push(*changing);
        }
    }
    match matches.as_slice() {
        [] => Ok(()),
        [one] => Err(Refusal::JournalctlCanStandFor(option, one)),
        _ => Err(Refusal::JournalctlCanStandForSeveral(option)),
    }
}

/// Go's `readerPathCandidates`: a plain argument, the value of
/// `--option=VALUE`, and the file of grep's `-fFILE`.
fn reader_path_candidates<'a>(name: &str, arg: &'a str) -> Option<&'a str> {
    if !arg.starts_with('-') {
        return Some(arg);
    }
    if let Some(index) = arg.find('=') {
        return Some(&arg[index + 1..]);
    }
    if name == "grep"
        && !arg.starts_with("--")
        && let Some(index) = arg.find('f')
        && index > 0
        && index + 1 < arg.len()
    {
        return Some(&arg[index + 1..]);
    }
    None
}

/// Go's `grepArgRecurses`: -r, -R, --recursive, --dereference-recursive, or
/// -d/--directories with the value `recurse`.
fn grep_arg_recurses(arg: &str, args: &[String], index: usize) -> bool {
    let next = || args.get(index + 1).map(String::as_str).unwrap_or("");
    if arg == "--recursive" || arg == "--dereference-recursive" {
        return true;
    }
    if let Some(after) = arg.strip_prefix("--directories") {
        let value = after.strip_prefix('=').unwrap_or(after);
        let value = if value.is_empty() { next() } else { value };
        return value == "recurse";
    }
    if arg.starts_with('-') && !arg.starts_with("--") {
        for (position, flag) in arg[1..].char_indices() {
            match flag {
                'r' | 'R' => return true,
                'd' => {
                    let value = &arg[position + 2..];
                    let value = if value.is_empty() { next() } else { value };
                    return value == "recurse";
                }
                // The rest of the argument is this option's value.
                'e' | 'f' | 'm' | 'A' | 'B' | 'C' | 'D' => return false,
                _ => {}
            }
        }
    }
    false
}

/// Go's `filepath.EvalSymlinks` for an absolute, cleaned path: the real
/// path, or `None` when a part is missing or unreadable.
fn resolve(path: &str) -> Option<String> {
    #[cfg(target_os = "macos")]
    let real = labtether_agent_platform::real_path(path.as_ref())
        .or_else(|_| std::fs::canonicalize(path))
        .ok()?;
    #[cfg(not(target_os = "macos"))]
    let real = std::fs::canonicalize(path).ok()?;
    real.to_str().map(comparable)
}

/// Go's `readPathProtected`. A relative candidate is taken from the agent's
/// current folder at check time, as in Go; symlinks are followed on both
/// the candidate and each protected root.
fn read_path_protected(candidate: &str, protected: &[String]) -> bool {
    if candidate.is_empty() || candidate == "-" {
        return false;
    }
    let mut path = comparable(candidate);
    if !is_abs(&path)
        && let Some(cwd) = std::env::current_dir()
            .ok()
            .and_then(|dir| dir.to_str().map(comparable))
    {
        path = gopath::join(&[&cwd, &path]);
    }
    let path = gopath::clean(&path);
    let mut targets = vec![path.clone()];
    if let Some(real) = resolve(&path).filter(|real| *real != path) {
        targets.push(real);
    }
    let of_macos = MACOS_PROTECTED_READ_PATHS
        .iter()
        .filter(|_| cfg!(target_os = "macos"));
    let roots = BUILTIN_PROTECTED_READ_PATHS
        .iter()
        .chain(of_macos)
        .map(|root| (*root).to_owned())
        .chain(protected.iter().cloned());
    for root in roots {
        let mut root_targets = vec![root.clone()];
        if let Some(real) = resolve(&root).filter(|real| *real != root) {
            root_targets.push(real);
        }
        let hit = targets
            .iter()
            .any(|target| root_targets.iter().any(|root| path_within(target, root)));
        if hit {
            return true;
        }
    }
    targets.iter().any(|target| secret_path_by_name(target))
}

/// Go's `secretPathByName`: SSH private keys, host keys, and any process's
/// environment or memory under `/proc`.
fn secret_path_by_name(path: &str) -> bool {
    let base = gopath::base(path);
    let parent = gopath::base(&gopath::dir(path));
    (path.starts_with("/proc/") && (base == "environ" || base == "mem"))
        || (base.starts_with("ssh_host_") && base.ends_with("_key"))
        || (parent == ".ssh" && base.starts_with("id_") && !base.ends_with(".pub"))
}

/// Go's `pathWithin`, over paths from [`comparable`].
fn path_within(path: &str, root: &str) -> bool {
    let root_dir = format!("{}/", root.strip_suffix('/').unwrap_or(root));
    path == root || path.starts_with(&root_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: on Windows a program such as Git's `cat` reads the agent's credential, because its
    /// path is written with the other slash, in capitals or as a real path.
    #[test]
    fn windows_spellings_of_a_path_are_the_same() {
        let folder = windows_comparable(r"C:\ProgramData\LabTether");
        for spelling in [
            r"C:\ProgramData\LabTether\device-credential.json",
            "c:/PROGRAMDATA/labtether/device-credential.json",
            r"\\?\C:\ProgramData\LabTether\device-credential.json",
        ] {
            let path = gopath::clean(&windows_comparable(spelling));
            assert!(path_within(&path, &folder), "{spelling}");
        }
        let other = windows_comparable(r"C:\ProgramData\LabTether-notes\a.txt");
        assert!(!path_within(&other, &folder));
    }

    /// Risk: on a Mac a person who may run `cat` reads the agent's credential or an SSH key,
    /// because macOS opens the same file under other paths too.
    #[cfg(target_os = "macos")]
    #[test]
    fn other_macos_paths_of_a_private_file_are_refused() {
        use std::os::unix::fs::MetadataExt;

        let name = format!("lt-private-{}", std::process::id());
        let folder = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(name);
        let (state, ssh) = (folder.join("state"), folder.join(".ssh"));
        for made in [&state, &ssh] {
            std::fs::create_dir_all(made).unwrap();
        }
        let (credential, key) = (state.join("credential.json"), ssh.join("id_test"));
        let open = folder.join("notes.txt");
        for file in [&credential, &key, &open] {
            std::fs::write(file, "x").unwrap();
        }
        let spellings = |path: &std::path::Path| {
            let meta = std::fs::metadata(path).unwrap();
            let path = path.display().to_string();
            [
                format!("/System/Volumes/Data{path}"),
                format!("/.vol/{}/{}", meta.dev(), meta.ino()),
                format!("/.nofollow{path}"),
                format!("/.resolve/0{path}"),
                path.to_uppercase(),
                path,
            ]
        };
        let protected = clean_protected_paths(&[state.display().to_string()]);
        let refused = |path: &str| {
            let command = ["cat".to_owned(), path.to_owned()];
            validate_read_only_command(&command, &protected).is_err()
        };
        for path in spellings(&credential).iter().chain(&spellings(&key)) {
            assert!(refused(path), "{path}");
        }
        for path in &spellings(&open) {
            assert!(!refused(path), "{path}");
        }
        assert!(refused("/var/db/dslocal/nodes/Default/users/demo.plist"));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
