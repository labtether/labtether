//! What the Hub program does once at start: the first account and the background workers.

use std::sync::Arc;

use labtether_hub_core::auth::Role;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::AppState;
use crate::accounts::NewAccount;
use crate::daemons::scheduler::{SchedulerConfig, SchedulerDaemon};
use crate::daemons::{health_checks, webhook_events};
use crate::metric_history;

/// Result of [`AppState::ensure_owner_account`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnerSetup {
    Created,
    /// Somebody can sign in already, so nothing was changed.
    AlreadyExists,
}

impl AppState {
    /// Creates the first admin account, unless an account exists. Never changes a password.
    pub async fn ensure_owner_account(
        &self,
        username: &str,
        password: &str,
    ) -> Result<OwnerSetup, String> {
        let accounts = self.accounts();
        let exists = accounts.service().has_accounts();
        if exists.map_err(|err| err.to_string())? {
            return Ok(OwnerSetup::AlreadyExists);
        }
        let owner = NewAccount {
            username: username.to_owned(),
            display_name: String::new(),
            password: password.to_owned(),
            role: Role::Admin,
        };
        let created = accounts.create_first_admin(owner).await;
        created.map_err(|err| err.message)?;
        Ok(OwnerSetup::Created)
    }

    /// Starts the schedules, the webhooks, the health checks, the messages about alerts, the
    /// agent updates, the incidents and the recordings.
    pub fn spawn_workers(&self, shutdown: watch::Receiver<bool>) -> Vec<JoinHandle<()>> {
        let mut workers = vec![
            webhook_events::spawn(
                self.fleet().clone(),
                self.devices().clone(),
                self.v2_compat().clone(),
                self.events().subscribe(),
                shutdown.clone(),
            ),
            health_checks::spawn(self.v2_compat().clone(), shutdown.clone()),
            metric_history::spawn(self.clone(), shutdown.clone()),
            self.notifications()
                .spawn(self.events().subscribe(), shutdown.clone()),
            self.agent_updates().spawn(shutdown.clone()),
            self.incidents().clone().spawn(shutdown.clone()),
            self.parity()
                .spawn_live_activities(self.incidents().subscribe(), shutdown.clone()),
            self.recordings().clone().spawn(shutdown.clone()),
        ];
        let scheduler = SchedulerDaemon::from_config(
            SchedulerConfig::default(),
            Arc::clone(self.schedules()),
            Arc::clone(self.jobs()),
        );
        match scheduler {
            Ok(scheduler) => {
                let fleet = self.fleet().clone();
                let scheduler = scheduler.with_runner(move |claim| {
                    let fleet = fleet.clone();
                    Box::pin(async move { fleet.run_due_schedule(claim).await })
                });
                workers.push(scheduler.spawn(shutdown));
            }
            Err(err) => eprintln!("labtether-hub: schedules will not run: {err}"),
        }
        workers
    }
}
