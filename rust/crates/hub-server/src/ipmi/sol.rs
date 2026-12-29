//! Live bidirectional IPMI 2.0 Serial over LAN (SOL) session loop over RMCP+ UDP.

use std::collections::VecDeque;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, interval};

use super::rmcp::{PAYLOAD_IPMI, PAYLOAD_SOL, RmcpSession, encode_ipmb_request};

const SOL_OP_NACK: u8 = 0x40;
const SOL_OP_BREAK: u8 = 0x10;
const SOL_STATUS_DEACTIVATING: u8 = 0x10;
const MAX_INFLIGHT_RETRIES: usize = 4;
const RETRY_INTERVAL: Duration = Duration::from_millis(400);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(25);
const MAX_UDP_PACKET: usize = 2048;

/// Channels returned to the Hub broker to drive a running IPMI SOL session.
pub struct SolChannels {
    pub input_tx: mpsc::Sender<Vec<u8>>,
    pub break_tx: mpsc::Sender<()>,
    pub close_tx: mpsc::Sender<String>,
}

/// Live handle to an active IPMI SOL background UDP task.
pub struct SolSession {
    pub channels: SolChannels,
}

struct PendingTx {
    seq: u8,
    bytes: Vec<u8>,
    is_break: bool,
    retries: usize,
    sent_at: Instant,
}

/// Spawns the live SOL UDP loop bridging encrypted RMCP+ SOL packets to terminal channels.
pub(crate) fn spawn_sol_session(
    session: RmcpSession,
    max_chunk: usize,
    output_tx: mpsc::UnboundedSender<Vec<u8>>,
    closed_tx: oneshot::Sender<String>,
) -> SolSession {
    let (input_tx, input_rx) = mpsc::channel::<Vec<u8>>(64);
    let (break_tx, break_rx) = mpsc::channel::<()>(8);
    let (close_tx, close_rx) = mpsc::channel::<String>(4);

    tokio::spawn(run_sol_loop(
        session,
        max_chunk.clamp(16, 240),
        input_rx,
        break_rx,
        close_rx,
        output_tx,
        closed_tx,
    ));

    SolSession {
        channels: SolChannels {
            input_tx,
            break_tx,
            close_tx,
        },
    }
}

