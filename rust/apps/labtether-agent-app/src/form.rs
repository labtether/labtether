//! What a person types to connect this device to a Hub, and what is wrong with it.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use url::{Host, Url};

const FINGERPRINT_DIGITS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub hub_url: String,
    pub token: String,
    pub fingerprint: String,
}

/// The same rules as the installer has, so that nobody types the password of an administrator
/// for a form that cannot work.
pub fn check(hub: &str, token: &str, fingerprint: &str) -> Result<Checked, &'static str> {
    let hub = hub.trim().trim_end_matches('/');
    if hub.is_empty() {
        return Err("Enter the address of the Hub.");
    }
    let url = Url::parse(hub).map_err(|_| "The address looks like https://192.0.2.10:8443.")?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err("The address must not contain a user name or password.");
    }
    let is_here = match url.host() {
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv6(_)) => false,
        None => return Err("The address looks like https://192.0.2.10:8443."),
    };
    match url.scheme() {
        "https" => {}
        "http" if is_here => {}
        _ => return Err("The address must start with https://."),
    }
    let token = token.trim();
    if token.is_empty() {
        return Err("Enter the token from Add device.");
    }
    if token.contains(|letter: char| letter.is_whitespace() || letter.is_control()) {
        return Err("The token must not contain spaces.");
    }
    let digits: String = fingerprint
        .chars()
        .filter(|letter| !letter.is_whitespace() && *letter != ':')
        .collect();
    let is_sha256 =
        digits.len() == FINGERPRINT_DIGITS && digits.chars().all(|it| it.is_ascii_hexdigit());
    if !digits.is_empty() && !is_sha256 {
        return Err("The fingerprint has 64 letters and digits.");
    }
    Ok(Checked {
        hub_url: hub.to_owned(),
        token: token.to_owned(),
        fingerprint: digits.to_ascii_lowercase(),
    })
}

/// The token on its way to the installer. The file is gone when this is dropped.
pub struct TokenFile(PathBuf);

impl TokenFile {
    /// `folder` belongs to this person alone.
    pub fn write(folder: &Path, token: &str) -> io::Result<Self> {
        let path = folder.join(format!("labtether-token-{}", std::process::id()));
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        let written = Self(path);
        file.write_all(token.as_bytes())?;
        Ok(written)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TokenFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRINT: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    /// Risk: a token goes over the network in the clear, or to a name hidden in the address.
    #[test]
    fn only_safe_addresses_pass() {
        for wrong in [
            "",
            "hub.example.com",
            "http://192.0.2.10:8443",
            "https://hub.example.com@192.0.2.66",
            "ftp://192.0.2.10",
        ] {
            assert!(check(wrong, "abc", "").is_err(), "{wrong}");
        }
        assert!(check("http://127.0.0.1:8080", "abc", "").is_ok());
        let checked = check(" https://192.0.2.10:8443/ ", " abc ", "").unwrap();
        assert_eq!(checked.hub_url, "https://192.0.2.10:8443");
        assert_eq!(checked.token, "abc");
    }

    /// Risk: the fingerprint is copied from the log with its spaces or colons and refused.
    #[test]
    fn a_fingerprint_may_have_spaces_and_colons() {
        let spaced: Vec<&str> = (0..16).map(|part| &PRINT[part * 4..part * 4 + 4]).collect();
        for written in [spaced.join(" "), spaced.join(":").to_uppercase()] {
            let checked = check("https://192.0.2.10:8443", "abc", &written).unwrap();
            assert_eq!(checked.fingerprint, PRINT);
        }
        assert!(check("https://192.0.2.10:8443", "abc", &PRINT[1..]).is_err());
    }

    /// Risk: the token stays on the disk after the installer has read it, or others can read it.
    #[test]
    fn the_token_file_is_private_and_goes_away() {
        let folder = std::env::temp_dir();
        let file = TokenFile::write(&folder, "abc").unwrap();
        let path = file.path().to_owned();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "abc");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0);
        }
        drop(file);
        assert!(!path.exists());
    }
}
