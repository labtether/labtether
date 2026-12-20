//! Pure GPUI-free state machine for Users, Security, and Audit Log desktop views.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UserRole {
    Admin,
    Operator,
    Viewer,
}

impl UserRole {
    pub const fn label(self) -> &'static str {
        match self {
            UserRole::Admin => "Admin",
            UserRole::Operator => "Operator",
            UserRole::Viewer => "Viewer",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserItem {
    pub id: String,
    pub username: String,
    pub email: String,
    pub role: UserRole,
    pub disabled: bool,
    pub last_login_unix: i64,
}

impl UserItem {
    pub const fn status_label(&self) -> &'static str {
        if self.disabled { "Disabled" } else { "Active" }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiKeyItem {
    pub id: String,
    pub name: String,
    pub key_prefix: String,
    pub role: UserRole,
    pub created_unix: i64,
    pub last_used_unix: i64,
    pub revoked: bool,
}

impl ApiKeyItem {
    pub const fn status_label(&self) -> &'static str {
        if self.revoked { "Revoked" } else { "Active" }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrollmentTokenItem {
    pub id: String,
    pub label: String,
    pub token_prefix: String,
    pub expires_unix: i64,
    pub uses: u32,
    pub max_uses: Option<u32>,
    pub revoked: bool,
}

impl EnrollmentTokenItem {
    pub const fn status_label(&self) -> &'static str {
        if self.revoked { "Revoked" } else { "Active" }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecurityPosture {
    pub pq_tls_enabled: bool,
    pub strict_pq_enforced: bool,
    pub key_exchange_group: String,
    pub at_rest_cipher: String,
}

impl SecurityPosture {
    pub fn is_pq_compliant(&self) -> bool {
        self.pq_tls_enabled
            && self.strict_pq_enforced
            && self
                .key_exchange_group
                .trim()
                .eq_ignore_ascii_case("X25519MLKEM768")
            && self
                .at_rest_cipher
                .trim()
                .eq_ignore_ascii_case("AES-256-GCM")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuditOutcome {
    Allowed,
    Denied,
}

impl AuditOutcome {
    pub const fn label(self) -> &'static str {
        match self {
            AuditOutcome::Allowed => "Allowed",
            AuditOutcome::Denied => "Denied",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AuditOutcomeFilter {
    #[default]
    All,
    Allowed,
    Denied,
}

impl AuditOutcomeFilter {
    pub const ALL: [AuditOutcomeFilter; 3] = [
        AuditOutcomeFilter::All,
        AuditOutcomeFilter::Allowed,
        AuditOutcomeFilter::Denied,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            AuditOutcomeFilter::All => "All",
            AuditOutcomeFilter::Allowed => "Allowed",
            AuditOutcomeFilter::Denied => "Denied",
        }
    }

    pub const fn debug_id(self) -> &'static str {
        match self {
            AuditOutcomeFilter::All => "audit-filter-all",
            AuditOutcomeFilter::Allowed => "audit-filter-allowed",
            AuditOutcomeFilter::Denied => "audit-filter-denied",
        }
    }

    pub const fn matches(self, outcome: AuditOutcome) -> bool {
        match self {
            AuditOutcomeFilter::All => true,
            AuditOutcomeFilter::Allowed => matches!(outcome, AuditOutcome::Allowed),
            AuditOutcomeFilter::Denied => matches!(outcome, AuditOutcome::Denied),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AuditCounts {
    pub all: usize,
    pub allowed: usize,
    pub denied: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditLogItem {
    pub id: String,
    pub timestamp_unix: i64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub outcome: AuditOutcome,
    pub entry_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdminUiEvent {
    ToggleUserDisabled { user_id: String },
    RevokeApiKey { key_id: String },
    RevokeEnrollmentToken { token_id: String },
    SetAuditFilter { filter: AuditOutcomeFilter },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdminUiState {
    pub users: Vec<UserItem>,
    pub api_keys: Vec<ApiKeyItem>,
    pub enrollment_tokens: Vec<EnrollmentTokenItem>,
    pub security_posture: SecurityPosture,
    pub audit_logs: Vec<AuditLogItem>,
    pub audit_filter: AuditOutcomeFilter,
    pub audit_chain_verified: Option<bool>,
}

impl AdminUiState {
    pub fn set_users(&mut self, mut users: Vec<UserItem>) {
        users.sort_by(|a, b| a.username.cmp(&b.username).then_with(|| a.id.cmp(&b.id)));
        self.users = users;
    }

    pub fn toggle_user_disabled(&mut self, user_id: &str) -> bool {
        let Some(user) = self.users.iter_mut().find(|item| item.id == user_id) else {
            return false;
        };
        user.disabled = !user.disabled;
        true
    }

    pub fn active_user_count(&self) -> usize {
        self.users.iter().filter(|user| !user.disabled).count()
    }

    pub fn disabled_user_count(&self) -> usize {
        self.users.iter().filter(|user| user.disabled).count()
    }

    pub fn set_api_keys(&mut self, mut keys: Vec<ApiKeyItem>) {
        sort_api_keys(&mut keys);
        self.api_keys = keys;
    }

    pub fn revoke_api_key(&mut self, key_id: &str) -> bool {
        let Some(key) = self
            .api_keys
            .iter_mut()
            .find(|k| k.id == key_id && !k.revoked)
        else {
            return false;
        };
        key.revoked = true;
        sort_api_keys(&mut self.api_keys);
        true
    }

    pub fn active_api_key_count(&self) -> usize {
        self.api_keys.iter().filter(|key| !key.revoked).count()
    }

    pub fn set_enrollment_tokens(&mut self, mut tokens: Vec<EnrollmentTokenItem>) {
        sort_enrollment_tokens(&mut tokens);
        self.enrollment_tokens = tokens;
    }

    pub fn revoke_enrollment_token(&mut self, token_id: &str) -> bool {
        let Some(token) = self
            .enrollment_tokens
            .iter_mut()
            .find(|t| t.id == token_id && !t.revoked)
        else {
            return false;
        };
        token.revoked = true;
        sort_enrollment_tokens(&mut self.enrollment_tokens);
        true
    }

    pub fn active_enrollment_token_count(&self) -> usize {
        self.enrollment_tokens.iter().filter(|t| !t.revoked).count()
    }

    pub fn set_security_posture(&mut self, posture: SecurityPosture) {
        self.security_posture = posture;
    }

    pub fn set_audit_logs(&mut self, mut logs: Vec<AuditLogItem>, chain_verified: Option<bool>) {
        logs.sort_by(|a, b| {
            b.timestamp_unix
                .cmp(&a.timestamp_unix)
                .then_with(|| a.id.cmp(&b.id))
        });
        self.audit_logs = logs;
        self.audit_chain_verified = chain_verified;
    }

    pub fn set_audit_filter(&mut self, filter: AuditOutcomeFilter) -> bool {
        if self.audit_filter == filter {
            return false;
        }
        self.audit_filter = filter;
        true
    }

    pub fn filtered_audit_logs(&self) -> Vec<&AuditLogItem> {
        self.audit_logs
            .iter()
            .filter(|entry| self.audit_filter.matches(entry.outcome))
            .collect()
    }

    pub fn audit_counts(&self) -> AuditCounts {
        let mut counts = AuditCounts {
            all: self.audit_logs.len(),
            ..AuditCounts::default()
        };
        for entry in &self.audit_logs {
            match entry.outcome {
                AuditOutcome::Allowed => counts.allowed += 1,
                AuditOutcome::Denied => counts.denied += 1,
            }
        }
        counts
    }

    pub fn apply_event(&mut self, event: AdminUiEvent) -> bool {
        match event {
            AdminUiEvent::ToggleUserDisabled { user_id } => self.toggle_user_disabled(&user_id),
            AdminUiEvent::RevokeApiKey { key_id } => self.revoke_api_key(&key_id),
            AdminUiEvent::RevokeEnrollmentToken { token_id } => {
                self.revoke_enrollment_token(&token_id)
            }
            AdminUiEvent::SetAuditFilter { filter } => self.set_audit_filter(filter),
        }
    }
}

fn sort_api_keys(keys: &mut [ApiKeyItem]) {
    keys.sort_by(|a, b| {
        a.revoked
            .cmp(&b.revoked)
            .then_with(|| b.created_unix.cmp(&a.created_unix))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn sort_enrollment_tokens(tokens: &mut [EnrollmentTokenItem]) {
    tokens.sort_by(|a, b| {
        a.revoked
            .cmp(&b.revoked)
            .then_with(|| b.expires_unix.cmp(&a.expires_unix))
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.id.cmp(&b.id))
    });
}

#[cfg(test)]
mod tests {
    use super::{
        AdminUiEvent, AdminUiState, ApiKeyItem, AuditCounts, AuditLogItem, AuditOutcome,
        AuditOutcomeFilter, EnrollmentTokenItem, SecurityPosture, UserItem, UserRole,
    };

    fn user(id: &str, username: &str, role: UserRole, disabled: bool) -> UserItem {
        UserItem {
            id: id.to_owned(),
            username: username.to_owned(),
            email: format!("{username}@example.com"),
            role,
            disabled,
            last_login_unix: 1_797_781_735,
        }
    }

    fn api_key(id: &str, name: &str, created_unix: i64, revoked: bool) -> ApiKeyItem {
        ApiKeyItem {
            id: id.to_owned(),
            name: name.to_owned(),
            key_prefix: format!("lt_key_{id}"),
            role: UserRole::Operator,
            created_unix,
            last_used_unix: created_unix + 60,
            revoked,
        }
    }

    fn token(id: &str, label: &str, expires_unix: i64, revoked: bool) -> EnrollmentTokenItem {
        EnrollmentTokenItem {
            id: id.to_owned(),
            label: label.to_owned(),
            token_prefix: format!("lt_enroll_{id}"),
            expires_unix,
            uses: 1,
            max_uses: Some(5),
            revoked,
        }
    }

    fn audit_item(id: &str, timestamp_unix: i64, outcome: AuditOutcome) -> AuditLogItem {
        AuditLogItem {
            id: id.to_owned(),
            timestamp_unix,
            actor: "ops-user".to_owned(),
            action: "device.restart".to_owned(),
            target: "nas01".to_owned(),
            outcome,
            entry_hash: "0123456789abcdef0123456789abcdef".to_owned(),
        }
    }

    /// Risk: toggling a user disables the wrong account, loses sort order, or misreports counts.
    #[test]
    fn toggle_user_disabled_flips_target_only_and_ignores_unknown_id() {
        let mut state = AdminUiState::default();
        state.set_users(vec![
            user("u2", "viewer-user", UserRole::Viewer, false),
            user("u1", "demo-admin", UserRole::Admin, false),
        ]);

        let names: Vec<&str> = state.users.iter().map(|u| u.username.as_str()).collect();
        assert_eq!(names, vec!["demo-admin", "viewer-user"]);
        assert_eq!(state.active_user_count(), 2);
        assert_eq!(state.disabled_user_count(), 0);

        assert!(state.toggle_user_disabled("u2"));
        assert!(!state.users[0].disabled);
        assert!(state.users[1].disabled);
        assert_eq!(state.users[1].status_label(), "Disabled");
        assert_eq!(state.active_user_count(), 1);
        assert_eq!(state.disabled_user_count(), 1);

        assert!(state.toggle_user_disabled("u2"));
        assert!(!state.users[1].disabled);
        assert_eq!(state.users[1].status_label(), "Active");
        assert!(!state.toggle_user_disabled("missing"));
    }

    /// Risk: revoked API keys stay listed as active, can be double-revoked, or remain ahead of active keys.
    #[test]
    fn revoke_api_key_is_idempotent_and_moves_revoked_keys_last() {
        let mut state = AdminUiState::default();
        state.set_api_keys(vec![
            api_key("k1", "ci-key", 100, false),
            api_key("k2", "backup-key", 300, false),
            api_key("k3", "old-key", 500, true),
        ]);

        let initial_ids: Vec<&str> = state.api_keys.iter().map(|k| k.id.as_str()).collect();
        assert_eq!(initial_ids, vec!["k2", "k1", "k3"]);
        assert_eq!(state.active_api_key_count(), 2);

        assert!(state.revoke_api_key("k2"));
        assert!(!state.revoke_api_key("k2"));
        assert!(!state.revoke_api_key("missing"));

        let after_ids: Vec<&str> = state.api_keys.iter().map(|k| k.id.as_str()).collect();
        assert_eq!(after_ids, vec!["k1", "k3", "k2"]);
        assert_eq!(state.active_api_key_count(), 1);
        assert_eq!(state.api_keys[2].status_label(), "Revoked");
    }

    /// Risk: revoking an enrollment token leaves it active or breaks idempotent handling on retry.
    #[test]
    fn revoke_enrollment_token_is_idempotent_and_updates_active_count() {
        let mut state = AdminUiState::default();
        state.set_enrollment_tokens(vec![
            token("t1", "rack-a", 1_000, false),
            token("t2", "rack-b", 2_000, false),
        ]);
        assert_eq!(state.active_enrollment_token_count(), 2);

        assert!(state.revoke_enrollment_token("t2"));
        assert!(!state.revoke_enrollment_token("t2"));
        assert!(!state.revoke_enrollment_token("missing"));

        let ids: Vec<&str> = state
            .enrollment_tokens
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(ids, vec!["t1", "t2"]);
        assert_eq!(state.active_enrollment_token_count(), 1);
        assert_eq!(state.enrollment_tokens[1].status_label(), "Revoked");
    }

    /// Risk: Security posture falsely reports post-quantum compliance when any control is disabled or downgraded.
    #[test]
    fn security_posture_requires_all_pq_controls_for_compliance() {
        let mut state = AdminUiState::default();
        assert!(!state.security_posture.is_pq_compliant());

        let compliant = SecurityPosture {
            pq_tls_enabled: true,
            strict_pq_enforced: true,
            key_exchange_group: "X25519MLKEM768".to_owned(), // gitleaks:allow
            at_rest_cipher: "AES-256-GCM".to_owned(),
        };
        state.set_security_posture(compliant.clone());
        assert!(state.security_posture.is_pq_compliant());

        for non_compliant in [
            SecurityPosture {
                pq_tls_enabled: false,
                ..compliant.clone()
            },
            SecurityPosture {
                strict_pq_enforced: false,
                ..compliant.clone()
            },
            SecurityPosture {
                key_exchange_group: "X25519".to_owned(),
                ..compliant.clone()
            },
            SecurityPosture {
                at_rest_cipher: "AES-128-GCM".to_owned(),
                ..compliant
            },
        ] {
            state.set_security_posture(non_compliant);
            assert!(!state.security_posture.is_pq_compliant());
        }
    }

    /// Risk: audit log filtering mixes Allowed and Denied events or loses hash-chain verification status.
    #[test]
    fn audit_filter_returns_matching_rows_and_tracks_chain_verification() {
        let mut state = AdminUiState::default();
        state.set_audit_logs(
            vec![
                audit_item("a1", 100, AuditOutcome::Allowed),
                audit_item("a2", 300, AuditOutcome::Denied),
                audit_item("a3", 200, AuditOutcome::Allowed),
            ],
            Some(true),
        );

        fn audit_ids(s: &AdminUiState) -> Vec<&str> {
            s.filtered_audit_logs()
                .into_iter()
                .map(|e| e.id.as_str())
                .collect()
        }

        assert_eq!(state.audit_chain_verified, Some(true));
        assert_eq!(
            state.audit_counts(),
            AuditCounts {
                all: 3,
                allowed: 2,
                denied: 1
            }
        );
        assert_eq!(audit_ids(&state), vec!["a2", "a3", "a1"]);

        assert!(state.set_audit_filter(AuditOutcomeFilter::Allowed));
        assert!(!state.set_audit_filter(AuditOutcomeFilter::Allowed));
        assert_eq!(audit_ids(&state), vec!["a3", "a1"]);

        assert!(state.set_audit_filter(AuditOutcomeFilter::Denied));
        assert_eq!(audit_ids(&state), vec!["a2"]);

        state.set_audit_logs(Vec::new(), Some(false));
        assert_eq!(state.audit_chain_verified, Some(false));
    }

    /// Risk: view events fail to mutate the expected admin state slice or report spurious changes.
    #[test]
    fn apply_event_routes_all_admin_events_and_reports_changes() {
        let mut state = AdminUiState::default();
        state.set_users(vec![user("u1", "ops-user", UserRole::Operator, false)]);
        state.set_api_keys(vec![api_key("k1", "ops-key", 100, false)]);
        state.set_enrollment_tokens(vec![token("t1", "lab-rack", 500, false)]);

        assert!(state.apply_event(AdminUiEvent::ToggleUserDisabled {
            user_id: "u1".to_owned(),
        }));
        assert!(state.apply_event(AdminUiEvent::RevokeApiKey {
            key_id: "k1".to_owned(),
        }));
        assert!(state.apply_event(AdminUiEvent::RevokeEnrollmentToken {
            token_id: "t1".to_owned(),
        }));
        assert!(state.apply_event(AdminUiEvent::SetAuditFilter {
            filter: AuditOutcomeFilter::Denied,
        }));
        assert!(!state.apply_event(AdminUiEvent::SetAuditFilter {
            filter: AuditOutcomeFilter::Denied,
        }));

        assert!(state.users[0].disabled);
        assert!(state.api_keys[0].revoked);
        assert!(state.enrollment_tokens[0].revoked);
        assert_eq!(state.audit_filter, AuditOutcomeFilter::Denied);
    }
}
