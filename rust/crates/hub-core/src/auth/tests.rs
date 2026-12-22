//! Unit tests covering password hashing, lockouts, sessions, API key scopes, and RBAC.

use labtether_hub_db::unix_now;

use super::{
    AuthError, AuthMethod, AuthService, DEFAULT_SESSION_TTL_SECS, HUB_KEY_OWNER_ID,
    PBKDF2_ITERATIONS, PasswordHash, Permission, Role, UserRecord, extract_api_key_prefix,
    is_api_key_format, scope_allows, validate_scopes,
};

/// Risk: weak hashing, reused salts, or broken verification could expose passwords or lock out
/// valid accounts while admitting wrong passwords.
#[test]
fn password_hash_uses_salted_pbkdf2_and_rejects_wrong_password() {
    let hash_a = PasswordHash::hash_password("correct-horse-battery").expect("hash a");
    let hash_b = PasswordHash::hash_password("correct-horse-battery").expect("hash b");
    assert_ne!(hash_a.as_str(), hash_b.as_str(), "random salt must differ");
    assert!(
        hash_a
            .as_str()
            .starts_with(&format!("pbkdf2-sha256${PBKDF2_ITERATIONS}$"))
    );
    assert!(
        !format!("{hash_a:?}").contains(hash_a.as_str()),
        "debug output must redact hash"
    );

    assert!(hash_a.verify_password("correct-horse-battery"));
    assert!(!hash_a.verify_password("wrong-password"));
    assert!(!hash_a.verify_password(""));

    let parsed = PasswordHash::parse(hash_a.as_str()).expect("parse valid hash");
    assert!(parsed.verify_password("correct-horse-battery"));

    // Downgraded iteration counts must be rejected when parsing stored hashes.
    let downgraded = hash_a
        .as_str()
        .replacen(&format!("${PBKDF2_ITERATIONS}$"), "$1000$", 1);
    assert_eq!(
        PasswordHash::parse(&downgraded),
        Err(AuthError::InvalidPasswordHash)
    );
    assert_eq!(
        PasswordHash::hash_password(""),
        Err(AuthError::InvalidPassword("must not be empty"))
    );
}

/// Risk: disabling an account could leave password login, existing sessions, or API keys usable.
#[test]
fn disabled_user_is_locked_out_of_login_sessions_and_api_keys() {
    let svc = AuthService::new();
    let user = svc
        .create_user(
            "Ops-One",
            "Operations User",
            Role::Operator,
            "passphrase-123",
        )
        .expect("create user");
    assert_eq!(user.username, "ops-one");

    assert_eq!(
        svc.create_user("ops-one", "Duplicate", Role::Viewer, "passphrase-456"),
        Err(AuthError::UsernameExists("ops-one".to_owned()))
    );
    assert_eq!(
        svc.authenticate_password("unknown-user", "passphrase-123", DEFAULT_SESSION_TTL_SECS),
        Err(AuthError::InvalidCredentials)
    );
    assert_eq!(
        svc.authenticate_password("ops-one", "bad-pass", DEFAULT_SESSION_TTL_SECS),
        Err(AuthError::InvalidCredentials)
    );

    let (token, session) = svc
        .authenticate_password("ops-one", "passphrase-123", DEFAULT_SESSION_TTL_SECS)
        .expect("login");
    assert_ne!(token, session.token_hash);

    let (key, key_rec) = svc
        .create_api_key(
            &user.id,
            "cli-key",
            Role::Admin,
            vec!["assets:read".to_owned()],
            None,
        )
        .expect("create key");
    assert_eq!(key_rec.last_used_unix, None);

    svc.set_user_disabled(&user.id, true).expect("disable user");

    // Wrong password for a disabled account must still report InvalidCredentials.
    assert_eq!(
        svc.authenticate_password("ops-one", "bad-pass", DEFAULT_SESSION_TTL_SECS),
        Err(AuthError::InvalidCredentials)
    );
    assert_eq!(
        svc.authenticate_password("ops-one", "passphrase-123", DEFAULT_SESSION_TTL_SECS),
        Err(AuthError::UserDisabled)
    );
    assert_eq!(svc.validate_session(&token), Err(AuthError::UserDisabled));
    assert_eq!(svc.validate_api_key(&key), Err(AuthError::UserDisabled));
    assert_eq!(
        svc.create_api_key(
            &user.id,
            "blocked",
            Role::Admin,
            vec!["assets:read".to_owned()],
            None
        ),
        Err(AuthError::UserDisabled)
    );

    // Re-enabling must not resurrect sessions revoked when the user was disabled.
    svc.set_user_disabled(&user.id, false).expect("re-enable");
    assert_eq!(svc.validate_session(&token), Err(AuthError::SessionRevoked));
    let key_principal = svc.validate_api_key(&key).expect("api key usable again");
    assert_eq!(key_principal.auth_method, AuthMethod::ApiKey);
}

