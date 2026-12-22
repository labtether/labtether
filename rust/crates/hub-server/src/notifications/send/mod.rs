//! Hands one message to the server of a channel and says whether that server took it.

mod chat;
mod connection;
mod smtp;

use labtether_client_core::notifications::{ChannelKind, ChannelSettings};
use labtether_hub_core::notifications::Text;

pub(super) use connection::check_ca;
pub(super) use smtp::usual_port;

/// Where a message goes. The secret is the password, the token or the Slack address.
#[derive(Clone)]
pub(super) struct Destination {
    pub kind: ChannelKind,
    pub settings: ChannelSettings,
    pub secret: String,
}

/// What goes there.
#[derive(Debug, Clone)]
pub(super) struct Post {
    /// The same for every try, so that a mail program shows a message once.
    pub id: String,
    pub text: Text,
    /// The address of the Hub as people enter it.
    pub link: Option<String>,
}

/// Why the message did not arrive, as a sentence for the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SendError {
    pub error: String,
    /// The server or its certificate is not right, so trying again soon does not help.
    pub refused: bool,
}

impl SendError {
    pub fn refused(error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            refused: true,
        }
    }

    /// It may work the next time.
    pub fn for_now(error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            refused: false,
        }
    }

    pub fn no_answer(host: &str) -> Self {
        Self::for_now(format!("No answer from {host}."))
    }
}

/// Returns `Ok` only when the server said that it has the message.
pub(super) async fn send(to: &Destination, post: &Post) -> Result<(), SendError> {
    match to.kind {
        ChannelKind::Email => smtp::send(to, post).await,
        ChannelKind::Ntfy => chat::ntfy(to, post).await,
        ChannelKind::Gotify => chat::gotify(to, post).await,
        ChannelKind::Slack => chat::slack(to, post).await,
        // Phones have their own way, see `phones`.
        ChannelKind::Phone => Err(SendError::refused("No iPhone has signed up.")),
    }
}

/// What a server said about an error, without line breaks and not longer than a line.
fn quoted(said: &str) -> String {
    let spaces = |c: char| if c.is_control() { ' ' } else { c };
    let said: String = said.trim().chars().map(spaces).take(160).collect();
    said
}

/// The longest start of `text` that fits into `bytes`.
fn shortened(text: &str, bytes: usize) -> &str {
    &text[..text.floor_char_boundary(bytes)]
}
