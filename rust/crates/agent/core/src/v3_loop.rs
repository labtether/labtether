//! Unified v3 post-quantum WebSocket agent runtime loop.
//!
//! Connects [`ws_transport::connect_and_register`] with [`ReconnectBackoff`],
//! periodic [`HeartbeatData`] emission, blocking command execution via
//! [`V3CommandExecutor`], and graceful `watch::Receiver<bool>` shutdown.
//! Commands run beside the heartbeat, so a long package update does not make
//! the device look offline.

use std::sync::Arc;
use std::time::Duration;

use labtether_agent_security::CommandStop;
use labtether_protocol::{CommandRequestData, HeartbeatData, LOGS_FEATURE};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::{Instant, MissedTickBehavior};

use crate::ws_transport::{
    self, AgentCommandReply, AgentWsFrame, AgentWsSession, ReconnectBackoff, WsTransportConfig,
};

mod access;
mod files;
mod logs;
mod stacks;
mod terminals;

use access::AfterRefusal;
pub use access::{DeviceAccess, Secret, set_aside, set_aside_path};
use files::FileSession;
pub use files::{FileReplies, V3FileService};
pub use logs::{LogQueue, V3LogReader};
use stacks::StackSession;
pub use stacks::{V3StackService, watch_stacks};
use terminals::Shells;
pub use terminals::{V3TerminalLink, V3Terminals};

/// The wait after the Hub refused everything this device has.
const REFUSED_WAIT: Duration = Duration::from_secs(60);
const MIN_HEARTBEAT_INTERVAL: Duration = Duration::from_millis(50);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
/// Commands carried out at the same time; more are refused.
const MAX_RUNNING_COMMANDS: usize = 8;

/// A change in the connection to the Hub, for whoever reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum V3LinkEvent {
    Connected,
    Disconnected,
    /// A connection attempt failed, in plain words.
    Failed(String),
    /// The Hub does not let this device in, in plain words. `known_device`:
    /// it already has this device, with other access.
    Refused {
        message: String,
        known_device: bool,
    },
}

/// Configuration for [`run_v3_agent_loop`].
#[derive(Clone, Debug)]
pub struct V3AgentLoopConfig {
    /// `agent_token` in here is replaced by what `access` holds.
    pub transport: WsTransportConfig,
    pub access: DeviceAccess,
    pub heartbeat_interval: Duration,
    pub max_reconnect_attempts: Option<u32>,
    /// Told about each connection change, when set.
    pub link: Option<mpsc::UnboundedSender<V3LinkEvent>>,
}

impl V3AgentLoopConfig {
    fn report(&self, event: V3LinkEvent) {
        if let Some(link) = &self.link {
            let _ = link.send(event);
        }
    }

    /// Host and port of the Hub, for messages.
    fn hub(&self) -> String {
        self.transport
            .url
            .split_once("://")
            .map_or(self.transport.url.as_str(), |(_, rest)| rest)
            .split(['/', '?'])
            .next()
            .unwrap_or_default()
            .to_owned()
    }
}

/// Counters returned when [`run_v3_agent_loop`] exits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct V3LoopStats {
    pub connections: u64,
    pub heartbeats_sent: u64,
    pub commands_handled: u64,
    pub reconnect_errors: u64,
}

/// Executes inbound Hub commands on Tokio's blocking worker pool.
pub trait V3CommandExecutor: Send + Sync + 'static {
    fn execute(&self, command: CommandRequestData) -> AgentCommandReply;

    /// The same, for a device that can end a command: `stop` is used when the connection to the
    /// Hub ends or the agent stops.
    fn execute_until(&self, command: CommandRequestData, stop: &CommandStop) -> AgentCommandReply {
        let _ = stop;
        self.execute(command)
    }

    /// The shells of this device, when it offers a terminal.
    fn terminals(&self) -> Option<Arc<dyn V3Terminals>> {
        None
    }

    /// What reads and changes files for the Hub, on a device that offers them.
    fn files(&self) -> Option<Arc<dyn V3FileService>> {
        None
    }

    /// What runs Compose stacks for the Hub, on a device that has Docker.
    fn stacks(&self) -> Option<Arc<dyn V3StackService>> {
        None
    }

    /// The lines that wait for the Hub, on a device that reads its system log. The reading begins
    /// with the first call.
    fn logs(&self) -> Option<Arc<LogQueue>> {
        None
    }

    /// How many terminals and screens people have open on this device.
    fn open_sessions(&self) -> usize {
        self.terminals().map_or(0, |shells| shells.open())
    }
}

/// Supplies heartbeat payloads sent on connect and each heartbeat interval.
pub trait V3HeartbeatProvider: Send + Sync + 'static {
    fn sample(&self) -> HeartbeatData;
}

enum SessionOutcome {
    Shutdown,
    Disconnected,
    /// A credential was saved: connect again with it at once.
    UseCredential,
}

async fn wait_for_shutdown(shutdown: &mut watch::Receiver<bool>) {
    while !*shutdown.borrow_and_update() {
        if shutdown.changed().await.is_err() {
            return;
        }
    }
}

