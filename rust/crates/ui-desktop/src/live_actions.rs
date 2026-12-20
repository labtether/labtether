//! Live realtime WebSocket event applier and UI mutation mappers for `DesktopState`.

use labtether_ui_state::{
    AlertSummary, AutomationUiEvent, ConnectionState, ContainerAction, DesktopState, InfraUiEvent,
    NodeSummary,
};
use serde_json::Value;

use crate::live_ws::{RealtimePushEvent, WsSubscriberUpdate};

const FAIL_STATUSES: &[&str] = &[
    "failed",
    "error",
    "failure",
    "timeout",
    "timed_out",
    "cancelled",
    "canceled",
    "denied",
    "rejected",
];
const OK_STATUSES: &[&str] = &["ok", "succeeded", "success", "completed", "passed"];

/// Result of applying a realtime Hub update onto [`DesktopState`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RealtimeApplySummary {
    pub state_changed: bool,
    pub notification: Option<String>,
}

/// Hub API mutation requested by a desktop UI interaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveMutationRequest {
    AckAlert {
        asset_id: String,
    },
    RunAction {
        action_id: String,
    },
    ContainerAction {
        container_id: String,
        action: ContainerAction,
    },
}

/// Applies a single Hub push event onto `state` and returns any factual notification.
pub fn apply_realtime_push_event(
    state: &mut DesktopState,
    event: &RealtimePushEvent,
) -> RealtimeApplySummary {
    use RealtimePushEvent::*;
    match event {
        AgentConnected {
            asset_id,
            platform,
            capabilities,
        } => on_connected(state, asset_id, platform, capabilities),
        AgentDisconnected { asset_id } => on_disconnected(state, asset_id),
        HeartbeatReceived {
            asset_id,
            heartbeat,
        } => on_heartbeat(state, asset_id, heartbeat),
        AlertChanged {
            asset_id,
            active,
            acknowledged,
            summary,
        } => on_alert(state, asset_id, *active, *acknowledged, summary),
        CommandCompleted {
            asset_id,
            request_id: _,
            reply,
        } => on_command(state, asset_id, reply),
        TerminalOutput { session_id, data } => on_terminal(state, session_id, data),
    }
}

/// Applies a WebSocket subscriber lifecycle update or event onto `state`.
pub fn apply_ws_subscriber_update(
    state: &mut DesktopState,
    update: WsSubscriberUpdate,
) -> RealtimeApplySummary {
    match update {
        WsSubscriberUpdate::Connected => {
            let changed =
                state.connection != ConnectionState::Connected || state.last_error.is_some();
            state.mark_connected();
            state.clear_error();
            out(changed, None)
        }
        WsSubscriberUpdate::Event(event) => apply_realtime_push_event(state, &event),
        WsSubscriberUpdate::Disconnected(reason) => {
            let msg = non_empty(&reason).unwrap_or("Hub event stream disconnected");
            state.record_disconnect(msg);
            state.set_error(msg);
            out(true, Some(msg.to_owned()))
        }
    }
}

/// Maps an automation UI click into a Hub mutation request when network dispatch is needed.
pub fn mutation_for_automation_event(event: &AutomationUiEvent) -> Option<LiveMutationRequest> {
    let AutomationUiEvent::RunAction { id } = event else {
        return None;
    };
    non_empty(id).map(|id| LiveMutationRequest::RunAction {
        action_id: id.into(),
    })
}

/// Maps an infrastructure UI click into a Hub mutation request when network dispatch is needed.
pub fn mutation_for_infra_event(event: &InfraUiEvent) -> Option<LiveMutationRequest> {
    let InfraUiEvent::RequestContainerAction {
        container_id,
        action,
    } = event
    else {
        return None;
    };
    non_empty(container_id).map(|id| LiveMutationRequest::ContainerAction {
        container_id: id.into(),
        action: *action,
    })
}

fn on_connected(
    state: &mut DesktopState,
    asset_id: &str,
    platform: &str,
    caps: &[String],
) -> RealtimeApplySummary {
    let Some(id) = non_empty(asset_id) else {
        return RealtimeApplySummary::default();
    };
    let plat = platform.trim();
    let (name, changed) = with_nodes(state, |nodes| {
        if let Some(n) = nodes.iter_mut().find(|n| n.asset_id == id) {
            let mut ch = set_str(&mut n.status, "online");
            if !plat.is_empty() {
                ch |= set_str(&mut n.platform, plat);
            }
            if !caps.is_empty() && n.capabilities.as_slice() != caps {
                n.capabilities = caps.to_vec();
                ch = true;
            }
            (non_empty(&n.name).unwrap_or(id).to_owned(), ch)
        } else {
            nodes.push(NodeSummary {
                asset_id: id.into(),
                name: id.into(),
                status: "online".into(),
                platform: plat.into(),
                capabilities: caps.to_vec(),
                last_seen_unix: 0,
            });
            (id.to_owned(), true)
        }
    });
    out(changed, Some(format!("{name} came online")))
}

