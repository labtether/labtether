//! Tests for Linux Docker management: container/image actions, log demuxing,
//! HTTP(S)/TLS engine transport + outbound enforcement, interactive endpoint
//! testing, and Compose deploy/selection/CLI/TLS material.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicUsize, Ordering};

use labtether_agent_config::{Environment, HostFacts, load, web_proxy};
use labtether_agent_core::RequestContext;
use labtether_agent_security::CommandPolicy;
use labtether_agent_security::outbound::Outbound;
use labtether_protocol::{
    DockerActionData, DockerComposeActionData, DockerEndpointTestCode, DockerEndpointTestData,
    DockerEndpointTestResultData, DockerEndpointTestStatus, MSG_DOCKER_COMPOSE_ACTION_V2,
    MSG_DOCKER_ENDPOINT_TEST, Message,
};

use super::Folder;
use super::engine::{Reply, StandIn};
use crate::docker::actions::{handle_docker_action, is_valid_container_id};
use crate::docker::compose_actions::{
    compose_daemon_host, compose_endpoint_id, handle_compose_action,
};
use crate::docker::compose_memory::ComposeMemory;
use crate::docker::compose_tls::ComposeTlsMaterial;
use crate::docker::discovery::Inventory;
use crate::docker::endpoint_test::EndpointTester;
use crate::docker::engine::EngineError;
use crate::docker::log_decode::LogDecoder;
use crate::docker::transport::{EngineEndpoint, normalize_docker_endpoint};

fn outbound_policy(pairs: &[(&str, &str)]) -> Outbound {
    let env = Environment::from_pairs(pairs.iter().copied());
    Outbound::new(&web_proxy::load_outbound(&env))
}