/// Risk: expired or revoked sessions could continue granting access after logout or timeout.
#[test]
fn expired_and_revoked_sessions_are_rejected() {
    let svc = AuthService::new();
    let user = svc
        .create_user("viewer-one", "Viewer One", Role::Viewer, "viewer-secret")
        .expect("create user");
    let (token, session) = svc
        .authenticate_password("viewer-one", "viewer-secret", 60)
        .expect("login");

    let principal = svc
        .validate_session_at(&token, session.created_unix)
        .expect("valid session");
    assert_eq!(principal.user_id, user.id);
    assert_eq!(principal.username, "viewer-one");
    assert_eq!(principal.role, Role::Viewer);
    assert_eq!(principal.auth_method, AuthMethod::Session);
    assert!(principal.can_read());
    assert!(!principal.can_operate());
    assert!(!principal.can_admin());

    assert_eq!(
        svc.validate_session_at(&token, session.expires_unix),
        Err(AuthError::SessionExpired)
    );
    assert_eq!(
        svc.validate_session(&session.token_hash),
        Err(AuthError::SessionNotFound),
        "stored token hash must never work as a bearer credential"
    );

    svc.revoke_session(&token).expect("revoke session");
    assert_eq!(
        svc.validate_session_at(&token, session.created_unix),
        Err(AuthError::SessionRevoked)
    );
    assert_eq!(svc.list_users().expect("list users").len(), 1);
}

/// Risk: API keys could exceed their granted scopes, exceed the owner's role, or remain valid
/// after expiry or revocation.
#[test]
fn api_key_enforces_scopes_role_bounds_expiry_and_revocation() {
    let svc = AuthService::new();
    let admin = svc
        .create_user("admin-one", "Admin One", Role::Admin, "admin-secret")
        .expect("create admin");
    let viewer = svc
        .create_user("viewer-two", "Viewer Two", Role::Viewer, "viewer-secret")
        .expect("create viewer");

    assert!(validate_scopes(&[]).is_err());
    assert!(validate_scopes(&["bogus".to_owned()]).is_err());
    assert!(validate_scopes(&["assets:read".to_owned(), "files:*".to_owned()]).is_ok());
    assert!(scope_allows(&["assets:*".to_owned()], "assets:write"));
    assert!(scope_allows(&["assets".to_owned()], "assets:read"));
    assert!(!scope_allows(&["assets:*".to_owned()], "files:read"));
    assert!(!scope_allows(&["assets:read".to_owned()], ""));

    let now = unix_now();
    let expires = now + 300;
    let (admin_read_key, rec) = svc
        .create_api_key(
            &admin.id,
            "inventory-reader",
            Role::Admin,
            vec!["assets:read".to_owned(), "assets:read".to_owned()],
            Some(expires),
        )
        .expect("create admin read key");
    assert!(is_api_key_format(&admin_read_key));
    assert_eq!(
        extract_api_key_prefix(&admin_read_key),
        Some(rec.key_prefix.as_str())
    );
    assert_eq!(rec.scopes, vec!["assets:read".to_owned()]);
    assert_ne!(admin_read_key, rec.key_hash);

    let principal = svc
        .validate_api_key_at(&admin_read_key, now)
        .expect("validate key");
    assert!(principal.can_read());
    assert!(
        !principal.can_operate(),
        "read-only key cannot operate even for admin"
    );
    assert!(
        !principal.can_admin(),
        "scoped key cannot exercise global admin"
    );
    assert!(principal.has_scope("assets:read"));
    assert!(!principal.has_scope("assets:write"));
    assert!(!principal.has_scope("users:write"));

    let listed = svc.list_api_keys(Some(&admin.id)).expect("list admin keys");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].last_used_unix, Some(now));

    assert_eq!(
        svc.validate_api_key_at(&admin_read_key, expires),
        Err(AuthError::ApiKeyExpired)
    );
    svc.revoke_api_key(&rec.id).expect("revoke key");
    assert_eq!(
        svc.validate_api_key_at(&admin_read_key, now),
        Err(AuthError::ApiKeyRevoked)
    );

    // Wildcard key owned by a Viewer must still be clamped to Viewer read-only permissions.
    let (viewer_key, _) = svc
        .create_api_key(
            &viewer.id,
            "viewer-wild",
            Role::Admin,
            vec!["*".to_owned()],
            None,
        )
        .expect("create viewer key");
    let viewer_principal = svc
        .validate_api_key_at(&viewer_key, now)
        .expect("valid viewer key");
    assert!(viewer_principal.has_scope("assets:read"));
    assert!(!viewer_principal.has_scope("assets:write"));
    assert!(!viewer_principal.has_scope("users:read"));
    assert!(!viewer_principal.can_operate());
    assert!(!viewer_principal.can_admin());
}