fn on_disconnected(state: &mut DesktopState, asset_id: &str) -> RealtimeApplySummary {
    let Some(id) = non_empty(asset_id) else {
        return RealtimeApplySummary::default();
    };
    let (name, changed) = with_nodes(state, |nodes| {
        let Some(n) = nodes.iter_mut().find(|n| n.asset_id == id) else {
            return (None, false);
        };
        (
            Some(non_empty(&n.name).unwrap_or(id).to_owned()),
            set_str(&mut n.status, "offline"),
        )
    });
    name.map_or_else(RealtimeApplySummary::default, |name| {
        out(changed, Some(format!("{name} went offline")))
    })
}

fn on_heartbeat(state: &mut DesktopState, asset_id: &str, hb: &Value) -> RealtimeApplySummary {
    let Some(id) = non_empty(asset_id) else {
        return RealtimeApplySummary::default();
    };
    let status = json_str(hb, "status");
    let name = json_str(hb, "hostname").or_else(|| json_str(hb, "name"));
    let seen = hb
        .get("last_seen_unix")
        .and_then(Value::as_i64)
        .filter(|&ts| ts > 0);
    let ((), ch) = with_nodes(state, |nodes| {
        let Some(n) = nodes.iter_mut().find(|n| n.asset_id == id) else {
            return ((), false);
        };
        let mut ch = status.is_some_and(|v| set_str(&mut n.status, v));
        ch |= name.is_some_and(|v| set_str(&mut n.name, v));
        if let Some(ts) = seen
            && n.last_seen_unix != ts
        {
            n.last_seen_unix = ts;
            ch = true;
        }
        ((), ch)
    });
    out(ch, None)
}

fn on_alert(
    state: &mut DesktopState,
    asset_id: &str,
    active: bool,
    acknowledged: bool,
    summary: &str,
) -> RealtimeApplySummary {
    let Some(id) = non_empty(asset_id) else {
        return RealtimeApplySummary::default();
    };
    let text = summary.trim();
    let resolved = display_name(state, id);
    let mut alerts = state.alerts.clone();
    let (ch, notify, body) = if let Some(a) = alerts.iter_mut().find(|a| a.asset_id == id) {
        let was_open = a.active && !a.acknowledged;
        let mut ch = a.active != active || a.acknowledged != acknowledged;
        a.active = active;
        a.acknowledged = acknowledged;
        if !text.is_empty() {
            ch |= set_str(&mut a.summary, text);
        }
        if a.asset_name.trim().is_empty() && resolved != id {
            ch |= set_str(&mut a.asset_name, &resolved);
        }
        let who = (active && !acknowledged && !was_open)
            .then(|| non_empty(&a.asset_name).unwrap_or(id).to_owned());
        (ch, who, a.summary.clone())
    } else if active {
        alerts.push(AlertSummary {
            asset_id: id.into(),
            asset_name: resolved.clone(),
            summary: text.into(),
            active: true,
            acknowledged,
            updated_unix: 0,
        });
        (true, (!acknowledged).then_some(resolved), text.to_owned())
    } else {
        return RealtimeApplySummary::default();
    };
    if ch {
        state.set_alerts(alerts);
    }
    let msg = notify.map(|n| {
        if body.is_empty() {
            format!("{n}: alert active")
        } else {
            format!("{n}: {body}")
        }
    });
    out(ch, msg)
}

fn on_command(state: &DesktopState, asset_id: &str, reply: &Value) -> RealtimeApplySummary {
    let host = display_name(state, asset_id);
    let st = json_str(reply, "status").map(str::to_ascii_lowercase);
    let code = reply.get("exit_code").and_then(Value::as_i64);
    let failed =
        code.is_some_and(|c| c != 0) || st.as_deref().is_some_and(|s| FAIL_STATUSES.contains(&s));
    let ok = !failed
        && (st.as_deref().is_some_and(|s| OK_STATUSES.contains(&s))
            || (st.is_none() && code == Some(0)));
    let label = match (failed, ok) {
        (true, _) => "command failed",
        (_, true) => "command completed",
        _ => "command finished",
    };
    out(false, Some(format!("{host}: {label}")))
}

fn on_terminal(state: &mut DesktopState, session_id: &str, data: &str) -> RealtimeApplySummary {
    let Some(id) = non_empty(session_id) else {
        return RealtimeApplySummary::default();
    };
    if state.access.terminal.active_session_id.as_deref() != Some(id)
        || data.lines().next().is_none()
    {
        return RealtimeApplySummary::default();
    }
    state.access.terminal.append_chunk(data);
    out(!state.access.terminal.lines().is_empty(), None)
}

