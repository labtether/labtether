//! Single sign-on in a browser. The page itself goes to the provider and is loaded again when
//! the person comes back, so the proof waits for it in the storage of this tab.
//!
//! The proof is worth nothing without the code that the provider gives out for it, and it is
//! gone from the storage before the Hub sees it. The session never gets there: it is a cookie.

use serde::{Deserialize, Serialize};
use url::{Url, form_urlencoded};
use wasm_bindgen::JsValue;
use web_sys::Storage;

use crate::people::SignedIn;
use crate::sso::{Proof, SsoStarted, WEB_REDIRECT_PATH, is_safe_page};
use crate::{ClientError, HubClient};

const KEPT: &str = "labtether-sign-in";

#[derive(Serialize, Deserialize)]
struct Kept {
    started: SsoStarted,
    proof: String,
    /// The page that the person wanted to see.
    page: String,
}

/// Why nobody is signed in after a visit to the provider.
#[derive(Debug)]
pub enum NoSignIn {
    /// The provider's word for it, such as `access_denied`.
    Provider(String),
    /// The answer belongs to another sign-in, or to none.
    Unknown,
    Hub(ClientError),
}

/// A visit to the provider that ended.
#[derive(Debug)]
pub struct CameBack {
    pub result: Result<SignedIn, NoSignIn>,
    /// The page that the person wanted to see.
    pub page: String,
}

fn storage() -> Option<Storage> {
    web_sys::window()?.session_storage().ok()?
}

fn no_browser(_: JsValue) -> ClientError {
    ClientError::Transport("the browser refused".to_owned())
}

impl HubClient {
    fn web_redirect(&self) -> String {
        let origin = self.base_url.origin().ascii_serialization();
        format!("{origin}{WEB_REDIRECT_PATH}")
    }

    /// Goes to the sign-in page of the provider. `page` is where the person comes back to.
    pub async fn leave_for_sso(&self, page: &str) -> Result<(), ClientError> {
        let missing = || no_browser(JsValue::NULL);
        let proof = Proof::new().ok_or_else(missing)?;
        let started = self.start_sso(&self.web_redirect(), &proof).await?;
        if !is_safe_page(&started.auth_url) {
            let message = "the sign-in page of the provider is not encrypted".to_owned();
            return Err(ClientError::InvalidUrl(message));
        }
        let address = started.auth_url.clone();
        let kept = Kept {
            started,
            proof: proof.as_text().to_owned(),
            page: page.to_owned(),
        };
        let kept = serde_json::to_string(&kept)?;
        let storage = storage().ok_or_else(missing)?;
        storage.set_item(KEPT, &kept).map_err(no_browser)?;
        let window = web_sys::window().ok_or_else(missing)?;
        window.location().assign(&address).map_err(no_browser)
    }

    /// Ends the sign-in that `address` belongs to. `None` when it is not the address where the
    /// provider sends people. Works once for each visit.
    pub async fn come_back_from_sso(&self, address: &str) -> Option<CameBack> {
        let address = Url::parse(address).ok()?;
        if address.path() != WEB_REDIRECT_PATH {
            return None;
        }
        let kept = storage().and_then(|storage| {
            let kept = storage.get_item(KEPT).ok()?;
            let _ = storage.remove_item(KEPT);
            serde_json::from_str::<Kept>(&kept?).ok()
        });
        let page = kept.as_ref().map(|kept| kept.page.clone());
        Some(CameBack {
            page: page.unwrap_or_else(|| "/".to_owned()),
            result: self.exchange_code(&address, kept).await,
        })
    }

    async fn exchange_code(&self, address: &Url, kept: Option<Kept>) -> Result<SignedIn, NoSignIn> {
        let part = |name: &str| {
            let query = address.query().unwrap_or_default();
            let mut parts = form_urlencoded::parse(query.as_bytes());
            let found = parts.find(|(known, _)| known == name)?;
            Some(found.1.into_owned()).filter(|text| !text.is_empty())
        };
        let kept = kept
            .filter(|kept| part("state").as_ref() == Some(&kept.started.state))
            .ok_or(NoSignIn::Unknown)?;
        if let Some(why) = part("error") {
            return Err(NoSignIn::Provider(why));
        }
        let code = part("code").ok_or(NoSignIn::Unknown)?;
        let proof = Proof::from_text(kept.proof);
        self.finish_sso(&kept.started, &self.web_redirect(), &code, &proof)
            .await
            .map_err(NoSignIn::Hub)
    }
}
