//! Short-lived single-use tickets for VNC, RDP, and SPICE remote-view sessions.

use std::collections::HashMap;
use std::fmt;
use std::hint::black_box;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use aws_lc_rs::{digest, rand};
use data_encoding::BASE64URL_NOPAD;
use labtether_protocol::canonical_enrollment_asset_id;
use serde::{Deserialize, Serialize};

use super::BrokerError;

/// Default ticket lifetime.
pub const DEFAULT_TICKET_TTL: Duration = Duration::from_secs(60);
/// Maximum allowed ticket lifetime.
pub const MAX_TICKET_TTL: Duration = Duration::from_secs(300);
/// Default upper bound on unredeemed tickets kept in memory.
pub const DEFAULT_MAX_TICKETS: usize = 4096;

const TICKET_TOKEN_BYTES: usize = 32;

/// Remote display protocol authorized by a ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteViewProtocol {
    Vnc,
    Rdp,
    Spice,
}

/// Ticket returned once upon issuance. Its `Debug` output redacts `token`.
#[derive(Clone, PartialEq, Eq)]
pub struct IssuedRemoteViewTicket {
    pub token: String,
    pub asset_id: String,
    pub protocol: RemoteViewProtocol,
    pub target_port: u16,
    pub expires_at: Instant,
}

impl fmt::Debug for IssuedRemoteViewTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IssuedRemoteViewTicket")
            .field("token", &"[REDACTED]")
            .field("asset_id", &self.asset_id)
            .field("protocol", &self.protocol)
            .field("target_port", &self.target_port)
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Authorized session metadata returned when a valid ticket is redeemed once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteViewTicket {
    pub asset_id: String,
    pub protocol: RemoteViewProtocol,
    pub target_port: u16,
    pub issued_for: String,
    pub expires_at: Instant,
}

/// Thread-safe store of single-use, strictly expiring remote-view tickets.
///
/// Only the SHA-256 digest of each issued token is retained in memory.
pub struct RemoteViewTicketStore {
    tickets: Mutex<HashMap<[u8; digest::SHA256_OUTPUT_LEN], RemoteViewTicket>>,
    max_ttl: Duration,
    max_tickets: usize,
}

impl Default for RemoteViewTicketStore {
    fn default() -> Self {
        Self::new(MAX_TICKET_TTL, DEFAULT_MAX_TICKETS)
    }
}

impl RemoteViewTicketStore {
    /// Creates a store enforcing `max_ttl` and `max_tickets`.
    pub fn new(max_ttl: Duration, max_tickets: usize) -> Self {
        Self {
            tickets: Mutex::new(HashMap::new()),
            max_ttl: max_ttl.max(Duration::from_millis(1)),
            max_tickets: max_tickets.max(1),
        }
    }

    /// Issues a new random single-use ticket for `asset_id`, `protocol`, and `target_port`.
    pub fn issue(
        &self,
        asset_id: impl Into<String>,
        protocol: RemoteViewProtocol,
        target_port: u16,
        issued_for: impl Into<String>,
        ttl: Duration,
    ) -> Result<IssuedRemoteViewTicket, BrokerError> {
        let canonical = canonical_enrollment_asset_id(&asset_id.into());
        if canonical.is_empty() {
            return Err(BrokerError::InvalidAsset);
        }
        if target_port == 0 {
            return Err(BrokerError::InvalidPort);
        }
        if ttl.is_zero() || ttl > self.max_ttl {
            return Err(BrokerError::InvalidTicketTtl);
        }

        let token = generate_token()?;
        let token_hash = hash_token(&token);
        let now = Instant::now();
        let expires_at = now.checked_add(ttl).ok_or(BrokerError::InvalidTicketTtl)?;

        let ticket = RemoteViewTicket {
            asset_id: canonical.clone(),
            protocol,
            target_port,
            issued_for: issued_for.into().trim().to_owned(),
            expires_at,
        };

        let mut guard = self.lock_tickets();
        prune_expired(&mut guard, now);
        if guard.len() >= self.max_tickets {
            return Err(BrokerError::TicketStoreFull);
        }
        guard.insert(token_hash, ticket);

        Ok(IssuedRemoteViewTicket {
            token,
            asset_id: canonical,
            protocol,
            target_port,
            expires_at,
        })
    }

    /// Atomically redeems and consumes `token`.
    ///
    /// Unknown, expired, and previously redeemed tokens all return
    /// [`BrokerError::InvalidOrExpiredTicket`].
    pub fn redeem(&self, token: &str) -> Result<RemoteViewTicket, BrokerError> {
        if token.is_empty() {
            return Err(BrokerError::InvalidOrExpiredTicket);
        }
        let token_hash = hash_token(token);
        let now = Instant::now();

        let entry = {
            let mut guard = self.lock_tickets();
            prune_expired(&mut guard, now);
            guard.remove(&token_hash)
        };

        match entry {
            Some(ticket) if now < ticket.expires_at => Ok(ticket),
            _ => Err(BrokerError::InvalidOrExpiredTicket),
        }
    }

    /// Returns the number of unexpired tickets currently waiting to be redeemed.
    pub fn active_count(&self) -> usize {
        let now = Instant::now();
        let mut guard = self.lock_tickets();
        prune_expired(&mut guard, now);
        guard.len()
    }

    fn lock_tickets(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<[u8; digest::SHA256_OUTPUT_LEN], RemoteViewTicket>> {
        self.tickets.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn generate_token() -> Result<String, BrokerError> {
    let mut raw = [0_u8; TICKET_TOKEN_BYTES];
    let fill_result = rand::fill(&mut raw);
    let encoded = fill_result
        .map(|()| BASE64URL_NOPAD.encode(&raw))
        .map_err(|_| BrokerError::RandomGenerationFailed);
    raw.fill(0);
    black_box(&raw);
    encoded
}

fn hash_token(token: &str) -> [u8; digest::SHA256_OUTPUT_LEN] {
    let computed = digest::digest(&digest::SHA256, token.as_bytes());
    let mut out = [0_u8; digest::SHA256_OUTPUT_LEN];
    out.copy_from_slice(computed.as_ref());
    out
}

fn prune_expired(
    tickets: &mut HashMap<[u8; digest::SHA256_OUTPUT_LEN], RemoteViewTicket>,
    now: Instant,
) {
    tickets.retain(|_, ticket| now < ticket.expires_at);
}
