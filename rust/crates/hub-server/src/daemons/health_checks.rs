//! Runs the enabled health checks when they are due and stores what they found.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use http::Uri;
use labtether_client_core::hub_records::HealthCheckRecord;
use labtether_connector_integrations::{ProbeConfig, ProbeError, WebServiceProbe};
use labtether_hub_db::unix_now;
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::MissedTickBehavior;

use crate::routes_v2_compat::{CheckResult, V2CompatState};

const LOOK_EVERY: Duration = Duration::from_secs(5);
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
const AT_ONCE: usize = 16;

/// Checks until `shutdown` signals `true` or closes.
pub(crate) fn spawn(checks: V2CompatState, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(LOOK_EVERY);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            let stop = tokio::select! {
                changed = shutdown.changed() => changed.is_err() || *shutdown.borrow(),
                () = async { ticker.tick().await; run_due(&checks, unix_now()).await } => false,
            };
            if stop {
                return;
            }
        }
    })
}

/// Runs every check whose interval has passed at `now`.
pub async fn run_due(checks: &V2CompatState, now: i64) {
    let free = Arc::new(Semaphore::new(AT_ONCE));
    let mut running = JoinSet::new();
    let due = checks.health_checks().into_iter();
    for check in due.filter(|check| is_due(check, now)) {
        let (checks, free) = (checks.clone(), Arc::clone(&free));
        running.spawn(async move {
            let Ok(_slot) = free.acquire().await else {
                return;
            };
            let result = run(&check).await;
            if let Err(err) = checks.save_check_result(&check.summary, result).await {
                eprintln!("labtether-hub: {err}");
            }
        });
    }
    while running.join_next().await.is_some() {}
}

fn is_due(check: &HealthCheckRecord, now: i64) -> bool {
    let interval = i64::from(check.summary.interval_seconds);
    let last = check.summary.last_run_unix;
    check.summary.enabled && last.is_none_or(|last| now.saturating_sub(last) >= interval)
}

async fn run(check: &HealthCheckRecord) -> CheckResult {
    let target = check.summary.target.trim();
    let kind = check.summary.check_type.trim().to_ascii_lowercase();
    let started = Instant::now();
    let error = match kind.as_str() {
        "http" | "https" => check_http(target).await.err(),
        "tcp" => check_tcp(target).await.err(),
        _ => Some(format!("The Hub cannot run {kind} checks.")),
    };
    let latency = i64::try_from(started.elapsed().as_millis()).ok();
    CheckResult {
        up: error.is_none(),
        latency_ms: latency.filter(|_| error.is_none()),
        error,
        checked_unix: unix_now(),
    }
}

async fn check_http(target: &str) -> Result<(), String> {
    static HTTP_PROBE: OnceLock<Result<WebServiceProbe, String>> = OnceLock::new();
    let probe = HTTP_PROBE
        .get_or_init(|| {
            WebServiceProbe::new(ProbeConfig {
                allow_private: true,
                timeout: ANSWER_WITHIN,
                ..ProbeConfig::default()
            })
            .map_err(|_| "The Hub could not set up a secure connection.".to_owned())
        })
        .as_ref()
        .map_err(Clone::clone)?;
    let host = || {
        let uri: Option<Uri> = target.parse().ok();
        let host = uri.and_then(|uri| uri.host().map(str::to_owned));
        host.unwrap_or_else(|| target.to_owned())
    };
    match probe.probe(target).await {
        Ok(answer) if answer.ok => Ok(()),
        Ok(answer) => Err(format!("{} answered {}.", host(), answer.status_code)),
        Err(ProbeError::InvalidUrl(_)) => Err("This is not a web address.".to_owned()),
        Err(ProbeError::SsrfBlocked(_)) => Err("The Hub does not call this address.".to_owned()),
        Err(ProbeError::Tls(_)) => Err(format!("No secure connection to {}.", host())),
        Err(ProbeError::Timeout | ProbeError::Transport(_)) => {
            Err(format!("No answer from {}.", host()))
        }
    }
}

async fn check_tcp(target: &str) -> Result<(), String> {
    let address = target.strip_prefix("tcp://").unwrap_or(target);
    if !address.contains(':') {
        return Err("Add the port, for example nas01:22.".to_owned());
    }
    match tokio::time::timeout(ANSWER_WITHIN, TcpStream::connect(address)).await {
        Ok(Ok(_)) => Ok(()),
        _ => Err(format!("No answer from {address}.")),
    }
}

#[cfg(test)]
mod tests {
    use labtether_client_core::endpoints::HealthCheckSummary;
    use tokio::net::TcpListener;

    use super::run_due;
    use crate::routes_v2_compat::V2CompatState;

    fn check(id: &str, kind: &str, target: String, enabled: bool) -> HealthCheckSummary {
        HealthCheckSummary {
            id: id.to_owned(),
            name: id.to_owned(),
            check_type: kind.to_owned(),
            target,
            interval_seconds: 60,
            enabled,
            last_status: None,
            last_run_unix: None,
        }
    }

    /// Risk: a check that never ran, or whose target is down, shows as up.
    #[tokio::test]
    async fn results_come_from_a_real_connection() {
        let open = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_addr = closed.local_addr().unwrap().to_string();
        drop(closed);
        let state = V2CompatState::with_token("t");
        state.set_synthetic_checks(vec![
            check("up", "tcp", open.local_addr().unwrap().to_string(), true),
            check("down", "http", format!("http://{closed_addr}/"), true),
            check("off", "tcp", closed_addr, false),
        ]);
        let states = |state: &V2CompatState| {
            let all = state.health_checks().into_iter();
            all.map(|item| item.state).collect::<Vec<_>>()
        };
        assert_eq!(states(&state), ["not_checked", "not_checked", "off"]);
        run_due(&state, 1_000).await;
        assert_eq!(states(&state), ["up", "down", "off"]);
        let down = &state.health_checks()[1];
        assert_eq!(
            down.last_error.as_deref(),
            Some("No answer from 127.0.0.1.")
        );
    }
}