async fn run_sol_loop(
    mut session: RmcpSession,
    max_chunk: usize,
    mut input_rx: mpsc::Receiver<Vec<u8>>,
    mut break_rx: mpsc::Receiver<()>,
    mut close_rx: mpsc::Receiver<String>,
    output_tx: mpsc::UnboundedSender<Vec<u8>>,
    closed_tx: oneshot::Sender<String>,
) {
    let mut next_tx_seq: u8 = 1;
    let mut last_bmc_seq: u8 = 0;
    let mut queued_bytes: VecDeque<u8> = VecDeque::new();
    let mut queued_breaks: usize = 0;
    let mut inflight: Option<PendingTx> = None;
    let mut retry_tick = interval(Duration::from_millis(150));
    let mut keepalive_tick = interval(KEEPALIVE_INTERVAL);
    keepalive_tick.tick().await;
    let mut udp_buf = [0u8; MAX_UDP_PACKET];

    let end_reason = loop {
        // Send next queued input/break whenever nothing is currently awaiting ACK.
        if inflight.is_none() {
            if queued_breaks > 0 {
                queued_breaks -= 1;
                let seq = take_seq(&mut next_tx_seq);
                let pkt = build_sol_packet(seq, 0, 0, SOL_OP_BREAK, &[]);
                if let Err(err) = session.send_encrypted(PAYLOAD_SOL, &pkt).await {
                    break format!("IPMI SOL send error: {err}");
                }
                inflight = Some(PendingTx {
                    seq,
                    bytes: Vec::new(),
                    is_break: true,
                    retries: 0,
                    sent_at: Instant::now(),
                });
            } else if !queued_bytes.is_empty() {
                let take = queued_bytes.len().min(max_chunk);
                let chunk: Vec<u8> = queued_bytes.drain(..take).collect();
                let seq = take_seq(&mut next_tx_seq);
                let pkt = build_sol_packet(seq, 0, 0, 0, &chunk);
                if let Err(err) = session.send_encrypted(PAYLOAD_SOL, &pkt).await {
                    break format!("IPMI SOL send error: {err}");
                }
                inflight = Some(PendingTx {
                    seq,
                    bytes: chunk,
                    is_break: false,
                    retries: 0,
                    sent_at: Instant::now(),
                });
            }
        }

        tokio::select! {
            biased;
            reason = close_rx.recv() => {
                break reason.unwrap_or_else(|| "Closed in the app.".to_owned());
            }
            recv = session.socket.recv(&mut udp_buf) => {
                let Ok(len) = recv else {
                    break "BMC connection closed.".to_owned();
                };
                let Ok((ptype, plain)) = session.decode_packet(&udp_buf[..len]) else {
                    continue;
                };
                if ptype != PAYLOAD_SOL || plain.len() < 4 {
                    continue;
                }
                let bmc_seq = plain[0] & 0x0F;
                let acked_seq = plain[1] & 0x0F;
                let accepted = usize::from(plain[2]);
                let status = plain[3];
                let data = &plain[4..];

                if status & SOL_STATUS_DEACTIVATING != 0 {
                    break "BMC deactivated the SOL session.".to_owned();
                }

                // Process ACK/NACK for our in-flight Console -> BMC packet.
                if let Some(pending) = inflight.as_mut()
                    && acked_seq == pending.seq
                {
                    if status & SOL_OP_NACK != 0 {
                        if accepted > 0 && accepted < pending.bytes.len() {
                            pending.bytes.drain(..accepted);
                        }
                        pending.sent_at = Instant::now() - RETRY_INTERVAL;
                    } else if !pending.is_break && accepted < pending.bytes.len() {
                        pending.bytes.drain(..accepted);
                        let rem = std::mem::take(&mut pending.bytes);
                        for byte in rem.into_iter().rev() {
                            queued_bytes.push_front(byte);
                        }
                        inflight = None;
                    } else {
                        inflight = None;
                    }
                }

                // Deliver new BMC -> Console bytes and send ACK immediately.
                if bmc_seq != 0 {
                    let is_dup = bmc_seq == last_bmc_seq;
                    last_bmc_seq = bmc_seq;
                    let ack_pkt = build_sol_packet(0, bmc_seq, data.len().min(255) as u8, 0, &[]);
                    let _ = session.send_encrypted(PAYLOAD_SOL, &ack_pkt).await;
                    if !is_dup && !data.is_empty() && output_tx.send(data.to_vec()).is_err() {
                        break "Closed in the app.".to_owned();
                    }
                }
            }
            maybe_in = input_rx.recv() => {
                let Some(bytes) = maybe_in else {
                    break "Closed in the app.".to_owned();
                };
                queued_bytes.extend(bytes);
            }
            maybe_brk = break_rx.recv() => {
                if maybe_brk.is_some() {
                    queued_breaks = queued_breaks.saturating_add(1).min(4);
                }
            }
            _ = retry_tick.tick() => {
                if let Some(pending) = inflight.as_mut()
                    && pending.sent_at.elapsed() >= RETRY_INTERVAL
                {
                    if pending.retries >= MAX_INFLIGHT_RETRIES {
                        break "BMC stopped acknowledging SOL input.".to_owned();
                    }
                    pending.retries += 1;
                    pending.sent_at = Instant::now();
                    let op = if pending.is_break { SOL_OP_BREAK } else { 0 };
                    let pkt = build_sol_packet(pending.seq, 0, 0, op, &pending.bytes);
                    if let Err(err) = session.send_encrypted(PAYLOAD_SOL, &pkt).await {
                        break format!("IPMI SOL retry error: {err}");
                    }
                }
            }
            _ = keepalive_tick.tick() => {
                let rq_seq = session.rq_seq;
                session.rq_seq = (session.rq_seq + 1) & 0x3F;
                let ka = encode_ipmb_request(0x06, rq_seq, 0x01, &[]);
                let _ = session.send_encrypted(PAYLOAD_IPMI, &ka).await;
            }
        }
    };

    let _ = session.deactivate_sol().await;
    let _ = session.close().await;
    let _ = closed_tx.send(end_reason);
}

fn take_seq(next: &mut u8) -> u8 {
    let seq = *next;
    *next = if seq >= 15 { 1 } else { seq + 1 };
    seq
}

pub(crate) fn build_sol_packet(
    seq: u8,
    acked_seq: u8,
    accepted_count: u8,
    op_status: u8,
    data: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + data.len());
    out.push(seq & 0x0F);
    out.push(acked_seq & 0x0F);
    out.push(accepted_count);
    out.push(op_status);
    out.extend_from_slice(data);
    out
}
