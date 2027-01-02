//! Wake-on-LAN packet construction and audited power action guardrails.

use serde::{Deserialize, Serialize};

use super::{OperationsError, normalize_asset_id, normalize_non_empty};

/// Exact byte length of a Wake-on-LAN magic packet (6 sync bytes + 16 MAC copies).
pub const WOL_MAGIC_PACKET_LEN: usize = 102;

/// Heartbeat capability advertised by agents that handle power actions.
pub const POWER_CAPABILITY: &str = "power";

/// Parses a 48-bit MAC address in colon (`aa:bb:cc:dd:ee:ff`) or dash
/// (`aa-bb-cc-dd-ee-ff`) hex notation. Rejects mixed separators and non-48-bit forms.
pub fn parse_mac_address(raw: &str) -> Result<[u8; 6], OperationsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(OperationsError::InvalidMac("empty MAC address".to_owned()));
    }
    let has_colon = trimmed.contains(':');
    let has_dash = trimmed.contains('-');
    let separator = match (has_colon, has_dash) {
        (true, false) => ':',
        (false, true) => '-',
        _ => {
            return Err(OperationsError::InvalidMac(
                "MAC address must use consistent ':' or '-' separators".to_owned(),
            ));
        }
    };

    let parts: Vec<&str> = trimmed.split(separator).collect();
    if parts.len() != 6 {
        return Err(OperationsError::InvalidMac(format!(
            "expected 6 octets, got {}",
            parts.len()
        )));
    }

    let mut mac = [0_u8; 6];
    for (idx, part) in parts.iter().enumerate() {
        if part.len() != 2 || !part.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(OperationsError::InvalidMac(format!(
                "invalid hex octet '{part}'"
            )));
        }
        mac[idx] = u8::from_str_radix(part, 16)
            .map_err(|_| OperationsError::InvalidMac(format!("invalid hex octet '{part}'")))?;
    }
    Ok(mac)
}

/// The MAC address of a real network card in the usual form. `None` for anything else.
pub fn wakeable_mac(raw: &str) -> Option<String> {
    let mac = parse_mac_address(raw).ok()?;
    let for_a_group = mac[0] & 1 == 1;
    (!for_a_group && mac != [0; 6]).then(|| format_mac_address(mac))
}