fn with_nodes<T>(
    state: &mut DesktopState,
    f: impl FnOnce(&mut Vec<NodeSummary>) -> (T, bool),
) -> (T, bool) {
    let mut nodes = state.nodes.clone();
    let (val, ch) = f(&mut nodes);
    if ch {
        state.set_nodes(nodes);
    }
    (val, ch)
}

fn display_name(state: &DesktopState, asset_id: &str) -> String {
    let Some(id) = non_empty(asset_id) else {
        return "Device".into();
    };
    let from_node = state
        .nodes
        .iter()
        .find(|n| n.asset_id == id)
        .and_then(|n| non_empty(&n.name));
    let from_alert = state
        .alerts
        .iter()
        .find(|a| a.asset_id == id)
        .and_then(|a| non_empty(&a.asset_name));
    from_node.or(from_alert).unwrap_or(id).into()
}

fn out(state_changed: bool, notification: Option<String>) -> RealtimeApplySummary {
    RealtimeApplySummary {
        state_changed,
        notification,
    }
}

fn set_str(slot: &mut String, next: &str) -> bool {
    let ch = slot.as_str() != next;
    if ch {
        slot.clear();
        slot.push_str(next);
    }
    ch
}

fn non_empty(raw: &str) -> Option<&str> {
    let t = raw.trim();
    (!t.is_empty()).then_some(t)
}