async fn wait(delay: Duration, shutdown: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        biased;
        () = wait_for_shutdown(shutdown) => false,
        () = tokio::time::sleep(delay) => true,
    }
}

async fn close_session(session: &mut AgentWsSession) {
    match tokio::time::timeout(CLOSE_TIMEOUT, session.close()).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => log::warn!("v3 WebSocket close failed: {err}"),
        Err(_) => log::warn!("v3 WebSocket close timed out"),
    }
}

type Finished = (String, AgentCommandReply);

/// Ends the commands of a connection together with it, however it ends.
#[derive(Default)]
struct StopWithSession(CommandStop);

impl Drop for StopWithSession {
    fn drop(&mut self) {
        self.0.stop();
    }
}

fn start_command(
    running: &mut JoinSet<Finished>,
    executor: &Arc<dyn V3CommandExecutor>,
    request_id: String,
    command: CommandRequestData,
    stop: &CommandStop,
) {
    let stop = stop.clone();
    let exec = Arc::clone(executor);
    let busy = running.len() >= MAX_RUNNING_COMMANDS;
    running.spawn(async move {
        if busy {
            let reply = error_reply("The device is busy with other commands.");
            return (request_id, reply);
        }
        let work = move || exec.execute_until(command, &stop);
        let reply = match tokio::task::spawn_blocking(work).await {
            Ok(reply) => reply,
            Err(err) => {
                log::error!("v3 command execution task failed: {err}");
                error_reply("command execution failed")
            }
        };
        (request_id, reply)
    });
}

fn error_reply(output: &str) -> AgentCommandReply {
    AgentCommandReply {
        status: "error".to_owned(),
        output: output.to_owned(),
        exit_code: None,
    }
}

async fn send_finished(
    session: &mut AgentWsSession,
    finished: Result<Finished, tokio::task::JoinError>,
    stats: &mut V3LoopStats,
) -> bool {
    let (request_id, reply) = match finished {
        Ok(finished) => finished,
        Err(err) => {
            log::error!("v3 command task failed: {err}");
            return true;
        }
    };
    if let Err(err) = session.send_reply(request_id, reply).await {
        log::warn!("v3 command reply send failed: {err}");
        return false;
    }
    stats.commands_handled += 1;
    true
}

/// Answers what finishes within [`CLOSE_TIMEOUT`], so a restart the Hub asked
/// for is reported before the operating system stops the agent.
async fn finish_commands(
    session: &mut AgentWsSession,
    running: &mut JoinSet<Finished>,
    stats: &mut V3LoopStats,
) {
    let drain = async {
        while let Some(finished) = running.join_next().await {
            if !send_finished(session, finished, stats).await {
                return;
            }
        }
    };
    if tokio::time::timeout(CLOSE_TIMEOUT, drain).await.is_err() {
        log::warn!("stopping while a command is still running");
    }
}

