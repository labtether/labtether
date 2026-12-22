use std::fmt::Debug;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use super::{
    AgentCommandPayload, AgentCommandResultDto, ConnectedAgentDto, CreateAlertSilencePayload,
    CreateGroupPayload, DockerContainerActionDto, PowerActionRequestDto, PowerActionResponseDto,
    RemoteViewTicketDto, RemoteViewTicketRequestDto, SecurityPostureDto,
};
use crate::endpoints::ContainerSummary;
use crate::{ClientError, HubClient};

struct CapturedRequest {
    method: String,
    path: String,
    auth: Option<String>,
    body: String,
}

fn read_http_request(stream: &mut TcpStream) -> CapturedRequest {
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).expect("read request headers");
        if n == 0 {
            break raw.len();
        }
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut lines = head.lines();
    let mut req_line = lines.next().unwrap_or_default().split_whitespace();
    let method = req_line.next().unwrap_or_default().to_owned();
    let path = req_line.next().unwrap_or_default().to_owned();
    let mut auth = None;
    let mut content_length = 0_usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("authorization") {
                auth = Some(value.trim().to_owned());
            } else if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse::<usize>().unwrap_or(0);
            }
        }
    }
    let body_start = header_end.min(raw.len());
    while raw.len().saturating_sub(body_start) < content_length {
        let n = stream.read(&mut chunk).expect("read request body");
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
    }
    let body_end = raw.len().min(body_start.saturating_add(content_length));
    let body = String::from_utf8_lossy(&raw[body_start..body_end]).into_owned();
    CapturedRequest {
        method,
        path,
        auth,
        body,
    }
}

fn write_json_response(stream: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(response.as_bytes())
        .expect("write response");
}

fn spawn_mock_server<F>(
    count: usize,
    handler: F,
) -> (String, thread::JoinHandle<Vec<CapturedRequest>>)
where
    F: Fn(&CapturedRequest) -> (&'static str, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let handle = thread::spawn(move || {
        let mut seen = Vec::with_capacity(count);
        for _ in 0..count {
            let (mut stream, _) = listener.accept().expect("accept request");
            let req = read_http_request(&mut stream);
            let (status, body) = handler(&req);
            write_json_response(&mut stream, status, &body);
            seen.push(req);
        }
        seen
    });
    (format!("http://{addr}"), handle)
}

fn assert_json_round_trip<T: Serialize + DeserializeOwned + PartialEq + Debug>(value: &T) {
    let encoded = serde_json::to_value(value).expect("encode dto");
    let decoded: T = serde_json::from_value(encoded.clone()).expect("decode dto");
    assert_eq!(&decoded, value);
    let reencoded = serde_json::to_value(&decoded).expect("re-encode dto");
    assert_eq!(reencoded, encoded);
}

/// Risk: logging a remote-view ticket response could leak its single-use bearer token.
#[test]
fn debug_redacts_remote_view_ticket_token() {
    let secret = "rv-secret-demo-token";
    let ticket = RemoteViewTicketDto {
        token: secret.to_owned(),
        asset_id: "node-01".to_owned(),
        protocol: "vnc".to_owned(),
        target_port: 5900,
        expires_unix: 1_700_000_600,
        recorded: false,
    };
    let formatted = format!("{ticket:?}");
    assert!(formatted.contains("[REDACTED]"));
    assert!(!formatted.contains(secret));
    assert!(formatted.contains("node-01"));
    assert!(formatted.contains("5900"));
}

/// Risk: serde mismatches across mutation DTOs break client-Hub wire compatibility.
#[test]
fn v3_mutation_dtos_round_trip_json() {
    assert_json_round_trip(&SecurityPostureDto {
        pq_tls_enabled: true,
        strict_pq_enforced: true,
        key_exchange_group: "X25519MLKEM768".to_owned(), // gitleaks:allow
        at_rest_cipher: "AES-256-GCM".to_owned(),
    });
    assert_json_round_trip(&ConnectedAgentDto {
        asset_id: "node-01".to_owned(),
        session_id: 7,
        platform: "linux".to_owned(),
        capabilities: vec!["shell".to_owned()],
    });
    assert_json_round_trip(&AgentCommandPayload {
        command: "uptime".to_owned(),
        timeout: 15,
    });
    assert_json_round_trip(&AgentCommandResultDto {
        status: "succeeded".to_owned(),
        output: "ok".to_owned(),
        exit_code: Some(0),
    });
    assert_json_round_trip(&PowerActionRequestDto {
        action: "wake".to_owned(),
        reason: "maintenance".to_owned(),
        mac_address: Some("02:00:00:00:00:01".to_owned()),
        force: false,
    });
    assert_json_round_trip(&PowerActionResponseDto {
        id: "pwr-1".to_owned(),
        asset_id: "node-01".to_owned(),
        action: "wake".to_owned(),
        status: "queued".to_owned(),
    });
    assert_json_round_trip(&RemoteViewTicketRequestDto {
        asset_id: "node-01".to_owned(),
        protocol: "vnc".to_owned(),
        target_port: 5900,
        issued_for: "demo-user".to_owned(),
        ttl_seconds: Some(60),
    });
    assert_json_round_trip(&RemoteViewTicketDto {
        token: "rv-demo".to_owned(),
        asset_id: "node-01".to_owned(),
        protocol: "vnc".to_owned(),
        target_port: 5900,
        expires_unix: 1_700_000_600,
        recorded: false,
    });
    assert_json_round_trip(&DockerContainerActionDto {
        connector_id: "dk-1".to_owned(),
        container_id: "0123456789ab".to_owned(),
        action: "restart".to_owned(),
        status: "applied".to_owned(),
    });
    assert_json_round_trip(&CreateGroupPayload {
        name: "Core".to_owned(),
        description: "Primary hosts".to_owned(),
    });
    assert_json_round_trip(&CreateAlertSilencePayload {
        asset_id: Some("node-01".to_owned()),
        rule_id: None,
        reason: "planned reboot".to_owned(),
        duration_seconds: 900,
    });
}

