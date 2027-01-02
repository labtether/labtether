//! The forms for an account that exists: a new password, and another role.

use std::fmt;

use super::{Field, FieldSpec, FormError, Role, request, spec};
use crate::hub_action::Target;
use crate::{DesktopState, UserItem};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountForm {
    /// Of the person who uses the app.
    OwnPassword,
    /// For somebody who forgot theirs.
    PasswordOf {
        user: Target,
        two_factor: bool,
    },
    RoleOf {
        user: Target,
        role: Role,
    },
}

impl AccountForm {
    pub fn password_of(user: &UserItem) -> Self {
        Self::PasswordOf {
            user: Target::new(&*user.id, &*user.username),
            two_factor: user.two_factor,
        }
    }

    /// Opens with the role that the person has now.
    pub fn role_of(user: &UserItem) -> Self {
        let now = Role::ALL.into_iter().find(|role| role.slug() == user.role);
        Self::RoleOf {
            user: Target::new(&*user.id, &*user.username),
            role: now.unwrap_or_default(),
        }
    }

    pub(super) fn title(&self) -> String {
        match self {
            Self::OwnPassword => "Change password".to_owned(),
            Self::PasswordOf { user, .. } => format!("Set password for {user}"),
            Self::RoleOf { user, .. } => format!("Change role of {user}"),
        }
    }

    pub(super) fn fields(&self) -> Vec<FieldSpec> {
        let new = spec(Field::Password, "New password, 8 characters or more", "");
        let again = spec(Field::PasswordAgain, "New password again", "");
        match self {
            Self::OwnPassword => vec![
                spec(Field::CurrentPassword, "Current password", ""),
                new,
                again,
            ],
            Self::PasswordOf { .. } => vec![new, again],
            Self::RoleOf { .. } => Vec::new(),
        }
    }

    pub(super) const fn submit_label(&self) -> &'static str {
        match self {
            Self::OwnPassword => "Change password",
            Self::PasswordOf { .. } => "Set password",
            Self::RoleOf { .. } => "Save",
        }
    }

    /// What else happens, below the fields.
    pub fn effect(&self) -> String {
        match self {
            Self::OwnPassword => "Your other sign-ins end.".to_owned(),
            Self::PasswordOf {
                user,
                two_factor: true,
            } => format!("All sign-ins of {user} end. Two-factor sign-in stays on."),
            Self::PasswordOf { user, .. } => format!("All sign-ins of {user} end."),
            Self::RoleOf { role, .. } => role.meaning().to_owned(),
        }
    }

    pub(super) fn request(
        &self,
        typed: impl Fn(Field) -> String,
    ) -> Result<AccountRequest, FormError> {
        Ok(match self {
            Self::OwnPassword => {
                let current = typed(Field::CurrentPassword);
                if current.is_empty() {
                    let missing = "Enter your current password.";
                    return Err(FormError::at(Field::CurrentPassword, missing));
                }
                AccountRequest::ChangePassword {
                    current,
                    new: request::password(&typed)?,
                }
            }
            Self::PasswordOf { user, .. } => AccountRequest::SetPassword {
                user: user.clone(),
                new: request::password(&typed)?,
            },
            Self::RoleOf { user, role } => AccountRequest::SetRole {
                user: user.clone(),
                role: *role,
            },
        })
    }

    /// Where a refusal belongs. `field` is the Hub's own name for it.
    pub fn place_of(field: &str) -> Option<Field> {
        match field {
            "current_password" => Some(Field::CurrentPassword),
            "new_password" | "password" => Some(Field::Password),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum AccountRequest {
    ChangePassword { current: String, new: String },
    SetPassword { user: Target, new: String },
    SetRole { user: Target, role: Role },
}

impl fmt::Debug for AccountRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ChangePassword { .. } => f.write_str("ChangePassword"),
            Self::SetPassword { user, .. } => write!(f, "SetPassword({})", user.id),
            Self::SetRole { user, role } => write!(f, "SetRole({}, {role:?})", user.id),
        }
    }
}

