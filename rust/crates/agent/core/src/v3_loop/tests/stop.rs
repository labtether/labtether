//! What becomes of a running command when its connection ends.

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

/// A command that only `stop` ends.
#[derive(Default)]
struct UntilStopped {
    stopped: AtomicBool,
}

impl V3CommandExecutor for UntilStopped {
    fn execute(&self, _: CommandRequestData) -> AgentCommandReply {
        AgentCommandReply::default()
    }

    fn execute_until(&self, _: CommandRequestData, stop: &CommandStop) -> AgentCommandReply {
        for _ in 0..500 {
            if stop.is_stopped() {
                self.stopped.store(true, Ordering::SeqCst);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        AgentCommandReply {
            status: "stopped".to_owned(),
            ..Default::default()
        }
    }
}

/// Risk: the Hub restarts, or the agent stops, and a command goes on on the device while nobody
/// waits for it.
#[tokio::test]
async fn a_command_ends_with_its_connection() {
    for agent_stops in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/ws", listener.local_addr().unwrap());
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let executor = Arc::new(UntilStopped::default());
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            register_session(&mut ws, 1).await;
            expect_heartbeat(&mut ws).await;
            let cmd = AgentWsFrame::Command {
                request_id: "long".to_owned(),
                command: CommandRequestData::default(),
            };
            send_frame(&mut ws, &cmd).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            if !agent_stops {
                return None;
            }
            shutdown_tx.send(true).unwrap();
            loop {
                match recv_frame(&mut ws).await {
                    Some(AgentWsFrame::Reply { reply, .. }) => return Some(reply.status),
                    Some(_) => {}
                    None => return None,
                }
            }
        });
        let cfg = test_config(url, None, false, Some(1));
        let heartbeat = Arc::new(StaticHeartbeat);
        let run = run_v3_agent_loop(cfg, heartbeat, executor.clone(), shutdown_rx);
        let from = std::time::Instant::now();
        let limit = Duration::from_secs(15);
        tokio::time::timeout(limit, run).await.unwrap();
        let told = server.await.unwrap();
        assert_eq!(told.as_deref(), agent_stops.then_some("stopped"));
        while !executor.stopped.load(Ordering::SeqCst) {
            assert!(from.elapsed() < limit, "the command still runs");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