/// Risk: unvalidated path segments let callers traverse Hub routes or send malformed URLs.
#[tokio::test(flavor = "current_thread")]
async fn path_traversal_segments_are_rejected_without_network_io() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    listener.set_nonblocking(true).expect("set nonblocking");
    let addr = listener.local_addr().expect("local addr");
    let client =
        HubClient::new(&format!("http://{addr}"), Some("demo-token".to_owned())).expect("client");
    let cmd = AgentCommandPayload {
        command: "id".to_owned(),
        timeout: 10,
    };
    let power = PowerActionRequestDto {
        action: "reboot".to_owned(),
        reason: "test".to_owned(),
        mac_address: None,
        force: false,
    };
    for bad in ["../admin", "", "node 01", " restart"] {
        assert!(matches!(
            client.dispatch_agent_command(bad, &cmd).await,
            Err(ClientError::InvalidUrl(_))
        ));
        assert!(matches!(
            client.trigger_power_action(bad, &power).await,
            Err(ClientError::InvalidUrl(_))
        ));
        assert!(matches!(
            client
                .docker_container_action(bad, "0123456789ab", "restart")
                .await,
            Err(ClientError::InvalidUrl(_))
        ));
        assert!(matches!(
            client.docker_container_action("dk-1", bad, "restart").await,
            Err(ClientError::InvalidUrl(_))
        ));
        assert!(matches!(
            client
                .docker_container_action("dk-1", "0123456789ab", bad)
                .await,
            Err(ClientError::InvalidUrl(_))
        ));
    }
    assert!(matches!(listener.accept(), Err(err) if err.kind() == ErrorKind::WouldBlock));
}