impl AccountRequest {
    pub(super) fn done_message(&self) -> String {
        match self {
            Self::ChangePassword { .. } => "Password changed.".to_owned(),
            Self::SetPassword { user, .. } => format!("{user} has a new password."),
            Self::SetRole { user, role } => {
                let role = match role {
                    Role::Viewer => "a viewer",
                    Role::Operator => "an operator",
                    Role::Admin => "an admin",
                };
                format!("{user} is now {role}.")
            }
        }
    }
}

/// Whether to show the controls. The Hub has the last word.
impl DesktopState {
    /// A person changes their own password on the Security page, with the current one.
    pub fn may_set_password_of(&self, user: &UserItem) -> bool {
        let is_me = self.rights.as_ref().is_some_and(|me| me.user_id == user.id);
        self.is_full_admin() && !is_me && !user.uses_sso()
    }

    pub fn may_change_role_of(&self, user: &UserItem) -> bool {
        let is_last_admin = user.role == Role::Admin.slug() && self.admin.is_last_admin(&user.id);
        self.may_set_password_of(user) && !is_last_admin
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Rights, SignInKind};

    /// Risk: a typing mistake locks a person out, or a password ends up in a log.
    #[test]
    fn a_new_password_is_checked_first_and_never_printed() {
        let ask = |current: &'static str, new: &'static str, again: &'static str| {
            AccountForm::OwnPassword.request(|field| {
                match field {
                    Field::CurrentPassword => current,
                    Field::Password => new,
                    _ => again,
                }
                .to_owned()
            })
        };
        for (current, new, again, wrong) in [
            ("", "correct horse", "correct horse", Field::CurrentPassword),
            ("old one", "short", "short", Field::Password),
            (
                "old one",
                "correct horse",
                "correct hose",
                Field::PasswordAgain,
            ),
        ] {
            let refused = ask(current, new, again).unwrap_err();
            assert_eq!(refused.field, Some(wrong));
        }
        let sent = ask("old one", "correct horse", "correct horse").expect("accepted");
        assert_eq!(format!("{sent:?}"), "ChangePassword");
        let set = AccountRequest::SetPassword {
            user: Target::new("usr_1", "anna"),
            new: "correct horse".to_owned(),
        };
        assert_eq!(format!("{set:?}"), "SetPassword(usr_1)");
    }

    /// Risk: the app offers a change that the Hub always refuses, or hides the way back for
    /// somebody who forgot their password.
    #[test]
    fn the_controls_show_only_where_the_hub_accepts_them() {
        let user = |id: &str, role: &str, sign_in: &str| UserItem {
            id: id.to_owned(),
            username: id.to_owned(),
            role: role.to_owned(),
            sign_in: sign_in.to_owned(),
            created_unix: None,
            disabled: false,
            no_password: false,
            two_factor: false,
        };
        let me = user("me", "admin", "local");
        let anna = user("anna", "operator", "local");
        let vera = user("vera", "operator", "oidc");
        let mut state = DesktopState::default();
        state
            .admin
            .set_users(vec![me.clone(), anna.clone(), vera.clone()]);
        let rights = |kind, role: &str| {
            Some(Rights {
                user_id: "me".to_owned(),
                role: role.to_owned(),
                kind,
                scopes: Vec::new(),
            })
        };
        state.rights = rights(SignInKind::Person, "admin");
        let shown = |state: &DesktopState, user| {
            (
                state.may_set_password_of(user),
                state.may_change_role_of(user),
            )
        };
        assert_eq!(shown(&state, &me), (false, false));
        assert_eq!(shown(&state, &anna), (true, true));
        assert_eq!(shown(&state, &vera), (false, false));
        state.rights = rights(SignInKind::Person, "operator");
        assert_eq!(shown(&state, &anna), (false, false));
        // With the Hub token, also the last admin gets a new password, but no other role.
        state.rights = rights(SignInKind::HubToken, "admin");
        if let Some(rights) = &mut state.rights {
            rights.user_id = "api-token".to_owned();
        }
        assert_eq!(shown(&state, &me), (true, false));
    }
}
