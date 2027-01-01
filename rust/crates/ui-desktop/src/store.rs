//! Remembers the Hub between starts.
//!
//! The address and certificate go into a small file. The API token goes into the keychain of
//! the system. Only when there is none, as on a Linux desktop without a Secret Service, it goes
//! into a second file that no other user can read.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use gpui::{AppContext, AsyncApp};
use serde::{Deserialize, Serialize};

use crate::appearance::Appearance;

const KEYCHAIN_USER: &str = "api-token";

/// The Hub a person set up in the app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedHub {
    pub hub_url: String,
    pub require_pq: bool,
    /// Who the saved token belongs to. `None` for an API token.
    #[serde(default)]
    pub username: Option<String>,
    /// That person signs in with single sign-on.
    #[serde(default)]
    pub single_sign_on: bool,
    #[serde(default)]
    pub ca_pem: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct TokenFile {
    hub_url: String,
    api_token: String,
}

/// The folder that holds what the app remembers.
#[derive(Debug, Clone)]
pub struct HubStore {
    folder: PathBuf,
}

impl HubStore {
    /// The app's folder in the settings of the person who is signed in to this computer.
    pub fn for_this_user() -> Option<Self> {
        let from = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let folder = if cfg!(target_os = "macos") {
            from("HOME")?.join("Library/Application Support/LabTether")
        } else if cfg!(target_os = "windows") {
            from("APPDATA")?.join("LabTether")
        } else {
            from("XDG_CONFIG_HOME")
                .filter(|path| path.is_absolute())
                .or_else(|| Some(from("HOME")?.join(".config")))?
                .join("labtether")
        };
        Some(Self::in_folder(folder))
    }

    pub fn in_folder(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    pub fn load(&self) -> Option<SavedHub> {
        serde_json::from_slice(&fs::read(self.hub_file()).ok()?).ok()
    }

    /// The theme that a person chose, or that of the system.
    pub(crate) fn load_appearance(&self) -> Appearance {
        let word = fs::read_to_string(self.appearance_file());
        word.map_or(Appearance::System, |word| Appearance::parse(&word))
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn save_appearance(&self, appearance: Appearance) {
        // Without the file the app follows the system, which is no reason to stop a person.
        let _ = write_private(&self.appearance_file(), appearance.word().as_bytes());
    }

    /// Reads the token of the Hub at `hub_url`. It is never the token of another Hub.
    pub(crate) async fn load_token(&self, hub_url: &str, cx: &mut AsyncApp) -> Option<String> {
        // The file only exists when there was no keychain, and asking for one can take long.
        let (store, url) = (self.clone(), hub_url.to_owned());
        let file = cx.background_spawn(async move { store.token_from_file(&url) });
        if let Some(token) = file.await {
            return Some(token);
        }
        let read = cx.update(|cx| cx.read_credentials(&keychain_name(hub_url)));
        let (_, secret) = read.await.ok()??;
        String::from_utf8(secret).ok()
    }

    /// Saves the Hub and its token. `false` when the token could not be kept.
    pub(crate) async fn save(
        &self,
        hub: &SavedHub,
        token: Option<&str>,
        cx: &mut AsyncApp,
    ) -> io::Result<bool> {
        let store = self.clone();
        let hub_to_write = hub.clone();
        let previous = cx
            .background_spawn(async move {
                let prev = store.load().map(|saved| saved.hub_url);
                let bytes = serde_json::to_vec_pretty(&hub_to_write)?;
                write_private(&store.hub_file(), &bytes)?;
                io::Result::Ok(prev)
            })
            .await?;
        if let Some(old_url) = previous.filter(|url| *url != hub.hub_url) {
            let removed = cx.update(|cx| cx.delete_credentials(&keychain_name(&old_url)));
            let _ = removed.await;
        }
        let Some(token) = token else {
            let token_file = self.token_file();
            cx.background_spawn(async move {
                let _ = fs::remove_file(token_file);
            })
            .await;
            let removed = cx.update(|cx| cx.delete_credentials(&keychain_name(&hub.hub_url)));
            let _ = removed.await;
            return Ok(true);
        };
        let write = cx.update(|cx| {
            cx.write_credentials(
                &keychain_name(&hub.hub_url),
                KEYCHAIN_USER,
                token.as_bytes(),
            )
        });
        if write.await.is_ok() {
            let token_file = self.token_file();
            cx.background_spawn(async move {
                let _ = fs::remove_file(token_file);
            })
            .await;
            return Ok(true);
        }
        if cfg!(unix) {
            let store = self.clone();
            let hub_url = hub.hub_url.clone();
            let token = token.to_owned();
            return Ok(cx
                .background_spawn(async move { store.token_to_file(&hub_url, &token).is_ok() })
                .await);
        }
        Ok(false)
    }

    fn token_to_file(&self, hub_url: &str, token: &str) -> io::Result<()> {
        let content = TokenFile {
            hub_url: hub_url.to_owned(),
            api_token: token.to_owned(),
        };
        write_private(&self.token_file(), &serde_json::to_vec(&content)?)
    }

    fn token_from_file(&self, hub_url: &str) -> Option<String> {
        let saved: TokenFile = serde_json::from_slice(&fs::read(self.token_file()).ok()?).ok()?;
        (saved.hub_url == hub_url).then_some(saved.api_token)
    }

    fn hub_file(&self) -> PathBuf {
        self.folder.join("desktop.json")
    }

    fn appearance_file(&self) -> PathBuf {
        self.folder.join("appearance")
    }

    fn token_file(&self) -> PathBuf {
        self.folder.join("api-token.json")
    }
}

fn keychain_name(hub_url: &str) -> String {
    format!("labtether-desktop:{hub_url}")
}

/// Replaces a file in one step. On Unix nobody else can read it, not even for a moment.
fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        create_private_folder(folder)?;
    }
    let draft = path.with_extension("new");
    let _ = fs::remove_file(&draft);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    {
        // Closed at the end of the block: Windows does not replace a file with an open one.
        let mut file = options.open(&draft)?;
        file.write_all(content)?;
        file.sync_all()?;
    }
    fs::rename(&draft, path)
}

