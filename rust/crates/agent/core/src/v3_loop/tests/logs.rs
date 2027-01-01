//! Lines of the system log on their way to the Hub.

use labtether_protocol::{DeviceLogLine, LOG_BURST, LOGS_FEATURE};

use super::*;
use crate::v3_loop::logs::next_batch;

struct LoggingDevice(Arc<LogQueue>);

impl V3CommandExecutor for LoggingDevice {
    fn execute(&self, command: CommandRequestData) -> AgentCommandReply {
        EchoExecutor.execute(command)
    }

    fn logs(&self) -> Option<Arc<LogQueue>> {
        Some(Arc::clone(&self.0))
    }
}

fn line(n: u32) -> DeviceLogLine {
    DeviceLogLine {
        message: n.to_string(),
        ..DeviceLogLine::default()
    }
}

/// Risk: a service that writes errors without end fills the memory of the agent or the line to the
/// Hub, or nobody learns that lines are missing.
#[tokio::test(start_paused = true)]
async fn a_flood_stays_within_the_limits_and_is_counted() {
    let queue = LogQueue::default();
    let started = Instant::now();
    let (mut pushed, mut sent, mut dropped) = (0, 0, 0);
    while started.elapsed() < Duration::from_secs(600) {
        for _ in 0..1000 {
            queue.push(line(pushed));
            pushed += 1;
        }
        let batch = next_batch(Some(&queue)).await;
        assert!(batch.lines.len() <= 50);
        sent += batch.lines.len() as u64;
        dropped += batch.dropped;
    }
    let most = u64::from(LOG_BURST) + 600 + 20;
    assert!(sent > 600 && sent <= most, "{sent} lines sent");
    let waiting = u64::from(pushed) - sent - dropped;
    assert!(waiting <= 200, "{waiting} lines wait");
}

/// Risk: a Hub that does not know log lines answers each batch with an error, or lines from
/// before a short break of the connection are lost.
#[tokio::test]
async fn lines_wait_for_a_hub_that_takes_them() {
    let (listener, url, ca_pem, acceptor) = pq_listener().await;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let queue = Arc::new(LogQueue::default());
    queue.push(line(7));

    let server = tokio::spawn(async move {
        let mut older = accept_pq(&listener, &acceptor).await;
        register_session(&mut older, 1).await;
        expect_heartbeat(&mut older).await;
        let quiet = tokio::time::timeout(Duration::from_secs(2), recv_frame(&mut older)).await;
        assert!(quiet.is_err(), "an older Hub got {quiet:?}");
        drop(older);

        let mut newer = accept_pq(&listener, &acceptor).await;
        assert!(matches!(
            recv_frame(&mut newer).await,
            Some(AgentWsFrame::Register { .. })
        ));
        let registered = AgentWsFrame::Registered {
            asset_id: "node-1".to_owned(),
            session_id: 2,
            features: vec![LOGS_FEATURE.to_owned()],
        };
        send_frame(&mut newer, &registered).await;
        expect_heartbeat(&mut newer).await;
        let Some(AgentWsFrame::LogBatch { batch }) = recv_frame(&mut newer).await else {
            panic!("expected log lines");
        };
        assert_eq!((batch.lines, batch.dropped), (vec![line(7)], 0));
        shutdown_tx.send(true).unwrap();
    });
    let cfg = test_config(url, Some(ca_pem), true, None);
    let device = Arc::new(LoggingDevice(queue));
    let run = run_v3_agent_loop(cfg, Arc::new(StaticHeartbeat), device, shutdown_rx);
    tokio::time::timeout(Duration::from_secs(15), run)
        .await
        .unwrap();
    server.await.unwrap();
}
