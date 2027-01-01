//! What a person changes about sign-ins with a click, with the words that go with it.

use crate::confirmation::Confirmation;
use crate::hub_action::Target;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInAction {
    /// The target is called by the time the sign-in began.
    End(Target),
    /// All of this person but the one of this app.
    EndOthers(Target),
    /// All of another person.
    EndAllOf(Target),
    /// For a person who lost the app and the recovery codes.
    ResetTwoFactor(Target),
}

impl SignInAction {
    pub(crate) const fn label(&self) -> &'static str {
        match self {
            Self::End(_) => "End",
            Self::EndOthers(_) => "End all others",
            Self::EndAllOf(_) => "Sign out everywhere",
            Self::ResetTwoFactor(_) => "Reset two-factor sign-in",
        }
    }

    pub(crate) const fn busy_label(&self) -> &'static str {
        match self {
            Self::ResetTwoFactor(_) => "Resetting",
            _ => "Ending",
        }
    }

    pub(crate) fn confirmation(&self) -> Confirmation {
        let (title, body) = match self {
            Self::End(target) => (format!("End the sign-in from {target}?"), None),
            Self::EndOthers(_) => (
                "End all other sign-ins?".to_owned(),
                Some("This app stays signed in."),
            ),
            Self::EndAllOf(target) => (
                format!("Sign {target} out everywhere?"),
                Some("They can sign in again. Their API keys keep working."),
            ),
            Self::ResetTwoFactor(target) => (
                format!("Reset two-factor sign-in of {target}?"),
                Some("They sign in with only their password until they set it up again."),
            ),
        };
        Confirmation { title, body }
    }

    pub(crate) fn done_message(&self) -> String {
        match self {
            Self::End(target) => format!("Ended the sign-in from {target}."),
            Self::EndOthers(_) => "Ended all other sign-ins.".to_owned(),
            Self::EndAllOf(target) => format!("Signed {target} out everywhere."),
            Self::ResetTwoFactor(target) => {
                format!("Two-factor sign-in of {target} is off.")
            }
        }
    }

    pub(crate) fn failed_message(&self) -> String {
        match self {
            Self::End(target) => format!("Could not end the sign-in from {target}."),
            Self::EndOthers(_) => "Could not end the other sign-ins.".to_owned(),
            Self::EndAllOf(target) => format!("Could not sign {target} out."),
            Self::ResetTwoFactor(target) => {
                format!("Could not reset two-factor sign-in of {target}.")
            }
        }
    }

    pub const fn target(&self) -> &Target {
        match self {
            Self::End(target)
            | Self::EndOthers(target)
            | Self::EndAllOf(target)
            | Self::ResetTwoFactor(target) => target,
        }
    }

    /// Whether it changes the person's own account, not that of somebody else.
    pub(crate) const fn is_own(&self) -> bool {
        matches!(self, Self::End(_) | Self::EndOthers(_))
    }
}