fn create_private_folder(folder: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

#[cfg(test)]
mod tests {
    use super::{Appearance, HubStore, SavedHub, write_private};

    /// Risk: the app forgets the theme a person chose, or does not start with a damaged file.
    #[test]
    fn the_chosen_theme_is_there_after_a_restart() {
        let folder = std::env::temp_dir().join(format!("labtether-theme-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let store = HubStore::in_folder(&folder);
        assert_eq!(store.load_appearance(), Appearance::System);
        for chosen in [Appearance::Light, Appearance::Dark, Appearance::System] {
            store.save_appearance(chosen);
            assert_eq!(store.load_appearance(), chosen);
        }
        std::fs::write(store.appearance_file(), [0xFF, 0x00]).unwrap();
        assert_eq!(store.load_appearance(), Appearance::System);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// Risk: another user of the computer reads the API token, or the token of the old Hub is
    /// sent to a new one.
    #[cfg(unix)]
    #[test]
    fn the_token_file_is_private_and_bound_to_its_hub() {
        use std::os::unix::fs::PermissionsExt;

        let folder = std::env::temp_dir().join(format!("labtether-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let store = HubStore::in_folder(&folder);
        let hub = SavedHub {
            hub_url: "https://hub01:8443".to_owned(),
            require_pq: true,
            username: None,
            single_sign_on: false,
            ca_pem: None,
        };
        write_private(&store.hub_file(), &serde_json::to_vec(&hub).unwrap()).unwrap();
        store.token_to_file(&hub.hub_url, "secret").unwrap();
        store.token_to_file(&hub.hub_url, "changed").unwrap();

        let mode = std::fs::metadata(store.token_file())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(store.load(), Some(hub));
        assert_eq!(
            store.token_from_file("https://hub01:8443").as_deref(),
            Some("changed")
        );
        assert_eq!(store.token_from_file("https://hub02:8443"), None);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