fn mux_frame(stream: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.push(stream);
    out.extend_from_slice(&[0, 0, 0]);
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

// Fault: container actions accept bad IDs, fail to call expected Docker API
// endpoints, fail to decode multiplexed container.logs, or skip refresh_soon.
#[test]
fn container_actions_validate_ids_run_api_calls_and_decode_logs() {
    assert!(is_valid_container_id("abc123_web.1-a"));
    assert!(!is_valid_container_id(""));
    assert!(!is_valid_container_id("../evil"));
    assert!(!is_valid_container_id("-leading-dash"));

    let mut logs_payload = mux_frame(1, b"line one\r\n");
    logs_payload.extend(mux_frame(2, b"warn two\n"));

    let stand_in = StandIn::start(
        "actions",
        vec![
            ("/containers/web01/start".into(), Reply::ok("")),
            ("/containers/web01/stop?t=15".into(), Reply::ok("")),
            ("/containers/web01?force=true".into(), Reply::ok("")),
            (
                "/containers/web01/json".into(),
                Reply::ok(r#"{"Config":{"Tty":false}}"#),
            ),
            (
                "/containers/web01/logs?stdout=1&stderr=1&tail=50&follow=false&timestamps=false"
                    .into(),
                Reply::ok(logs_payload),
            ),
            (
                "/containers/create?name=demo".into(),
                Reply::ok(r#"{"Id":"cid999"}"#),
            ),
            ("/containers/cid999/start".into(), Reply::ok("")),
        ],
    );
    let ep = EngineEndpoint::unix(stand_in.socket.clone());
    let mutated = AtomicUsize::new(0);

    let bad = handle_docker_action(
        &ep,
        DockerActionData {
            request_id: "a0".into(),
            action: "container.start".into(),
            container_id: "../escape".into(),
            ..DockerActionData::default()
        },
        || {
            mutated.fetch_add(1, Ordering::SeqCst);
        },
    );
    assert!(!bad.success);
    assert!(bad.error.contains("invalid container ID"));
    assert_eq!(mutated.load(Ordering::SeqCst), 0);

    let start = handle_docker_action(
        &ep,
        DockerActionData {
            request_id: "a1".into(),
            action: "container.start".into(),
            container_id: "web01".into(),
            ..DockerActionData::default()
        },
        || {
            mutated.fetch_add(1, Ordering::SeqCst);
        },
    );
    assert!(start.success, "{}", start.error);

    let mut params = BTreeMap::new();
    params.insert("timeout".into(), "15".into());
    let stop = handle_docker_action(
        &ep,
        DockerActionData {
            request_id: "a2".into(),
            action: "container.stop".into(),
            container_id: "web01".into(),
            params,
            ..DockerActionData::default()
        },
        || {
            mutated.fetch_add(1, Ordering::SeqCst);
        },
    );
    assert!(stop.success, "{}", stop.error);

    let mut rm_params = BTreeMap::new();
    rm_params.insert("force".into(), "true".into());
    let rm = handle_docker_action(
        &ep,
        DockerActionData {
            request_id: "a3".into(),
            action: "container.remove".into(),
            container_id: "web01".into(),
            params: rm_params,
            ..DockerActionData::default()
        },
        || {
            mutated.fetch_add(1, Ordering::SeqCst);
        },
    );
    assert!(rm.success, "{}", rm.error);

    let mut create_params = BTreeMap::new();
    create_params.insert("image".into(), "alpine:latest".into());
    create_params.insert("name".into(), "demo".into());
    create_params.insert("ports".into(), "8080:80/tcp".into());
    let created = handle_docker_action(
        &ep,
        DockerActionData {
            request_id: "a4".into(),
            action: "container.create".into(),
            params: create_params,
            ..DockerActionData::default()
        },
        || {
            mutated.fetch_add(1, Ordering::SeqCst);
        },
    );
    assert!(created.success, "{}", created.error);
    assert_eq!(created.data, "cid999");
    assert_eq!(mutated.load(Ordering::SeqCst), 4);

    let mut log_params = BTreeMap::new();
    log_params.insert("tail".into(), "50".into());
    let logs = handle_docker_action(
        &ep,
        DockerActionData {
            request_id: "a5".into(),
            action: "container.logs".into(),
            container_id: "web01".into(),
            params: log_params,
            ..DockerActionData::default()
        },
        || {
            mutated.fetch_add(1, Ordering::SeqCst);
        },
    );
    assert!(logs.success, "{}", logs.error);
    assert_eq!(logs.data, "line one\nwarn two");
    assert_eq!(mutated.load(Ordering::SeqCst), 4);
}

// Fault: log decoder misparses split headers or silently swallows invalid
// frame headers or daemon error frames.
#[test]
fn log_decoder_handles_mux_split_tty_and_errors() {
    let mut dec = LogDecoder::new(false);
    let mut lines = Vec::new();
    let frame = mux_frame(2, b"err line\npart");
    dec.push(&frame[..5], &mut |s, l| {
        lines.push((s.to_owned(), l));
        Ok(())
    })
    .unwrap();
    dec.push(&frame[5..], &mut |s, l| {
        lines.push((s.to_owned(), l));
        Ok(())
    })
    .unwrap();
    dec.finish(&mut |s, l| {
        lines.push((s.to_owned(), l));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        lines,
        vec![
            ("stderr".into(), "err line".into()),
            ("stderr".into(), "part".into())
        ]
    );

    let mut bad = LogDecoder::new(false);
    let err = bad
        .push(&[9, 0, 0, 0, 0, 0, 0, 1], &mut |_, _| Ok(()))
        .unwrap_err();
    assert!(err.contains("invalid Docker log frame header"));

    let mut daemon_err = LogDecoder::new(false);
    let err = daemon_err
        .push(&mux_frame(3, b"boom"), &mut |_, _| Ok(()))
        .unwrap_err();
    assert_eq!(err, "Docker daemon: boom");
}

// Fault: HTTP Docker endpoints bypass outbound policy or fail when allowed, or
// docker.endpoint.test mishandles validation, asset mismatch, or timeout replies.
#[test]
fn http_docker_endpoint_enforces_outbound_and_endpoint_test_reports_statuses() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK");
        }
    });
    let url = format!("http://127.0.0.1:{port}");

    let strict = outbound_policy(&[]);
    assert!(normalize_docker_endpoint(&url, &strict).is_err());

    let relaxed = outbound_policy(&[
        ("LABTETHER_OUTBOUND_ALLOW_LOOPBACK", "true"),
        ("LABTETHER_ALLOW_INSECURE_TRANSPORT", "true"),
    ]);
    assert_eq!(normalize_docker_endpoint(&url, &relaxed).unwrap(), url);

    let tester = EndpointTester::new(relaxed);
    let ctx = RequestContext {
        asset_id: "nas01".into(),
        ..RequestContext::default()
    };

    let req_msg = Message::with_data(
        MSG_DOCKER_ENDPOINT_TEST,
        "et-1",
        &DockerEndpointTestData {
            request_id: "et-1".into(),
            asset_id: "nas01".into(),
            endpoint: url,
        },
    )
    .unwrap();
    let reply = tester.handle(&req_msg, &ctx).unwrap();
    let res: DockerEndpointTestResultData = reply.decode().unwrap();
    assert_eq!(res.status, DockerEndpointTestStatus::REACHABLE);
    assert!(res.validate().is_ok());
    let _ = server.join();

    let mismatch_msg = Message::with_data(
        MSG_DOCKER_ENDPOINT_TEST,
        "et-2",
        &DockerEndpointTestData {
            request_id: "et-2".into(),
            asset_id: "wrong-host".into(),
            endpoint: "/var/run/docker.sock".into(),
        },
    )
    .unwrap();
    let mismatch: DockerEndpointTestResultData = tester
        .handle(&mismatch_msg, &ctx)
        .unwrap()
        .decode()
        .unwrap();
    assert_eq!(mismatch.status, DockerEndpointTestStatus::REJECTED);
    assert_eq!(mismatch.code, DockerEndpointTestCode::ASSET_MISMATCH);

    let timeout_msg = Message::with_data(
        MSG_DOCKER_ENDPOINT_TEST,
        "et-3",
        &DockerEndpointTestData {
            request_id: "et-3".into(),
            asset_id: "nas01".into(),
            endpoint: "/var/run/docker.sock".into(),
        },
    )
    .unwrap();
    let timed_out: DockerEndpointTestResultData = tester
        .handle_with_probe(&timeout_msg, &ctx, |_| Err(EngineError::Timeout))
        .unwrap()
        .decode()
        .unwrap();
    assert_eq!(timed_out.status, DockerEndpointTestStatus::FAILED);
    assert_eq!(timed_out.code, DockerEndpointTestCode::TIMEOUT);
}

