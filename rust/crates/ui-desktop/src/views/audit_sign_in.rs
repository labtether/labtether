//! The words of the audit log for sign-ins.

use labtether_ui_state::{AuditLogItem, AuditOutcome};

use super::audit_words::{Words, say};

/// A sentence that depends on how somebody signed in, or on why they could not.
pub(super) fn sentence(entry: &AuditLogItem, who: &str) -> Option<String> {
    let why = entry.summary.as_str();
    let worked = entry.outcome == Some(AuditOutcome::Allowed);
    match entry.event.as_str() {
        "auth.login" if worked => {
            let with = ["a two-factor code", "a recovery code", "single sign-on"];
            let with = with.into_iter().find(|with| {
                let rest = why.strip_prefix("With ");
                rest.is_some_and(|rest| rest.starts_with(with))
            })?;
            Some(format!("{who} signed in with {with}"))
        }
        "auth.login" if why.starts_with("Wrong two-factor code") => {
            Some(format!("{who} typed a wrong two-factor code"))
        }
        "auth.login" if why.starts_with("Single sign-on from") => {
            Some(format!("{who} could not sign in with single sign-on"))
        }
        "auth.login.blocked" if why.contains("two-factor code") => {
            Some(format!("Too many wrong two-factor codes for {who}"))
        }
        // The summary is the name of the person it is about.
        "auth.user.created" if worked && why == who => {
            Some(format!("{who} got an account through single sign-on"))
        }
        "auth.user.sessions_revoked" if worked && why == who => {
            Some(format!("{who} ended their other sign-ins"))
        }
        // "anna is now operator." with the admin who did it, or "anna is now operator, as at
        // the provider."
        "auth.user.role_changed" if worked && !why.ends_with("as at the provider.") => {
            let (name, role) = why.trim_end_matches('.').rsplit_once(" is now ")?;
            let article = if role == "viewer" { "a" } else { "an" };
            Some(format!("{who} made {name} {article} {role}"))
        }
        "auth.user.role_changed" if !why.is_empty() => Some(why.trim_end_matches('.').to_owned()),
        _ => None,
    }
}

pub(super) fn words(event: &str) -> Option<Words> {
    Some(match event {
        "auth.password.changed" => say("changed their password", "change their password", ""),
        "auth.user.password_reset" => say(
            "set a new password for {}",
            "set a new password for {}",
            "a user",
        ),
        "auth.2fa.enabled" => say(
            "turned on two-factor sign-in",
            "turn on two-factor sign-in",
            "",
        ),
        "auth.2fa.disabled" => say(
            "turned off two-factor sign-in",
            "turn off two-factor sign-in",
            "",
        ),
        "auth.2fa.recovery_codes" => say("made new recovery codes", "make new recovery codes", ""),
        "auth.2fa.reset" => say(
            "reset two-factor sign-in of {}",
            "reset two-factor sign-in of {}",
            "a user",
        ),
        "auth.session.ended" => say("ended a sign-in", "end a sign-in", ""),
        "auth.user.sessions_revoked" => say(
            "ended the sign-ins of {}",
            "end the sign-ins of {}",
            "a user",
        ),
        "auth.user.role_changed" => say("got another role", "get another role", ""),
        "auth.sso.changed" => say("changed single sign-on", "change single sign-on", ""),
        _ => return None,
    })
}

/// Whether the summary of the event is the name of the person it is about.
pub(super) fn names_its_user(event: &str) -> bool {
    matches!(
        event,
        "auth.2fa.reset" | "auth.user.sessions_revoked" | "auth.user.password_reset"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: the log blames a wrong password when the password was right, which is the sign
    /// that somebody else knows it, or hides that a recovery code was used, or that somebody
    /// came in through the provider and was not added by an admin.
    #[test]
    fn the_log_tells_a_wrong_code_from_a_wrong_password() {
        let line = |event: &str, outcome, summary: &str| {
            let entry = AuditLogItem {
                id: "audit-1".to_owned(),
                timestamp_unix: 1,
                actor: "anna".to_owned(),
                event: event.to_owned(),
                target: "anna".to_owned(),
                outcome: Some(outcome),
                summary: summary.to_owned(),
            };
            sentence(&entry, "anna")
        };
        let (yes, no) = (AuditOutcome::Allowed, AuditOutcome::Denied);
        for (event, outcome, summary, expected) in [
            (
                "auth.login",
                yes,
                "With a recovery code. 7 left.",
                "anna signed in with a recovery code",
            ),
            (
                "auth.login",
                no,
                "Wrong two-factor code from 192.0.2.7.",
                "anna typed a wrong two-factor code",
            ),
            (
                "auth.login.blocked",
                no,
                "Too many wrong two-factor codes, the last from 192.0.2.7. Next try in 5 seconds.",
                "Too many wrong two-factor codes for anna",
            ),
            // Not "anna added the user anna": nobody let them in but the provider.
            (
                "auth.user.created",
                yes,
                "anna",
                "anna got an account through single sign-on",
            ),
            // An admin did it, and the log says who.
            (
                "auth.user.role_changed",
                yes,
                "vera is now operator.",
                "anna made vera an operator",
            ),
            (
                "auth.user.role_changed",
                yes,
                "anna is now viewer, as at the provider.",
                "anna is now viewer, as at the provider",
            ),
        ] {
            assert_eq!(line(event, outcome, summary).as_deref(), Some(expected));
        }
        assert_eq!(
            line("auth.login.blocked", no, "Too many wrong passwords."),
            None
        );
        assert_eq!(line("auth.login", yes, ""), None);
        assert_eq!(line("auth.user.created", yes, "vera"), None);
    }
}
