//! The key that encrypts saved credentials, such as the client keys of Docker hosts
//! and the secrets of webhooks.
//!
//! `LABTETHER_ENCRYPTION_KEY` wins. Without it the Hub makes a key on its first start and
//! keeps it in its data folder. An existing key file is never written to, and no key is
//! made while the database holds credentials that a lost key encrypted.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use aws_lc_rs::rand;
use data_encoding::{BASE64, HEXLOWER};
use labtether_hub_server::AppState;
use labtether_hub_server::data_key::{DataKey, VARIABLE};

use crate::env_bootstrap::non_empty_env_with;

const FILE_NAME: &str = "encryption.key";

/// Gives the Hub its key before it loads what the database holds. `Err` means that the
/// database did not answer. A missing or wrong key does not stop the Hub.
pub async fn prepare(
    state: &AppState,
    get: &impl Fn(&str) -> Option<String>,
) -> Result<(), String> {
    let saved = state.has_encrypted_credentials().await;
    let saved = saved.map_err(|err| format!("failed to look for saved credentials: {err}"))?;
    let (key, note) = find_or_make(get, saved);
    if let Some(note) = note {
        eprintln!("labtether-hub: {note}");
    }
    state.key().set(key);
    Ok(())
}

/// Returns the key and a line for the log, which never holds the key.
pub fn find_or_make(
    get: &impl Fn(&str) -> Option<String>,
    has_saved_credentials: bool,
) -> (DataKey, Option<String>) {
    if let Some(given) = non_empty_env_with(get, VARIABLE) {
        let key = DataKey::parse(&given);
        let note = matches!(key, DataKey::Invalid)
            .then(|| format!("{VARIABLE} is not used: it must be 32 bytes in base64."));
        return (key, note);
    }
    let path = key_path(get);
    match read(&path) {
        Ok(key) => {
            let note = matches!(key, DataKey::Invalid).then(|| {
                format!(
                    "The encryption key in {} is not used: it must be 32 bytes in base64. Put the right file back, or set {VARIABLE}. The Hub does not change this file.",
                    path.display()
                )
            });
            (key, note)
        }
        Err(err) if err.kind() != io::ErrorKind::NotFound => (
            DataKey::Invalid,
            Some(format!(
                "The encryption key in {} cannot be read: {err}. The Hub does not change this file.",
                path.display()
            )),
        ),
        Err(_) if has_saved_credentials => (
            DataKey::Missing,
            Some(format!(
                "The database holds encrypted credentials, but the key for them is missing. Put {} back from a backup, or set {VARIABLE}. The Hub does not make a new key.",
                path.display()
            )),
        ),
        Err(_) => match make(&path) {
            Ok(key) => (
                key,
                Some(format!(
                    "Made the encryption key {}. Keep a copy with your backups.",
                    path.display()
                )),
            ),
            Err(err) => (
                DataKey::Missing,
                Some(format!(
                    "No encryption key: {} cannot be written: {err}. Docker hosts with a client key, webhooks with a secret, two-factor sign-in and a single sign-on secret cannot be added.",
                    path.display()
                )),
            ),
        },
    }
}

/// Where the Hub keeps files of its own.
pub(crate) fn data_folder(get: &impl Fn(&str) -> Option<String>) -> PathBuf {
    let folder = non_empty_env_with(get, "LABTETHER_DATA_DIR");
    folder.unwrap_or_else(|| "/data".into()).into()
}

fn key_path(get: &impl Fn(&str) -> Option<String>) -> PathBuf {
    data_folder(get).join(FILE_NAME)
}

fn read(path: &Path) -> io::Result<DataKey> {
    let text = fs::read(path)?;
    Ok(match std::str::from_utf8(&text) {
        // An empty file must not look like a key that was never made.
        Ok(text) if !text.trim().is_empty() => DataKey::parse(text),
        _ => DataKey::Invalid,
    })
}

/// Writes a new key under another name first, so a stop halfway leaves no broken key.
/// The last step fails when a key appeared in the meantime; then that key counts.
fn make(path: &Path) -> io::Result<DataKey> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let no_random = |_| io::Error::other("no random numbers");
    let (mut bytes, mut suffix) = ([0_u8; 32], [0_u8; 8]);
    rand::fill(&mut bytes).map_err(no_random)?;
    rand::fill(&mut suffix).map_err(no_random)?;
    let text = BASE64.encode(&bytes);
    let draft = path.with_extension(format!("new-{}", HEXLOWER.encode(&suffix)));
    let written = write_private(&draft, &text);
    let placed = written.and_then(|()| match fs::hard_link(&draft, path) {
        Err(err) if err.kind() != io::ErrorKind::AlreadyExists => write_private(path, &text),
        placed => placed,
    });
    let _ = fs::remove_file(&draft);
    match placed {
        Ok(()) => {
            // Some network folders cannot do this, and the key itself is on disk already.
            #[cfg(unix)]
            if let Some(folder) = path.parent().and_then(|folder| File::open(folder).ok()) {
                let _ = folder.sync_all();
            }
            Ok(DataKey::parse(&text))
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => read(path),
        Err(err) => Err(err),
    }
}

/// Never opens a file that exists.
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file: File = options.open(path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn look(folder: &Path, given: &str, saved: bool) -> (DataKey, String) {
        let env = HashMap::from([
            ("LABTETHER_DATA_DIR", folder.display().to_string()),
            (VARIABLE, given.to_owned()),
        ]);
        let (key, note) = find_or_make(&|name| env.get(name).cloned(), saved);
        (key, note.unwrap_or_default())
    }

    /// Risk: a restart, a lost file or a wrong file gives the Hub another key, and every
    /// saved credential is lost; or the key can be read by others or in the log.
    #[test]
    fn the_first_key_is_kept_and_never_replaced() {
        let folder = std::env::temp_dir().join(format!("lt-hub-key-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join(FILE_NAME);

        let (first, note) = look(&folder, "", false);
        let sealed = first.seal("docker-host", "docker01", "secret").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(note.contains("encryption.key") && !note.contains(&text));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "no draft left");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let opens = |key: &DataKey| key.open("docker-host", "docker01", &sealed).is_some();
        let (again, note) = look(&folder, "", true);
        assert!(opens(&again) && note.is_empty(), "{note}");

        // A given key wins, and the file stays.
        let (given, _) = look(&folder, &BASE64.encode(&[7; 32]), true);
        assert!(matches!(given, DataKey::Ready(_)) && !opens(&given));
        assert_eq!(fs::read_to_string(&path).unwrap(), text);

        fs::remove_file(&path).unwrap();
        let (lost, note) = look(&folder, "", true);
        assert!(matches!(lost, DataKey::Missing) && note.contains("is missing"));
        assert!(
            !path.exists(),
            "a new key would hide that the old one is lost"
        );
        for broken in ["", "not a key"] {
            fs::write(&path, broken).unwrap();
            let (key, note) = look(&folder, "", false);
            assert!(matches!(key, DataKey::Invalid) && note.contains("is not used"));
            assert_eq!(fs::read_to_string(&path).unwrap(), broken);
        }
        fs::remove_file(&path).unwrap();
        let blocked = folder.join("a-file");
        fs::write(&blocked, "").unwrap();
        let (key, note) = look(&blocked, "", false);
        assert!(!matches!(key, DataKey::Ready(_)) && note.contains("cannot be"));
        fs::remove_dir_all(&folder).unwrap();
    }
}