// Fault: Compose deploy fails to write docker-compose.yml in private dir,
// allows bad endpoint_id on v2, skips TLS cleanup, or fails to run CLI through CommandPolicy.
#[test]
fn compose_deploy_runs_through_policy_and_tls_material_cleans_up() {
    let dir = Folder::new("compose-deploy", &BTreeMap::new());
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake_docker = bin.join("docker");
    let script = "#!/bin/sh\nif [ \"$1\" = \"compose\" ] && [ \"$2\" = \"version\" ]; then\n  echo \"Docker Compose version v2.29.0\"\n  exit 0\nfi\necho \"args:$*\"\nexit 0\n";
    std::fs::write(&fake_docker, script).unwrap();
    std::fs::set_permissions(&fake_docker, std::fs::Permissions::from_mode(0o755)).unwrap();

    let env = Environment::from_pairs([
        ("PATH".to_owned(), bin.display().to_string()),
        (
            "LABTETHER_TOKEN_FILE".to_owned(),
            dir.path().join("agent-token").display().to_string(),
        ),
        (
            "LABTETHER_AGENT_SETTINGS_FILE".to_owned(),
            dir.path().join("agent-config.json").display().to_string(),
        ),
        (
            "LABTETHER_EXEC_ALLOWED_BINARIES".to_owned(),
            "docker".to_owned(),
        ),
    ]);
    let host = HostFacts {
        hostname: "nas01".into(),
        version: "0.1.0".into(),
    };
    let settings = load(&env, &host).unwrap().settings;
    let policy = CommandPolicy::new(&settings.command_security, &env);

    let ep = EngineEndpoint::unix(dir.path().join("docker.sock"));
    let stacks_root = dir.path().join("stacks");
    let inventory = Inventory::new(ComposeMemory::default());
    let ep_id = compose_endpoint_id(ep.raw());
    assert_eq!(
        compose_daemon_host(ep.raw(), None).unwrap(),
        format!("unix://{}", ep.raw())
    );

    let bad_v2 = handle_compose_action(
        MSG_DOCKER_COMPOSE_ACTION_V2,
        DockerComposeActionData {
            request_id: "c0".into(),
            stack_name: "demo".into(),
            action: "deploy".into(),
            endpoint_id: "bad".into(),
            compose_yaml: "services: {}\n".into(),
            ..DockerComposeActionData::default()
        },
        &ep,
        &inventory,
        &policy,
        Some(&stacks_root),
        || {},
    );
    assert!(!bad_v2.success);
    assert!(bad_v2.error.contains("endpoint changed or missing"));

    let mutated = AtomicUsize::new(0);
    let ok = handle_compose_action(
        MSG_DOCKER_COMPOSE_ACTION_V2,
        DockerComposeActionData {
            request_id: "c1".into(),
            stack_name: "demo".into(),
            action: "deploy".into(),
            endpoint_id: ep_id,
            compose_yaml: "services:\n  app:\n    image: alpine\n".into(),
            ..DockerComposeActionData::default()
        },
        &ep,
        &inventory,
        &policy,
        Some(&stacks_root),
        || {
            mutated.fetch_add(1, Ordering::SeqCst);
        },
    );
    assert!(ok.success, "error={} output={}", ok.error, ok.output);
    assert!(ok.output.contains("up -d"));
    assert_eq!(mutated.load(Ordering::SeqCst), 1);
    assert!(stacks_root.join("demo/docker-compose.yml").is_file());

    let mut mat = ComposeTlsMaterial::from_pem(
        b"-----BEGIN CERTIFICATE-----\nAAA=\n-----END CERTIFICATE-----\n",
    )
    .unwrap();
    let flags = mat.flags();
    assert_eq!(flags[0], "--tlsverify=true");
    let ca_path = flags[1].strip_prefix("--tlscacert=").unwrap().to_owned();
    assert!(std::path::Path::new(&ca_path).is_file());
    mat.close().unwrap();
    assert!(!std::path::Path::new(&ca_path).exists());
}
