//! Updates with a release server and devices made for the test. The keys are made here too.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use axum::Router;
use labtether_client_core::agent_updates::{AgentUpdateRun, AgentUpdateStep, StepState};
use labtether_hub_core::operations::{
    CreateUpdatePlanRequest, RolloutStrategy, SettingKey, SettingSource, SettingValue,
    UpdatePlanner,
};
use labtether_protocol::{AGENT_STAYED_BUSY, HeartbeatData};
use labtether_release_trust::release_files::{make_manifest, program_name, sign_folder};
use labtether_release_trust::signing::ReleaseKey;
use labtether_release_trust::{Kind, System};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

use super::run::Starter;
use super::*;
use crate::AppState;
use crate::ws_broker::{BrokerFrame, CommandReply};

const OLD: &str = "3.0.0";
const NEW: &str = "3.0.1";

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lt-agent-updates-{}-{count}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir_all(folder.join("release")).unwrap();
        Self(folder)
    }

    fn release(&self) -> PathBuf {
        self.0.join("release")
    }

    fn program(&self) -> PathBuf {
        self.release()
            .join(program_name(Kind::Agent, NEW, System::Linux, "amd64"))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A Hub of version 3.0.1 with a signed release on a server.
struct Hub {
    app: AppState,
    updates: AgentUpdateState,
    folder: Folder,
}

impl Hub {
    /// `trusted` is the key that this Hub has, else the one that signed the release.
    async fn new(trusted: Option<&ReleaseKey>) -> Self {
        let folder = Folder::new();
        let key = ReleaseKey::generate().unwrap();
        let program = format!("a program with {}", key.public().line());
        std::fs::write(folder.program(), program).unwrap();
        let helper = program_name(Kind::ScreenHelper, NEW, System::Linux, "amd64");
        std::fs::write(folder.release().join(helper), "the helper").unwrap();
        let own = TrustedKeys::parse(&key.public().line()).unwrap();
        let manifest = make_manifest(&folder.release(), NEW).unwrap();
        std::fs::write(
            folder.release().join("agent-manifest.json"),
            manifest.to_json(),
        )
        .unwrap();
        let signature = sign_folder(&folder.release(), NEW, &[key], &own).unwrap();
        let signature = serde_json::to_vec(&signature).unwrap();
        std::fs::write(folder.release().join("agent-manifest.json.sig"), signature).unwrap();

        let app = AppState::with_tokens("api", "agents");
        let parts = Parts {
            api_tokens: Arc::clone(app.api_tokens()),
            access: app.access().clone(),
            devices: app.devices().clone(),
            engine: Arc::clone(app.engine()),
            audit: app.audit().clone(),
            fleet: app.fleet().clone(),
            ops: app.ops_control().clone(),
        };
        let keys = trusted.map_or(own, |key| TrustedKeys::parse(&key.public().line()).unwrap());
        let updates = AgentUpdateState::with_keys(parts, NEW, Ok(keys));
        let hub = Self {
            app,
            updates,
            folder,
        };
        let address = hub.serve().await;
        let data = hub.folder.0.join("data");
        hub.updates
            .set_source(ReleaseSource::new(&data, Some(address), None));
        hub
    }

    async fn serve(&self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let release = self.folder.release();
        let get = axum::routing::get(
            |axum::extract::Path(name): axum::extract::Path<String>| async move {
                std::fs::read(release.join(name)).map_err(|_| axum::http::StatusCode::NOT_FOUND)
            },
        );
        let app = Router::new().route("/{name}", get);
        tokio::spawn(async move { axum::serve(listener, app).await });
        address
    }

    async fn heartbeat(&self, id: &str, version: &str, standing: &str, last: Option<&str>) {
        let mut metadata = std::collections::BTreeMap::from([
            ("agent_version".to_owned(), version.to_owned()),
            ("agent_update".to_owned(), standing.to_owned()),
        ]);
        metadata.extend(last.map(|last| ("agent_update_last".to_owned(), last.to_owned())));
        let heartbeat = HeartbeatData {
            asset_id: id.to_owned(),
            name: id.to_owned(),
            platform: "linux".to_owned(),
            metadata,
            ..HeartbeatData::default()
        };
        let engine = self.app.engine();
        engine.accept_heartbeat(&heartbeat).await.unwrap();
    }

    /// A connected device. `works` is whether its new agent connects.
    async fn device(&self, id: &'static str, standing: &'static str, works: bool) {
        self.heartbeat(id, OLD, standing, None).await;
        let agents = Arc::clone(self.app.ws().agents());
        let (tx, mut rx) = mpsc::channel(4);
        agents
            .register_session(id, "linux", Vec::new(), tx)
            .unwrap();
        let (app, updates) = (self.app.clone(), self.updates.clone());
        let folder = Folder::new();
        let hub = Self {
            app,
            updates,
            folder,
        };
        tokio::spawn(async move {
            while let Some(frame) = rx.recv().await {
                let BrokerFrame::Command {
                    request_id,
                    command,
                    ..
                } = frame
                else {
                    continue;
                };
                let attempt = command.command.split(':').nth(2).unwrap();
                let reply = CommandReply {
                    status: "ok".to_owned(),
                    output: "{}".to_owned(),
                    exit_code: Some(0),
                };
                agents.resolve_reply(&request_id, reply);
                let (runs, message) = if works {
                    (NEW, "")
                } else {
                    (OLD, "It did not connect to the Hub within 2 minutes.")
                };
                let last = format!(
                    r#"{{"attempt":"{attempt}","from":"{OLD}","to":"{NEW}","ok":{works},"message":"{message}","at_unix":5}}"#
                );
                hub.heartbeat(id, runs, standing, Some(&last)).await;
            }
        });
    }

    /// A connected device whose work does not end in time.
    async fn busy_device(&self, id: &str) {
        self.heartbeat(id, OLD, "on", None).await;
        let agents = Arc::clone(self.app.ws().agents());
        let (tx, mut rx) = mpsc::channel(4);
        agents
            .register_session(id, "linux", Vec::new(), tx)
            .unwrap();
        tokio::spawn(async move {
            while let Some(frame) = rx.recv().await {
                if let BrokerFrame::Command { request_id, .. } = frame {
                    let output = serde_json::json!({ "error": AGENT_STAYED_BUSY });
                    let reply = CommandReply {
                        status: "error".to_owned(),
                        output: output.to_string(),
                        exit_code: Some(1),
                    };
                    agents.resolve_reply(&request_id, reply);
                }
            }
        });
    }

    async fn finished(&self) -> AgentUpdateRun {
        let look = async {
            loop {
                let run = self.updates.overview().await.unwrap().run;
                if let Some(run) = run.filter(|run| !run.is_running()) {
                    return run;
                }
                sleep(Duration::from_millis(20)).await;
            }
        };
        timeout(Duration::from_secs(20), look).await.unwrap()
    }

    async fn update(&self, ids: &[&str]) -> Result<UpdatePlan, String> {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        let starter = Starter::Person("demo".to_owned());
        let started = self.updates.start(&ids, starter).await;
        started.map_err(|err| err.message().to_owned())
    }
}

/// Risk: after a device fails to come back, the Hub goes on and breaks the next ones too, or
/// says that a device was updated when it still has the old agent.
#[tokio::test]
async fn an_update_stops_at_the_first_device_that_does_not_come_back() {
    let hub = Hub::new(None).await;
    hub.device("nas01", "on", true).await;
    hub.device("nas02", "on", false).await;
    hub.device("nas03", "on", true).await;
    hub.update(&["nas01", "nas02", "nas03"]).await.unwrap();
    let again = hub.update(&["nas03"]).await.unwrap_err();
    assert_eq!(again, "An update of agents is already running.");

    let run = hub.finished().await;
    let states: Vec<StepState> = run.devices.iter().map(|device| device.state).collect();
    let expected = [StepState::Updated, StepState::Failed, StepState::Skipped];
    assert_eq!(states, expected, "{run:?}");
    assert_eq!(run.devices[0].message, "nas01 updated to 3.0.1");
    assert_eq!(
        run.devices[1].message,
        "nas02 still has 3.0.0: It did not connect to the Hub within 2 minutes."
    );
    let seen = hub.updates.overview().await.unwrap();
    let versions: Vec<&str> = seen.devices.iter().map(|d| d.version.as_str()).collect();
    assert_eq!(versions, [NEW, OLD, OLD]);

    // The rest is not updated by itself either, until a person got a device through.
    assert!(seen.automatic_stopped.is_some());
    hub.updates.update_by_itself().await.unwrap();
    assert!(!hub.finished().await.is_running());
    assert_eq!(hub.finished().await.started_by, "demo");
}

/// Risk: the Hub updates a device that allows it only by hand, one that is turned off, or any
/// device after a person turned automatic updates off.
#[tokio::test]
async fn automatic_updates_reach_only_devices_that_allow_them() {
    let hub = Hub::new(None).await;
    hub.device("nas01", "on", true).await;
    hub.device("nas02", "manual", true).await;
    hub.device("nas03", "off", true).await;
    hub.updates.releases().check().await.unwrap();
    let set = |on: bool| {
        let settings = hub.app.ops_control().settings();
        let value = SettingValue::Boolean(on);
        let key = SettingKey::AutomaticAgentUpdates;
        let mut settings = settings.write().unwrap();
        settings
            .set(key, value, SettingSource::Ui, "demo", 1)
            .unwrap();
    };
    set(false);
    hub.updates.update_by_itself().await.unwrap();
    assert!(hub.updates.overview().await.unwrap().run.is_none());

    set(true);
    hub.updates.update_by_itself().await.unwrap();
    let run = hub.finished().await;
    let ids: Vec<&str> = run.devices.iter().map(|d| d.asset_id.as_str()).collect();
    assert_eq!(ids, ["nas01"]);

    let refused = hub.update(&["nas03"]).await.unwrap_err();
    assert_eq!(
        refused,
        "nas03 cannot be updated from here. Updates are turned off on this device."
    );
    hub.update(&["nas02"]).await.unwrap();
    assert_eq!(hub.finished().await.devices[0].state, StepState::Updated);
}

/// Risk: the Hub hands out a release that LabTether did not sign, or a program that was
/// changed on its way, and every device spends its time on refusing it.
#[tokio::test]
async fn only_the_signed_release_is_handed_out() {
    let other = ReleaseKey::generate().unwrap();
    let hub = Hub::new(Some(&other)).await;
    hub.device("nas01", "on", true).await;
    let refused = hub.update(&["nas01"]).await.unwrap_err();
    assert_eq!(refused, "The release has no signature of LabTether.");
    assert!(!hub.updates.releases().describe().ready);

    let hub = Hub::new(None).await;
    hub.device("nas01", "on", true).await;
    let helper = program_name(Kind::ScreenHelper, NEW, System::Linux, "amd64");
    let served = hub.updates.releases().clone();
    served.prepare(System::Linux).await.unwrap();
    let (path, _) = served.program_named(&helper).await.unwrap().unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"the helper");

    let hub = Hub::new(None).await;
    hub.device("nas01", "on", true).await;
    let release = hub.updates.releases().check().await.unwrap();
    let mut changed = std::fs::read(hub.folder.program()).unwrap();
    changed[0] ^= 1;
    std::fs::write(hub.folder.program(), changed).unwrap();
    hub.update(&["nas01"]).await.unwrap();
    let run = hub.finished().await;
    let name = &release.manifest.files()[0].name;
    let problem = format!("{name} is not the program that was signed.");
    assert_eq!(run.problem, Some(problem));
    assert_eq!(run.devices[0].state, StepState::Skipped);
}