fn json_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).and_then(non_empty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use labtether_ui_state::TerminalSessionSummary;
    use serde_json::json;

    fn send(s: &mut DesktopState, e: RealtimePushEvent) -> RealtimeApplySummary {
        apply_realtime_push_event(s, &e)
    }
    fn node(id: &str, name: &str, status: &str) -> NodeSummary {
        NodeSummary {
            asset_id: id.into(),
            name: name.into(),
            status: status.into(),
            platform: "linux".into(),
            capabilities: Vec::new(),
            last_seen_unix: 10,
        }
    }

    /// Risk: connect, heartbeat, or disconnect drop metadata, fabricate nodes, or break sorting.
    #[test]
    fn agent_lifecycle_and_heartbeat_update_nodes_and_preserve_sorting() {
        use RealtimePushEvent::*;
        let mut s = DesktopState::default();
        s.set_nodes(vec![node("n2", "pve01", "offline")]);
        let r = send(
            &mut s,
            AgentConnected {
                asset_id: "n1".into(),
                platform: "linux".into(),
                capabilities: vec!["terminal".into()],
            },
        );
        assert!(r.state_changed && r.notification.as_deref() == Some("n1 came online"));
        assert!(s.nodes.len() == 2 && s.nodes[0].asset_id == "n1");
        let hb = |id: &str, heartbeat| HeartbeatReceived {
            asset_id: id.into(),
            heartbeat,
        };
        assert!(!send(&mut s, hb("x", json!({"status": "online"}))).state_changed);
        let h1 = send(
            &mut s,
            hb("n1", json!({"hostname": "zeta01", "last_seen_unix": 250})),
        );
        assert!(h1.state_changed && h1.notification.is_none());
        assert!(s.nodes[0].name == "pve01" && s.nodes[1].name == "zeta01");
        assert!(s.nodes[1].status == "online" && s.nodes[1].last_seen_unix == 250);
        let h2 = send(
            &mut s,
            hb("n1", json!({"name": "alpha01", "status": "degraded"})),
        );
        assert!(h2.state_changed && s.nodes[0].name == "alpha01");
        assert!(s.nodes[0].status == "degraded" && s.nodes[0].last_seen_unix == 250);
        let off = send(
            &mut s,
            AgentDisconnected {
                asset_id: "n1".into(),
            },
        );
        assert!(off.state_changed && off.notification.as_deref() == Some("alpha01 went offline"));
        assert_eq!(s.nodes[0].status, "offline");
    }

    /// Risk: alerts miss notifications, spam duplicates, lose ack, or keep resolved alerts active.
    #[test]
    fn alert_changed_opens_acknowledges_and_clears_resolved_alert() {
        let mut s = DesktopState::default();
        s.set_nodes(vec![node("n1", "nas01", "online")]);
        let ev = |id: &str, active, acknowledged, sum: &str| RealtimePushEvent::AlertChanged {
            asset_id: id.into(),
            active,
            acknowledged,
            summary: sum.into(),
        };
        let r1 = send(&mut s, ev("n1", true, false, "Disk high"));
        assert!(r1.state_changed && r1.notification.as_deref() == Some("nas01: Disk high"));
        assert!(s.fleet_counts().active_alerts == 1);
        let dup = send(&mut s, ev("n1", true, false, "Disk high"));
        assert!(!dup.state_changed && dup.notification.is_none());
        let ack = send(&mut s, ev("n1", true, true, "Disk high"));
        assert!(ack.state_changed && ack.notification.is_none());
        assert!(s.fleet_counts().active_alerts == 0 && s.alerts[0].acknowledged);
        let res = send(&mut s, ev("n1", false, true, ""));
        assert!(res.state_changed && !s.alerts[0].active && s.active_alerts().is_empty());
        assert!(!send(&mut s, ev("x", false, false, "Done")).state_changed);
        assert_eq!(s.alerts.len(), 1);
    }

    /// Risk: command notices leak bare request IDs or misreport failed commands.
    #[test]
    fn command_completed_formats_concise_status_without_request_id() {
        let mut s = DesktopState::default();
        s.set_nodes(vec![node("n1", "nas01", "online")]);
        let cmd = |req: &str, reply| RealtimePushEvent::CommandCompleted {
            asset_id: "n1".into(),
            request_id: req.into(),
            reply,
        };
        let (ok, err) = (
            send(&mut s, cmd("r1", json!({"status": "ok", "exit_code": 0}))),
            send(&mut s, cmd("r2", json!({"status": "ok", "exit_code": 2}))),
        );
        assert!(
            !ok.state_changed && ok.notification.as_deref() == Some("nas01: command completed")
        );
        assert_eq!(err.notification.as_deref(), Some("nas01: command failed"));
    }

    /// Risk: terminal output mixes lines across sessions or panics with no active session.
    #[test]
    fn terminal_output_appends_active_session_and_ignores_others() {
        let mut s = DesktopState::default();
        let push = |sid: &str, data: &str| RealtimePushEvent::TerminalOutput {
            session_id: sid.into(),
            data: data.into(),
        };
        let sess = |id: &str, h: &str| TerminalSessionSummary {
            session_id: id.into(),
            asset_name: h.into(),
            ..Default::default()
        };
        assert!(!send(&mut s, push("s1", "ignored\n")).state_changed);
        s.access
            .terminal
            .set_sessions(vec![sess("s1", "nas01"), sess("s2", "pve01")]);
        assert!(s.access.terminal.select_session(Some("s1".into())));
        assert!(!send(&mut s, push("s2", "wrong\n")).state_changed);
        let r = send(&mut s, push("s1", "line 1\r\nline 2\n"));
        assert!(r.state_changed && r.notification.is_none());
        assert!(s.access.terminal.lines().iter().eq(["line 1", "line 2"]));
    }

    /// Risk: disconnects skip backoff or reconnect leaves stale error banners behind.
    #[test]
    fn ws_subscriber_updates_manage_backoff_and_clear_stale_errors() {
        let mut s = DesktopState::default();
        let d = |m: &str| WsSubscriberUpdate::Disconnected(m.into());
        assert!(apply_ws_subscriber_update(&mut s, d("closed")).state_changed);
        assert_eq!(
            s.connection,
            ConnectionState::Reconnecting {
                attempt: 1,
                delay_secs: 1,
                reason: "closed".into(),
            }
        );
        assert_eq!(s.last_error.as_deref(), Some("closed"));
        assert!(apply_ws_subscriber_update(&mut s, d("lost")).state_changed);
        let c = apply_ws_subscriber_update(&mut s, WsSubscriberUpdate::Connected);
        assert!(c.state_changed && s.connection == ConnectionState::Connected);
        assert!(s.last_error.is_none());
    }

    /// Risk: UI clicks fail to emit Hub mutations or send blank target IDs.
    #[test]
    fn mutation_mappers_translate_action_and_container_clicks() {
        let (ma, mi) = (mutation_for_automation_event, mutation_for_infra_event);
        let act = |id: &str| AutomationUiEvent::RunAction { id: id.into() };
        let run = LiveMutationRequest::RunAction {
            action_id: "act-1".into(),
        };
        assert!(ma(&act(" act-1 ")) == Some(run) && ma(&act("  ")).is_none());
        assert!(ma(&AutomationUiEvent::ToggleWebhook { id: "w".into() }).is_none());
        let ctr = |id: &str, action| InfraUiEvent::RequestContainerAction {
            container_id: id.into(),
            action,
        };
        let req = LiveMutationRequest::ContainerAction {
            container_id: "c1".into(),
            action: ContainerAction::Restart,
        };
        assert!(mi(&ctr("c1", ContainerAction::Restart)) == Some(req));
        assert!(mi(&ctr("", ContainerAction::Stop)).is_none());
        assert!(mi(&InfraUiEvent::SelectService(None)).is_none());
    }
}