/// Formats a 48-bit MAC address as lowercase colon-separated hex.
pub fn format_mac_address(mac: [u8; 6]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

/// Builds the 102-byte Wake-on-LAN magic packet: 6 bytes of `0xFF` followed by
/// the target 6-byte MAC address repeated 16 times.
pub fn build_magic_packet(mac: [u8; 6]) -> [u8; WOL_MAGIC_PACKET_LEN] {
    let mut packet = [0xFF_u8; WOL_MAGIC_PACKET_LEN];
    for copy_idx in 0..16 {
        let start = 6 + copy_idx * 6;
        packet[start..start + 6].copy_from_slice(&mac);
    }
    packet
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerAction {
    Wake,
    Reboot,
    Shutdown,
}

impl PowerAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wake => "wake",
            Self::Reboot => "reboot",
            Self::Shutdown => "shutdown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerRequestStatus {
    Allowed,
    Blocked,
    Dispatched,
    Succeeded,
    Failed,
}

impl PowerRequestStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Blocked => "blocked",
            Self::Dispatched => "dispatched",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerTarget {
    pub asset_id: String,
    pub block_power_actions: bool,
    pub capabilities: Vec<String>,
    pub mac_address: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerRequest {
    pub request_id: String,
    pub asset_id: String,
    pub action: PowerAction,
    pub status: PowerRequestStatus,
    pub actor_id: String,
    pub reason: String,
    pub mac_address: Option<String>,
    pub created_unix: i64,
    pub updated_unix: i64,
}

/// Evaluates power action guardrails and retains an auditable request log.
#[derive(Debug, Default)]
pub struct PowerController {
    next_id: u64,
    requests: Vec<PowerRequest>,
}

impl PowerController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Evaluates guardrails for a single power action and records the decision.
    /// Blocked decisions return `Ok(request)` with `PowerRequestStatus::Blocked`
    /// so every attempt stays in the audit history.
    pub fn evaluate(
        &mut self,
        target: &PowerTarget,
        action: PowerAction,
        actor_id: &str,
        now_unix: i64,
    ) -> Result<PowerRequest, OperationsError> {
        let asset_id = normalize_asset_id(&target.asset_id)?;
        let actor_id = normalize_non_empty("actor_id", actor_id)?;

        let (status, reason, mac_address) = match action {
            PowerAction::Wake => match target.mac_address.as_deref() {
                None => (
                    PowerRequestStatus::Blocked,
                    "Wake requires a valid MAC address".to_owned(),
                    None,
                ),
                Some(raw_mac) => match parse_mac_address(raw_mac) {
                    Ok(mac) => (
                        PowerRequestStatus::Allowed,
                        String::new(),
                        Some(format_mac_address(mac)),
                    ),
                    Err(err) => (
                        PowerRequestStatus::Blocked,
                        format!("Wake requires a valid MAC address: {err}"),
                        None,
                    ),
                },
            },
            PowerAction::Reboot | PowerAction::Shutdown => {
                if target.block_power_actions {
                    (
                        PowerRequestStatus::Blocked,
                        "Maintenance flag blocks power actions".to_owned(),
                        None,
                    )
                } else if !has_power_capability(&target.capabilities) {
                    (
                        PowerRequestStatus::Blocked,
                        "Device does not advertise power action capability".to_owned(),
                        None,
                    )
                } else {
                    (PowerRequestStatus::Allowed, String::new(), None)
                }
            }
        };

        self.next_id += 1;
        let request = PowerRequest {
            request_id: format!("power-{}", self.next_id),
            asset_id,
            action,
            status,
            actor_id,
            reason,
            mac_address,
            created_unix: now_unix,
            updated_unix: now_unix,
        };
        self.requests.push(request.clone());
        Ok(request)
    }

    pub fn record_outcome(
        &mut self,
        request_id: &str,
        status: PowerRequestStatus,
        reason: &str,
        now_unix: i64,
    ) -> Result<&PowerRequest, OperationsError> {
        let Some(request) = self
            .requests
            .iter_mut()
            .find(|entry| entry.request_id == request_id)
        else {
            return Err(OperationsError::NotFound(request_id.to_owned()));
        };

        let allowed = matches!(
            (request.status, status),
            (
                PowerRequestStatus::Allowed,
                PowerRequestStatus::Dispatched
                    | PowerRequestStatus::Succeeded
                    | PowerRequestStatus::Failed
            ) | (
                PowerRequestStatus::Dispatched,
                PowerRequestStatus::Succeeded | PowerRequestStatus::Failed
            )
        );
        if !allowed {
            return Err(OperationsError::InvalidTransition {
                from: request.status.as_str().to_owned(),
                to: status.as_str().to_owned(),
            });
        }

        request.status = status;
        request.reason = reason.trim().to_owned();
        request.updated_unix = now_unix;
        Ok(request)
    }

    pub fn requests(&self) -> &[PowerRequest] {
        &self.requests
    }

    /// Hydrates a persisted power action audit record without re-evaluating guardrails.
    /// New requests continue numbering after it, so an id is never used twice.
    pub fn import_request(&mut self, request: PowerRequest) {
        let number = request.request_id.rsplit_once('-');
        if let Some(number) = number.and_then(|(_, raw)| raw.parse::<u64>().ok()) {
            self.next_id = self.next_id.max(number);
        }
        if !self
            .requests
            .iter()
            .any(|r| r.request_id == request.request_id)
        {
            self.requests.push(request);
        }
    }

    pub fn requests_for_asset(&self, asset_id: &str) -> Vec<&PowerRequest> {
        let Ok(normalized) = normalize_asset_id(asset_id) else {
            return Vec::new();
        };
        self.requests
            .iter()
            .filter(|entry| entry.asset_id == normalized)
            .collect()
    }
}

fn has_power_capability(capabilities: &[String]) -> bool {
    capabilities
        .iter()
        .any(|cap| cap.trim().eq_ignore_ascii_case(POWER_CAPABILITY))
}

#[cfg(test)]
mod tests {
    use super::{
        OperationsError, POWER_CAPABILITY, PowerAction, PowerController, PowerRequestStatus,
        PowerTarget, WOL_MAGIC_PACKET_LEN, build_magic_packet, format_mac_address,
        parse_mac_address,
    };

    /// Risk: a malformed Wake-on-LAN packet or accepted invalid MAC silently fails to wake
    /// offline devices or targets corrupted bytes on the broadcast segment.
    #[test]
    fn wol_parses_colon_and_dash_macs_and_builds_102_byte_packet() {
        let colon = parse_mac_address("aa:bb:cc:dd:ee:ff").expect("colon mac");
        let dash = parse_mac_address("  AA-BB-CC-DD-EE-FF  ").expect("dash mac");
        assert_eq!(colon, [0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        assert_eq!(dash, colon);
        assert_eq!(format_mac_address(dash), "aa:bb:cc:dd:ee:ff");

        let packet = build_magic_packet(colon);
        assert_eq!(packet.len(), WOL_MAGIC_PACKET_LEN);
        assert_eq!(&packet[..6], &[0xFF; 6]);
        for copy_idx in 0..16 {
            let start = 6 + copy_idx * 6;
            assert_eq!(&packet[start..start + 6], &colon);
        }

        for bad in [
            "",
            "   ",
            "aabbccddeeff",
            "aa:bb-cc:dd:ee:ff",
            "aa:bb:cc:dd:ee",
            "aa:bb:cc:dd:ee:ff:00:11",
            "aa:bb:cc:dd:ee:ff:",
            "a:bb:cc:dd:ee:ff",
            "zz:bb:cc:dd:ee:ff",
            "+a:bb:cc:dd:ee:ff",
        ] {
            assert!(
                matches!(parse_mac_address(bad), Err(OperationsError::InvalidMac(_))),
                "expected rejection for {bad:?}"
            );
        }
    }

    /// Risk: rebooting or shutting down a device during maintenance or without the power
    /// capability risks unplanned outages, and dropping blocked requests breaks audit trails.
    #[test]
    fn power_guardrails_block_unsafe_requests_and_record_audit_trail() {
        let mut controller = PowerController::new();

        let maintenance_target = PowerTarget {
            asset_id: "Node-01".to_owned(),
            block_power_actions: true,
            capabilities: vec![POWER_CAPABILITY.to_owned()],
            mac_address: Some("AA-BB-CC-DD-EE-FF".to_owned()),
        };
        let blocked_reboot = controller
            .evaluate(&maintenance_target, PowerAction::Reboot, "admin", 100)
            .expect("recorded blocked reboot");
        assert_eq!(blocked_reboot.asset_id, "node-01");
        assert_eq!(blocked_reboot.status, PowerRequestStatus::Blocked);
        assert!(blocked_reboot.reason.contains("Maintenance"));

        let blocked_shutdown = controller
            .evaluate(&maintenance_target, PowerAction::Shutdown, "admin", 101)
            .expect("recorded blocked shutdown");
        assert_eq!(blocked_shutdown.status, PowerRequestStatus::Blocked);

        // Wake remains allowed during maintenance when the target has a valid MAC.
        let allowed_wake = controller
            .evaluate(&maintenance_target, PowerAction::Wake, "admin", 102)
            .expect("recorded allowed wake");
        assert_eq!(allowed_wake.status, PowerRequestStatus::Allowed);
        assert_eq!(
            allowed_wake.mac_address.as_deref(),
            Some("aa:bb:cc:dd:ee:ff")
        );

        let no_cap_target = PowerTarget {
            asset_id: "node-02".to_owned(),
            block_power_actions: false,
            capabilities: vec!["terminal".to_owned()],
            mac_address: Some("not-a-mac".to_owned()),
        };
        let blocked_no_cap = controller
            .evaluate(&no_cap_target, PowerAction::Reboot, "admin", 103)
            .expect("recorded missing-capability reboot");
        assert_eq!(blocked_no_cap.status, PowerRequestStatus::Blocked);
        assert!(blocked_no_cap.reason.contains("capability"));

        let blocked_wake = controller
            .evaluate(&no_cap_target, PowerAction::Wake, "admin", 104)
            .expect("recorded invalid-mac wake");
        assert_eq!(blocked_wake.status, PowerRequestStatus::Blocked);

        let missing_mac_target = PowerTarget {
            asset_id: "node-03".to_owned(),
            block_power_actions: false,
            capabilities: vec![POWER_CAPABILITY.to_owned()],
            mac_address: None,
        };
        let blocked_missing_mac = controller
            .evaluate(&missing_mac_target, PowerAction::Wake, "admin", 105)
            .expect("recorded missing-mac wake");
        assert_eq!(blocked_missing_mac.status, PowerRequestStatus::Blocked);

        let allowed_reboot = controller
            .evaluate(&missing_mac_target, PowerAction::Reboot, "admin", 106)
            .expect("recorded allowed reboot");
        assert_eq!(allowed_reboot.status, PowerRequestStatus::Allowed);
        assert!(allowed_reboot.mac_address.is_none());

        // Blocked requests are terminal and cannot transition to succeeded.
        assert!(matches!(
            controller.record_outcome(
                &blocked_reboot.request_id,
                PowerRequestStatus::Succeeded,
                "",
                107
            ),
            Err(OperationsError::InvalidTransition { .. })
        ));
        let done = controller
            .record_outcome(
                &allowed_reboot.request_id,
                PowerRequestStatus::Dispatched,
                "sent",
                108,
            )
            .expect("dispatch");
        assert_eq!(done.status, PowerRequestStatus::Dispatched);
        let done = controller
            .record_outcome(
                &allowed_reboot.request_id,
                PowerRequestStatus::Succeeded,
                "confirmed",
                109,
            )
            .expect("succeed");
        assert_eq!(done.status, PowerRequestStatus::Succeeded);

        assert_eq!(controller.requests().len(), 7);
        assert_eq!(controller.requests_for_asset("NODE-01").len(), 3);
    }
}