/// Two updates of the same second have no order.
const NEXT_SECOND: Duration = Duration::from_millis(1100);

/// Risk: a person stops an update, and a minute later the Hub goes on by itself.
#[tokio::test]
async fn a_stopped_update_stays_stopped() {
    let hub = Hub::new(None).await;
    hub.device("nas01", "on", true).await;
    hub.device("nas02", "on", true).await;
    hub.update(&["nas01", "nas02"]).await.unwrap();
    hub.updates.stop("demo").await.unwrap();
    let run = hub.finished().await;
    assert_eq!(run.problem.as_deref(), Some("Stopped by demo."));
    let skipped = |step: &AgentUpdateStep| step.state == StepState::Skipped;
    assert!(run.devices.iter().all(skipped), "{run:?}");
    let again = hub.updates.stop("demo").await.unwrap_err();
    assert_eq!(again.message(), "No update of agents is running.");

    hub.updates.update_by_itself().await.unwrap();
    assert_eq!(hub.finished().await.plan_id, run.plan_id);
    sleep(NEXT_SECOND).await;
    hub.update(&["nas01"]).await.unwrap();
    hub.finished().await;
    sleep(NEXT_SECOND).await;
    hub.updates.update_by_itself().await.unwrap();
    assert_eq!(
        hub.finished().await.devices[0].message,
        "nas02 updated to 3.0.1"
    );
}