/// Risk: role hierarchy checks accidentally granting write or admin scopes to lower roles.
#[test]
fn rbac_roles_enforce_permission_and_scope_boundaries() {
    assert!(Role::Viewer < Role::Operator);
    assert!(Role::Operator < Role::Admin);
    assert_eq!(Role::parse("ADMIN"), Some(Role::Admin));
    assert_eq!(Role::parse("owner"), None);

    assert!(Role::Viewer.allows(Permission::Read));
    assert!(!Role::Viewer.allows(Permission::Operate));
    assert!(!Role::Viewer.allows(Permission::Admin));
    assert!(Role::Viewer.has_scope("assets:read"));
    assert!(!Role::Viewer.has_scope("assets:write"));
    assert!(!Role::Viewer.has_scope("users:read"));
    assert!(!Role::Viewer.has_scope("cron:read"));
    assert!(!Role::Viewer.has_scope("files:read"));
    assert!(!Role::Viewer.has_scope("processes:read"));
    assert!(!Role::Viewer.has_scope("remote-view:read"));
    assert!(!Role::Viewer.has_scope("terminal:read"));
    assert!(!Role::Viewer.has_scope("credentials:read"));
    assert!(!Role::Viewer.has_scope("*"));

    assert!(Role::Operator.allows(Permission::Read));
    assert!(Role::Operator.allows(Permission::Operate));
    assert!(!Role::Operator.allows(Permission::Admin));
    assert!(Role::Operator.has_scope("assets:write"));
    assert!(Role::Operator.has_scope("docker:write"));
    assert!(!Role::Operator.has_scope("users:write"));
    assert!(!Role::Operator.has_scope("settings:write"));
    assert!(!Role::Operator.has_scope("credentials:read"));
    assert!(!Role::Operator.has_scope("*"));

    assert!(Role::Admin.allows(Permission::Read));
    assert!(Role::Admin.allows(Permission::Operate));
    assert!(Role::Admin.allows(Permission::Admin));
    assert!(Role::Admin.has_scope("users:write"));
    assert!(Role::Admin.has_scope("credentials:read"));
    assert!(Role::Admin.has_scope("*"));
    assert!(!Role::Admin.has_scope("   "));
}

fn stored_without_password(username: &str) -> UserRecord {
    UserRecord {
        id: format!("user-{username}"),
        username: username.to_owned(),
        display_name: username.to_owned(),
        role: Role::Admin,
        disabled: false,
        created_unix: 1_700_000_000,
        updated_unix: 1_700_000_000,
    }
}