async fn run_session(
    mut session: AgentWsSession,
    access: &mut DeviceAccess,
    heartbeat_interval: Duration,
    heartbeat_provider: &Arc<dyn V3HeartbeatProvider>,
    executor: &Arc<dyn V3CommandExecutor>,
    shutdown: &mut watch::Receiver<bool>,
    stats: &mut V3LoopStats,
) -> SessionOutcome {
    if *shutdown.borrow() {
        close_session(&mut session).await;
        return SessionOutcome::Shutdown;
    }
    if let Err(err) = session.send_heartbeat(heartbeat_provider.sample()).await {
        log::warn!("v3 initial heartbeat send failed: {err}");
        return SessionOutcome::Disconnected;
    }
    stats.heartbeats_sent += 1;

    let interval = heartbeat_interval.max(MIN_HEARTBEAT_INTERVAL);
    let mut ticker = tokio::time::interval_at(Instant::now() + interval, interval);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut running: JoinSet<Finished> = JoinSet::new();
    let stop = StopWithSession::default();
    let mut shells = Shells::connect(executor);
    let (files, mut file_answers) = FileSession::new(executor.files());
    let (stacks, mut stack_answers) = StackSession::new(executor.stacks());
    let takes_logs = session.hub_takes(LOGS_FEATURE);
    let logs = takes_logs.then(|| executor.logs()).flatten();

    loop {
        tokio::select! {
            biased;
            () = wait_for_shutdown(shutdown) => {
                shells.end();
                stop.0.stop();
                finish_commands(&mut session, &mut running, stats).await;
                close_session(&mut session).await;
                return SessionOutcome::Shutdown;
            }
            Some(finished) = running.join_next(), if !running.is_empty() => {
                if !send_finished(&mut session, finished, stats).await {
                    return SessionOutcome::Disconnected;
                }
            }
            _ = ticker.tick() => {
                if let Err(err) = session.send_heartbeat(heartbeat_provider.sample()).await {
                    log::warn!("v3 heartbeat send failed: {err}");
                    return SessionOutcome::Disconnected;
                }
                stats.heartbeats_sent += 1;
            }
            frame = session.recv_frame() => match frame {
                Ok(Some(AgentWsFrame::Command { request_id, command })) => {
                    start_command(&mut running, executor, request_id, command, &stop.0);
                }
                Ok(Some(AgentWsFrame::FileRequest { request_id, request })) => {
                    files.handle(request_id, request);
                }
                Ok(Some(AgentWsFrame::StackRequest { request_id, request })) => {
                    stacks.handle(request_id, request);
                }
                Ok(Some(AgentWsFrame::DeviceCredential { asset_id, credential })) => {
                    match access.save(&asset_id, credential) {
                        Ok(true) => {
                            finish_commands(&mut session, &mut running, stats).await;
                            close_session(&mut session).await;
                            return SessionOutcome::UseCredential;
                        }
                        Ok(false) => log::warn!("the Hub sent a device credential that is not usable here"),
                        Err(err) => log::error!(
                            "cannot save the device credential: {err}. The enrollment token stays in use."
                        ),
                    }
                }
                Ok(Some(AgentWsFrame::Error { message, .. })) => {
                    log::warn!("v3 Hub sent error frame: {message}");
                }
                Ok(Some(frame)) => shells.receive(frame),
                Ok(None) => {
                    log::info!("v3 Hub closed WebSocket session");
                    return SessionOutcome::Disconnected;
                }
                Err(err) => {
                    log::warn!("v3 WebSocket receive failed: {err}");
                    return SessionOutcome::Disconnected;
                }
            },
            Some(answer) = file_answers.recv() => {
                if let Err(err) = session.send_frame(&answer).await {
                    log::warn!("v3 file answer send failed: {err}");
                    return SessionOutcome::Disconnected;
                }
            }
            Some(answer) = stack_answers.recv() => {
                if let Err(err) = session.send_frame(&answer).await {
                    log::warn!("v3 stack answer send failed: {err}");
                    return SessionOutcome::Disconnected;
                }
            }
            batch = logs::next_batch(logs.as_deref()) => {
                let frame = AgentWsFrame::LogBatch { batch };
                if let Err(err) = session.send_frame(&frame).await {
                    log::warn!("v3 log lines send failed: {err}");
                    if let (Some(logs), AgentWsFrame::LogBatch { batch }) = (&logs, frame) {
                        logs.put_back(batch);
                    }
                    return SessionOutcome::Disconnected;
                }
            }
            // Last, so a flood of output never delays the arms above.
            Some(frame) = shells.next(), if shells.is_offered() => {
                if let Err(err) = session.send_frame(&frame).await {
                    log::warn!("v3 terminal output send failed: {err}");
                    return SessionOutcome::Disconnected;
                }
            }
        }
    }
}

/// Runs the v3 agent WebSocket session and reconnect loop until shutdown or attempt cap.
pub async fn run_v3_agent_loop(
    mut cfg: V3AgentLoopConfig,
    heartbeat_provider: Arc<dyn V3HeartbeatProvider>,
    executor: Arc<dyn V3CommandExecutor>,
    mut shutdown: watch::Receiver<bool>,
) -> V3LoopStats {
    let mut stats = V3LoopStats::default();
    if *shutdown.borrow() {
        return stats;
    }

    let mut backoff = ReconnectBackoff::new();
    let mut failed_attempts: u32 = 0;

    loop {
        cfg.transport.agent_token = cfg.access.secret().to_owned();
        let connect = tokio::select! {
            biased;
            () = wait_for_shutdown(&mut shutdown) => return stats,
            res = ws_transport::connect_and_register(&cfg.transport) => res,
        };
        let session = match connect {
            Ok(session) => session,
            Err(err) => {
                stats.reconnect_errors += 1;
                failed_attempts = failed_attempts.saturating_add(1);
                let plain = err.plain(&cfg.hub());
                log::warn!("not connected: {plain} ({err})");
                let mut delay = backoff.next_delay();
                if err.is_refusal() && cfg.access.refused() == AfterRefusal::Wait {
                    delay = delay.max(REFUSED_WAIT);
                    cfg.report(V3LinkEvent::Refused {
                        message: plain,
                        known_device: err.is_known_device(),
                    });
                } else {
                    cfg.report(V3LinkEvent::Failed(plain));
                }
                if cfg
                    .max_reconnect_attempts
                    .is_some_and(|max| failed_attempts >= max)
                {
                    return stats;
                }
                if !wait(delay, &mut shutdown).await {
                    return stats;
                }
                continue;
            }
        };

        backoff.reset();
        failed_attempts = 0;
        stats.connections += 1;
        log::info!("connected to {}", cfg.hub());
        cfg.access.accepted();
        cfg.report(V3LinkEvent::Connected);

        match run_session(
            session,
            &mut cfg.access,
            cfg.heartbeat_interval,
            &heartbeat_provider,
            &executor,
            &mut shutdown,
            &mut stats,
        )
        .await
        {
            SessionOutcome::Shutdown => return stats,
            SessionOutcome::UseCredential => {
                log::info!("saved this device's own credential; connecting with it");
            }
            SessionOutcome::Disconnected => {
                cfg.report(V3LinkEvent::Disconnected);
                if !wait(backoff.next_delay(), &mut shutdown).await {
                    return stats;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