/// Risk: one device that is always busy ends the updates of all the others, or the Hub asks it
/// again every minute.
#[tokio::test]
async fn a_busy_device_does_not_hold_up_the_others() {
    let hub = Hub::new(None).await;
    hub.busy_device("nas01").await;
    hub.device("nas02", "on", true).await;
    hub.device("nas03", "on", true).await;
    hub.updates.releases().check().await.unwrap();
    hub.updates.update_by_itself().await.unwrap();
    let run = hub.finished().await;
    let states: Vec<StepState> = run.devices.iter().map(|device| device.state).collect();
    let expected = [StepState::Failed, StepState::Updated, StepState::Updated];
    assert_eq!(states, expected, "{run:?}");
    let expected = "nas01 could not update its agent: It did not finish its work in time.";
    assert_eq!(run.devices[0].message, expected);
    let seen = hub.updates.overview().await.unwrap();
    assert_eq!(seen.automatic_stopped, None);

    sleep(NEXT_SECOND).await;
    hub.updates.update_by_itself().await.unwrap();
    assert_eq!(hub.finished().await.plan_id, run.plan_id);
}

/// Risk: the Hub restarts while a device updates, and says for ever that the device failed,
/// although it has the new version.
#[tokio::test]
async fn a_device_that_went_on_alone_counts_as_updated() {
    let hub = Hub::new(None).await;
    for (id, version) in [("nas01", NEW), ("nas02", OLD)] {
        hub.heartbeat(id, version, "on", None).await;
    }
    let mut planner = UpdatePlanner::new();
    let request = CreateUpdatePlanRequest {
        plan_id: "p1".to_owned(),
        name: run::plan_name(NEW),
        strategy: RolloutStrategy::Canary,
        batch_size: 1,
        failure_threshold: 1,
        target_assets: vec!["nas01".to_owned(), "nas02".to_owned()],
        scopes: Vec::new(),
        dry_run: false,
        created_by: "demo".to_owned(),
    };
    planner.create_plan(request, 1).unwrap();
    planner.start_target("p1", "nas01", 2).unwrap();
    let failed = UpdateTargetState::Failed;
    let ended = planner.record_target_result("p1", "nas01", failed, HUB_RESTARTED, 3);
    let run = run_record(
        ended.unwrap(),
        &hub.updates.versions().await.unwrap(),
        |_| None,
    );
    let states: Vec<StepState> = run.devices.iter().map(|device| device.state).collect();
    assert_eq!(states, [StepState::Updated, StepState::Skipped]);
    assert_eq!(run.devices[0].message, "nas01 updated to 3.0.1");
    assert_eq!(run.problem.as_deref(), Some(HUB_RESTARTED));
}