/// Risk: anybody who can reach set-up could add themselves as admin to a Hub already in use, or a
/// leftover account that never had a password could block set-up for good.
#[test]
fn first_admin_is_created_once_and_replaces_an_account_without_a_password() {
    let svc = AuthService::new();
    svc.import_user_with_hash(stored_without_password("demo"), "external:local:user-demo")
        .expect("load old account");
    assert!(!svc.has_accounts().unwrap());
    assert_eq!(
        svc.authenticate_password("demo", "external:local:user-demo", 60),
        Err(AuthError::InvalidCredentials)
    );
    assert!(matches!(
        svc.create_first_admin("demo", "", "short"),
        Err(AuthError::InvalidPassword(_))
    ));

    let owner = svc
        .create_first_admin("Demo", "", "correct-horse-battery")
        .expect("create first admin");
    assert_eq!((owner.id.as_str(), owner.role), ("user-demo", Role::Admin));
    assert!(
        svc.authenticate_password("demo", "correct-horse-battery", 60)
            .is_ok()
    );
    assert_eq!(
        svc.create_first_admin("second", "", "correct-horse-battery"),
        Err(AuthError::AccountExists)
    );
}

/// Risk: disabling the only admin locks everybody out of managing the Hub.
#[test]
fn last_admin_who_can_sign_in_cannot_be_disabled() {
    let svc = AuthService::new();
    let owner = svc
        .create_first_admin("demo", "", "correct-horse-battery")
        .expect("create first admin");
    svc.import_user_with_hash(stored_without_password("old"), "external:local:user-old")
        .expect("load old account");
    assert_eq!(
        svc.set_user_disabled(&owner.id, true),
        Err(AuthError::LastAdmin)
    );
    let second = svc
        .create_user("alice", "", Role::Admin, "correct-horse-battery")
        .expect("second admin");
    assert!(svc.set_user_disabled(&owner.id, true).unwrap().disabled);
    assert_eq!(
        svc.set_user_disabled(&second.id, true),
        Err(AuthError::LastAdmin)
    );
}

/// Risk: a key could act with more rights than the role it was given.
#[test]
fn api_key_role_is_the_lower_of_the_key_and_its_owner() {
    let svc = AuthService::new();
    let owner = svc
        .create_first_admin("demo", "", "correct-horse-battery")
        .expect("create first admin");
    for owner_id in [owner.id.as_str(), HUB_KEY_OWNER_ID] {
        let (key, _) = svc
            .create_api_key(owner_id, "reader", Role::Viewer, vec!["*".to_owned()], None)
            .expect("create key");
        let principal = svc.validate_api_key(&key).expect("valid key");
        assert_eq!(principal.role, Role::Viewer);
        assert!(principal.has_scope("assets:read"));
        assert!(!principal.has_scope("docker:write"));
        assert!(!principal.has_scope("users:read"));
    }
    assert!(matches!(
        svc.create_api_key("nobody", "x", Role::Viewer, vec!["*".to_owned()], None),
        Err(AuthError::UserNotFound(_))
    ));
}

/// Risk: an empty or oversized password is answered faster for a name that exists, so
/// anybody can find the names of the accounts.
#[test]
fn a_password_that_cannot_exist_takes_as_long_for_every_name() {
    let svc = AuthService::new();
    svc.create_user("demo", "Demo", Role::Operator, "correct-horse-battery")
        .unwrap();
    let time = |name: &str, password: &str| {
        let started = std::time::Instant::now();
        assert!(matches!(
            svc.authenticate_password(name, password, 60),
            Err(AuthError::InvalidCredentials)
        ));
        started.elapsed()
    };
    let hashed = time("nobody", "wrong-password").min(time("demo", "wrong-password"));
    for password in [String::new(), "x".repeat(1025)] {
        for name in ["demo", "nobody"] {
            assert!(time(name, &password) < hashed / 4, "{name} is hashed");
        }
    }
}