/// Risk: misclassified 401 responses hide expired or invalid credentials from callers.
#[tokio::test(flavor = "current_thread")]
async fn maps_401_unauthorized_to_client_error() {
    let (base_url, server) = spawn_mock_server(2, |_| {
        ("401 Unauthorized", r#"{"error":"unauthorized"}"#.to_owned())
    });
    let client = HubClient::new(&base_url, Some("bad-token".to_owned())).expect("client");
    assert!(matches!(
        client.get_security_posture().await,
        Err(ClientError::Unauthorized)
    ));
    let power = PowerActionRequestDto {
        action: "reboot".to_owned(),
        reason: "check".to_owned(),
        mac_address: None,
        force: false,
    };
    assert!(matches!(
        client.trigger_power_action("node-01", &power).await,
        Err(ClientError::Unauthorized)
    ));
    let seen = server.join().expect("server thread");
    assert_eq!(seen.len(), 2);
}

/// Risk: route path, HTTP method, auth header, or JSON payload drift breaks v3 Hub mutations.
#[tokio::test(flavor = "current_thread")]
async fn loopback_http_round_trips_all_v3_mutation_endpoints() {
    let posture = SecurityPostureDto {
        pq_tls_enabled: true,
        strict_pq_enforced: true,
        key_exchange_group: "X25519MLKEM768".to_owned(), // gitleaks:allow
        at_rest_cipher: "AES-256-GCM".to_owned(),
    };
    let containers = vec![ContainerSummary {
        id: "0123456789ab".to_owned(),
        host_asset_id: "node-01".to_owned(),
        name: "caddy".to_owned(),
        image: "caddy:2".to_owned(),
        state: "running".to_owned(),
        status: "Up 1 hour".to_owned(),
        ports: vec!["443/tcp".to_owned()],
    }];
    let agents = vec![ConnectedAgentDto {
        asset_id: "node-01".to_owned(),
        session_id: 9,
        platform: "linux".to_owned(),
        capabilities: vec!["shell".to_owned()],
    }];
    let cmd_res = AgentCommandResultDto {
        status: "succeeded".to_owned(),
        output: "ready".to_owned(),
        exit_code: Some(0),
    };
    let power_res = PowerActionResponseDto {
        id: "pwr-1".to_owned(),
        asset_id: "node-01".to_owned(),
        action: "reboot".to_owned(),
        status: "queued".to_owned(),
    };
    let ticket_res = RemoteViewTicketDto {
        token: "rv-opaque-token".to_owned(),
        asset_id: "node-01".to_owned(),
        protocol: "vnc".to_owned(),
        target_port: 5900,
        expires_unix: 1_700_000_600,
        recorded: false,
    };
    let docker_res = DockerContainerActionDto {
        connector_id: "dk-1".to_owned(),
        container_id: "0123456789ab".to_owned(),
        action: "restart".to_owned(),
        status: "applied".to_owned(),
    };
    let group_res = json!({"id": "grp-1", "name": "Core"});
    let silence_res = json!({"id": "sil-1", "reason": "patch window"});
    let backup_res = json!({"version": "2", "assets": []});

    let p_json = serde_json::to_string(&posture).unwrap();
    let c_json = serde_json::to_string(&containers).unwrap();
    let a_json = serde_json::to_string(&agents).unwrap();
    let cr_json = serde_json::to_string(&cmd_res).unwrap();
    let pw_json = serde_json::to_string(&power_res).unwrap();
    let tk_json = serde_json::to_string(&ticket_res).unwrap();
    let dk_json = serde_json::to_string(&docker_res).unwrap();
    let g_json = group_res.to_string();
    let s_json = silence_res.to_string();
    let b_json = backup_res.to_string();

    let (base_url, server) = spawn_mock_server(10, move |req| {
        assert_eq!(req.auth.as_deref(), Some("Bearer demo-token"));
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/v2/security/posture") => ("200 OK", p_json.clone()),
            ("GET", "/api/v2/containers") => ("200 OK", c_json.clone()),
            ("GET", "/api/v2/agents/connected") => ("200 OK", a_json.clone()),
            ("POST", "/api/v2/agents/node-01/command") => ("200 OK", cr_json.clone()),
            ("POST", "/api/v2/assets/node-01/power") => ("200 OK", pw_json.clone()),
            ("POST", "/api/v2/remote-view/tickets") => ("201 Created", tk_json.clone()),
            ("POST", "/api/v2/connectors/docker/dk-1/containers/0123456789ab/restart") => {
                ("200 OK", dk_json.clone())
            }
            ("POST", "/api/v2/groups") => ("201 Created", g_json.clone()),
            ("POST", "/api/v2/alerts/silences") => ("201 Created", s_json.clone()),
            ("GET", "/api/v2/backup/export") => ("200 OK", b_json.clone()),
            _ => ("404 Not Found", r#"{"error":"not found"}"#.to_owned()),
        }
    });

    let cmd_req = AgentCommandPayload {
        command: "uname -a".to_owned(),
        timeout: 10,
    };
    let power_req = PowerActionRequestDto {
        action: "reboot".to_owned(),
        reason: "kernel update".to_owned(),
        mac_address: None,
        force: true,
    };
    let ticket_req = RemoteViewTicketRequestDto {
        asset_id: "node-01".to_owned(),
        protocol: "vnc".to_owned(),
        target_port: 5900,
        issued_for: "demo-user".to_owned(),
        ttl_seconds: Some(120),
    };
    let group_req = CreateGroupPayload {
        name: "Core".to_owned(),
        description: "Primary hosts".to_owned(),
    };
    let silence_req = CreateAlertSilencePayload {
        asset_id: Some("node-01".to_owned()),
        rule_id: None,
        reason: "patch window".to_owned(),
        duration_seconds: 600,
    };

    let client = HubClient::new(&base_url, Some("demo-token".to_owned())).expect("client");
    assert_eq!(client.get_security_posture().await.unwrap(), posture);
    assert_eq!(client.list_containers().await.unwrap(), containers);
    assert_eq!(client.list_connected_agents().await.unwrap(), agents);
    assert_eq!(
        client
            .dispatch_agent_command("node-01", &cmd_req)
            .await
            .unwrap(),
        cmd_res
    );
    assert_eq!(
        client
            .trigger_power_action("node-01", &power_req)
            .await
            .unwrap(),
        power_res
    );
    assert_eq!(
        client.issue_remote_view_ticket(&ticket_req).await.unwrap(),
        ticket_res
    );
    assert_eq!(
        client
            .docker_container_action("dk-1", "0123456789ab", "restart")
            .await
            .unwrap(),
        docker_res
    );
    assert_eq!(client.create_group(&group_req).await.unwrap(), group_res);
    assert_eq!(
        client.create_alert_silence(&silence_req).await.unwrap(),
        silence_res
    );
    assert_eq!(client.export_backup_json().await.unwrap(), backup_res);

    let seen = server.join().expect("server thread");
    assert_eq!(
        serde_json::from_str::<AgentCommandPayload>(&seen[3].body).unwrap(),
        cmd_req
    );
    assert_eq!(
        serde_json::from_str::<PowerActionRequestDto>(&seen[4].body).unwrap(),
        power_req
    );
    assert_eq!(
        serde_json::from_str::<RemoteViewTicketRequestDto>(&seen[5].body).unwrap(),
        ticket_req
    );
    assert_eq!(
        serde_json::from_str::<CreateGroupPayload>(&seen[7].body).unwrap(),
        group_req
    );
    assert_eq!(
        serde_json::from_str::<CreateAlertSilencePayload>(&seen[8].body).unwrap(),
        silence_req
    );
}
