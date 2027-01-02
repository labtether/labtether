//! Creator ownership tracking and automatic disabling for schedules and webhooks.
//!
//! When an account is disabled or becomes a viewer, or an API key is revoked, any schedule
//! or webhook it created is stopped both proactively on that action and defensively before
//! unattended execution or event delivery.

use labtether_hub_core::auth::{HUB_KEY_OWNER_ID, UserRecord};
use labtether_hub_db::unix_now;

use crate::access;
use crate::audit_log::HUB_ITSELF;
use crate::routes_auth::AuthKind;

use super::runs::SUCCEEDED;
use super::{FleetApiState, pg_sync};

const NOW_VIEWER: &str = "account is now a viewer";

/// Returns `(owner_user_id, created_by_key_id)` for the current HTTP caller.
pub(super) fn caller_ownership() -> (Option<String>, Option<String>) {
    let Some(caller) = access::current() else {
        return (None, None);
    };
    match caller.kind {
        AuthKind::ApiToken => (None, None),
        AuthKind::Session => (Some(caller.id), None),
        AuthKind::ApiKey => {
            let owner = (caller.id != HUB_KEY_OWNER_ID).then_some(caller.id);
            (owner, caller.key_id)
        }
    }
}

impl FleetApiState {
    /// Returns a short reason when the creator account is disabled or a viewer, or the creating
    /// API key was revoked/removed. Returns `None` when no accounts service is wired or the creator
    /// still holds active access.
    pub(super) fn creator_revoked(
        &self,
        owner_user_id: Option<&str>,
        created_by_key_id: Option<&str>,
    ) -> Option<&'static str> {
        let accounts = self.accounts.as_ref()?;
        let auth = accounts.service();
        if let Some(user_id) = owner_user_id
            && auth.is_user_disabled(user_id)
        {
            return Some("account disabled");
        }
        if let Some(user_id) = owner_user_id
            && auth
                .user(user_id)
                .is_ok_and(|user| !user.role.can_operate())
        {
            return Some(NOW_VIEWER);
        }
        if let Some(key_id) = created_by_key_id
            && !auth.is_api_key_active(key_id)
        {
            return Some("API key revoked");
        }
        None
    }

    /// Disables every active schedule and webhook owned by `user_id` and records audit entries.
    pub(crate) async fn disable_for_user(&self, user_id: &str, actor: &str) {
        self.disable_matching(actor, "account disabled", |owner, _| owner == Some(user_id))
            .await;
    }

    /// Stops what `user` has running when their new role no longer lets them run anything.
    pub(crate) async fn follow_role(&self, user: &UserRecord, actor: &str) {
        if !user.role.can_operate() {
            self.disable_matching(actor, NOW_VIEWER, |owner, _| owner == Some(&user.id))
                .await;
        }
    }

    /// Disables every active schedule and webhook created by `key_id` and records audit entries.
    pub(crate) async fn disable_for_key(&self, key_id: &str, actor: &str) {
        self.disable_matching(actor, "API key revoked", |_, key| key == Some(key_id))
            .await;
    }

    /// Defensively disables one schedule whose creator lost access before a timed run.
    pub(super) async fn disable_revoked_schedule(&self, id: &str, reason: &str) {
        let _lock = self.group_changes.lock().await;
        let disabled = self.write(|data| {
            let record = data.schedules.iter_mut().find(|item| item.id == id)?;
            if !record.enabled {
                return None;
            }
            record.enabled = false;
            Some(record.clone())
        });
        let Some(record) = disabled else {
            return;
        };
        let now = unix_now();
        if let Some(live) = &self.live_schedules {
            let _ = live.write().await.set_enabled(&record.id, false, now);
        }
        if let Some(pg) = &self.pg
            && let Err(err) = pg_sync::persist_schedule(pg, &record).await
        {
            eprintln!(
                "labtether-hub: schedule disable not saved: {}",
                err.message()
            );
        }
        let detail = format!("{}: {reason}", record.name);
        self.audit
            .record_for(
                HUB_ITSELF,
                "schedule.disable",
                &record.id,
                SUCCEEDED,
                &detail,
            )
            .await;
    }

    /// Defensively disables one webhook whose creator lost access before delivery.
    pub(super) async fn disable_revoked_webhook(&self, id: &str, reason: &str) {
        let _lock = self.group_changes.lock().await;
        let disabled = self.write(|data| {
            let record = data.webhooks.iter_mut().find(|item| item.id == id)?;
            if !record.enabled {
                return None;
            }
            record.enabled = false;
            Some(record.clone())
        });
        let Some(record) = disabled else {
            return;
        };
        if let Some(pg) = &self.pg
            && let Err(err) = pg
                .automation
                .set_webhook_enabled(&record.id, false, unix_now())
                .await
        {
            eprintln!("labtether-hub: webhook disable not saved: {err}");
        }
        let detail = format!("{}: {reason}", record.name);
        self.audit
            .record_for(
                HUB_ITSELF,
                "webhook.disable",
                &record.id,
                SUCCEEDED,
                &detail,
            )
            .await;
    }

    async fn disable_matching(
        &self,
        actor: &str,
        reason: &str,
        matches: impl Fn(Option<&str>, Option<&str>) -> bool,
    ) {
        let _lock = self.group_changes.lock().await;
        let (schedules, webhooks) = self.write(|data| {
            let mut schedules = Vec::new();
            for schedule in &mut data.schedules {
                if schedule.enabled
                    && matches(
                        schedule.owner_user_id.as_deref(),
                        schedule.created_by_key_id.as_deref(),
                    )
                {
                    schedule.enabled = false;
                    schedules.push(schedule.clone());
                }
            }
            let mut webhooks = Vec::new();
            for webhook in &mut data.webhooks {
                if webhook.enabled
                    && matches(
                        webhook.owner_user_id.as_deref(),
                        webhook.created_by_key_id.as_deref(),
                    )
                {
                    webhook.enabled = false;
                    webhooks.push(webhook.clone());
                }
            }
            (schedules, webhooks)
        });
        let now = unix_now();
        for schedule in schedules {
            if let Some(live) = &self.live_schedules {
                let _ = live.write().await.set_enabled(&schedule.id, false, now);
            }
            if let Some(pg) = &self.pg
                && let Err(err) = pg_sync::persist_schedule(pg, &schedule).await
            {
                eprintln!(
                    "labtether-hub: schedule disable not saved: {}",
                    err.message()
                );
            }
            let detail = format!("{}: {reason}", schedule.name);
            self.audit
                .record_for(actor, "schedule.disable", &schedule.id, SUCCEEDED, &detail)
                .await;
        }
        for webhook in webhooks {
            if let Some(pg) = &self.pg
                && let Err(err) = pg
                    .automation
                    .set_webhook_enabled(&webhook.id, false, now)
                    .await
            {
                eprintln!("labtether-hub: webhook disable not saved: {err}");
            }
            let detail = format!("{}: {reason}", webhook.name);
            self.audit
                .record_for(actor, "webhook.disable", &webhook.id, SUCCEEDED, &detail)
                .await;
        }
    }
}
