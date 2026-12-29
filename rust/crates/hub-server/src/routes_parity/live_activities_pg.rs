//! PostgreSQL persistence and hydration for iOS incident Live Activity registrations.

use labtether_hub_db::pg_live_activities::PgLiveActivityRow;
use labtether_hub_db::unix_now;

use crate::http_util::ApiError;
use crate::pg_backing::PgHubRepos;

use super::ParityApiState;
use super::push::StoredLiveActivity;

impl ParityApiState {
    /// Prunes expired Live Activity registrations in PostgreSQL and hydrates unexpired rows.
    pub async fn hydrate_from_pg(&self) -> Result<(), String> {
        let Some(pg) = &self.pg else {
            return Ok(());
        };
        let now = unix_now();
        pg.live_activities
            .prune_expired(now)
            .await
            .map_err(|err| format!("prune expired live activities: {err}"))?;
        let rows = pg
            .live_activities
            .list_unexpired(now)
            .await
            .map_err(|err| format!("hydrate live activities: {err}"))?;
        self.write_records(|r| {
            r.live_activities.clear();
            let mut highest = r.next_id;
            for row in rows {
                if let Some(num) = row
                    .registration_id
                    .strip_prefix("lat_")
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    highest = highest.max(num);
                }
                let key = (row.incident_id.clone(), row.activity_id.clone());
                r.live_activities.insert(
                    key,
                    StoredLiveActivity {
                        registration_id: row.registration_id,
                        incident_id: row.incident_id,
                        activity_id: row.activity_id,
                        device_id: row.device_id,
                        push_transport: row.push_transport,
                        relay_registration_id: row.relay_registration_id,
                        owner_user_id: row.owner_user_id,
                        show_full_details: false,
                        updated_unix: row.updated_at,
                        expires_unix: row.expires_at,
                    },
                );
            }
            r.next_id = highest;
        });
        Ok(())
    }

    /// Removes every Live Activity registration owned by `user_id` (memory and PostgreSQL).
    pub(crate) async fn remove_live_activities_for_user(
        &self,
        user_id: &str,
    ) -> Result<(), ApiError> {
        if let Some(pg) = &self.pg {
            pg.live_activities
                .delete_for_owner(user_id)
                .await
                .map_err(|err| not_saved("live activity removal", err))?;
        }
        self.write_records(|r| {
            r.live_activities
                .retain(|_, item| item.owner_user_id != user_id);
        });
        Ok(())
    }
}

pub(super) async fn persist_live_activity(
    pg: Option<&PgHubRepos>,
    item: &StoredLiveActivity,
) -> Result<(), ApiError> {
    let Some(pg) = pg else {
        return Ok(());
    };
    let row = PgLiveActivityRow {
        incident_id: item.incident_id.clone(),
        activity_id: item.activity_id.clone(),
        registration_id: item.registration_id.clone(),
        device_id: item.device_id.clone(),
        push_transport: item.push_transport.clone(),
        relay_registration_id: item.relay_registration_id.clone(),
        owner_user_id: item.owner_user_id.clone(),
        updated_at: item.updated_unix,
        expires_at: item.expires_unix,
    };
    pg.live_activities
        .upsert(&row)
        .await
        .map_err(|err| not_saved("live activity", err))
}

pub(super) async fn delete_live_activity_row(
    pg: Option<&PgHubRepos>,
    incident_id: &str,
    activity_id: &str,
) -> Result<(), ApiError> {
    let Some(pg) = pg else {
        return Ok(());
    };
    pg.live_activities
        .delete(incident_id, activity_id)
        .await
        .map(|_| ())
        .map_err(|err| not_saved("live activity removal", err))
}

fn not_saved(what: &str, err: impl std::fmt::Display) -> ApiError {
    eprintln!("labtether-hub: {what} not saved: {err}");
    ApiError::internal("The Hub could not save this. Try again.")
}
