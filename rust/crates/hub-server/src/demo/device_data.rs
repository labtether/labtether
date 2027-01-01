//! Sample per-device system inspection fixtures (disks, network, processes, services,
//! packages, cron) served by `Devices` in read-only demo mode.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Value, json};

use crate::ws_broker::AgentSessionInfo;

const AGENT_CAPS: &[&str] = &["telemetry", "disks", "network", "services", "packages"];

/// In-memory sample device details and virtual connected-agent list for demo mode.
#[derive(Debug, Clone)]
pub(crate) struct DemoDeviceData {
    connected_agents: Vec<AgentSessionInfo>,
    connected_ids: HashSet<String>,
    profiles: BTreeMap<String, NodeProfile>,
}

#[derive(Debug, Clone)]
struct NodeProfile {
    ip: &'static str,
    mac: &'static str,
    iface: &'static str,
    root_total: u64,
    root_used: u64,
    extra_mount: Option<(&'static str, &'static str, &'static str, u64, u64)>,
    primary_service: (&'static str, &'static str),
    secondary_service: (&'static str, &'static str),
    top_process: (&'static str, &'static str, f64, f64, i64),
}

impl DemoDeviceData {
    pub(crate) fn sample() -> Self {
        let specs: [(&str, &str, Vec<&str>, NodeProfile); 7] = [
            (
                "pve01",
                "linux",
                AGENT_CAPS.to_vec(),
                NodeProfile {
                    ip: "192.0.2.10/24",
                    mac: "02:00:5e:00:02:10",
                    iface: "vmbr0",
                    root_total: 1_000_000_000_000,
                    root_used: 460_000_000_000,
                    extra_mount: Some((
                        "/dev/nvme1n1p1",
                        "/var/lib/vz",
                        "zfs",
                        2_000_000_000_000,
                        980_000_000_000,
                    )),
                    primary_service: ("pvedaemon.service", "Proxmox VE API daemon"),
                    secondary_service: ("corosync.service", "Cluster engine"),
                    top_process: (
                        "kvm",
                        "/usr/bin/kvm -id 101 -name app-vm01",
                        21.4,
                        34.2,
                        4_294_967,
                    ),
                },
            ),
            (
                "nas01",
                "linux",
                AGENT_CAPS.to_vec(),
                NodeProfile {
                    ip: "192.0.2.20/24",
                    mac: "02:00:5e:00:02:20",
                    iface: "enp2s0",
                    root_total: 256_000_000_000,
                    root_used: 92_000_000_000,
                    extra_mount: Some((
                        "tank/data",
                        "/mnt/tank",
                        "zfs",
                        16_000_000_000_000,
                        13_920_000_000_000,
                    )),
                    primary_service: ("zfs-zed.service", "ZFS Event Daemon"),
                    secondary_service: ("smbd.service", "Samba file server"),
                    top_process: ("zfs-arc", "z_wr_iss", 12.6, 48.5, 8_192_000),
                },
            ),
            (
                "docker01",
                "linux",
                vec![
                    "telemetry",
                    "disks",
                    "network",
                    "services",
                    "packages",
                    "docker",
                    "stacks",
                ],
                NodeProfile {
                    ip: "192.0.2.30/24",
                    mac: "02:00:5e:00:02:30",
                    iface: "eth0",
                    root_total: 512_000_000_000,
                    root_used: 245_000_000_000,
                    extra_mount: Some((
                        "/dev/sdb1",
                        "/var/lib/docker",
                        "ext4",
                        1_000_000_000_000,
                        490_000_000_000,
                    )),
                    primary_service: ("docker.service", "Docker Engine"),
                    secondary_service: ("containerd.service", "containerd runtime"),
                    top_process: (
                        "dockerd",
                        "/usr/bin/dockerd -H fd://",
                        11.8,
                        18.4,
                        1_540_000,
                    ),
                },
            ),
            (
                "web01",
                "linux",
                AGENT_CAPS.to_vec(),
                NodeProfile {
                    ip: "192.0.2.40/24",
                    mac: "02:00:5e:00:02:40",
                    iface: "eth0",
                    root_total: 128_000_000_000,
                    root_used: 40_000_000_000,
                    extra_mount: None,
                    primary_service: ("nginx.service", "Nginx reverse proxy"),
                    secondary_service: ("certbot.timer", "TLS certificate renewal"),
                    top_process: ("nginx", "nginx: worker process", 6.2, 8.1, 210_000),
                },
            ),
            (
                "pi01",
                "linux",
                AGENT_CAPS.to_vec(),
                NodeProfile {
                    ip: "192.0.2.50/24",
                    mac: "02:00:5e:00:02:50",
                    iface: "eth0",
                    root_total: 64_000_000_000,
                    root_used: 14_000_000_000,
                    extra_mount: None,
                    primary_service: ("pihole-FTL.service", "Pi-hole DNS resolver"),
                    secondary_service: ("unbound.service", "Recursive DNS cache"),
                    top_process: ("pihole-FTL", "/usr/bin/pihole-FTL", 3.4, 9.2, 148_000),
                },
            ),
            (
                "media01",
                "linux",
                vec![
                    "telemetry",
                    "disks",
                    "network",
                    "services",
                    "packages",
                    "docker",
                ],
                NodeProfile {
                    ip: "192.0.2.60/24",
                    mac: "02:00:5e:00:02:60",
                    iface: "eth0",
                    root_total: 512_000_000_000,
                    root_used: 322_000_000_000,
                    extra_mount: Some((
                        "192.0.2.20:/mnt/tank/media",
                        "/srv/media",
                        "nfs4",
                        16_000_000_000_000,
                        13_920_000_000_000,
                    )),
                    primary_service: ("jellyfin.service", "Jellyfin media server"),
                    secondary_service: ("docker.service", "Docker Engine"),
                    top_process: (
                        "ffmpeg",
                        "/usr/lib/jellyfin-ffmpeg/ffmpeg -hwaccel vaapi",
                        36.5,
                        22.1,
                        1_920_000,
                    ),
                },
            ),
            (
                "workstation01",
                "macos",
                vec!["telemetry", "disks", "network"],
                NodeProfile {
                    ip: "192.0.2.70/24",
                    mac: "02:00:5e:00:02:70",
                    iface: "en0",
                    root_total: 1_000_000_000_000,
                    root_used: 580_000_000_000,
                    extra_mount: None,
                    primary_service: ("labtether-agent", "LabTether Host Agent"),
                    secondary_service: ("sshd", "OpenSSH Server"),
                    top_process: (
                        "labtether-agent",
                        "/usr/local/bin/labtether-agent-rs",
                        1.4,
                        2.1,
                        64_000,
                    ),
                },
            ),
        ];

        let mut connected_agents = Vec::with_capacity(specs.len());
        let mut connected_ids = HashSet::with_capacity(specs.len());
        let mut profiles = BTreeMap::new();
        for (idx, (id, platform, caps, profile)) in specs.into_iter().enumerate() {
            connected_agents.push(AgentSessionInfo {
                asset_id: id.to_owned(),
                session_id: (idx as u64) + 1001,
                platform: platform.to_owned(),
                capabilities: caps.into_iter().map(str::to_owned).collect(),
            });
            connected_ids.insert(id.to_owned());
            profiles.insert(id.to_owned(), profile);
        }
        Self {
            connected_agents,
            connected_ids,
            profiles,
        }
    }

    pub(crate) fn is_connected(&self, asset_id: &str) -> bool {
        self.connected_ids.contains(asset_id)
    }

    pub(crate) fn connected_ids(&self) -> &HashSet<String> {
        &self.connected_ids
    }

    pub(crate) fn connected_agents(&self) -> Vec<AgentSessionInfo> {
        self.connected_agents.clone()
    }

    /// Returns a read-only sample payload for supported `sysop.*` queries.
    pub(crate) fn read(&self, asset_id: &str, command: &str) -> Option<Value> {
        let profile = self.profiles.get(asset_id)?;
        match command {
            "sysop.disks" => Some(disks_payload(profile)),
            "sysop.network" => Some(network_payload(profile)),
            "sysop.processes" | "sysop.processes:cpu" => Some(processes_payload(profile, false)),
            "sysop.processes:memory" => Some(processes_payload(profile, true)),
            "sysop.services" => Some(services_payload(profile)),
            "sysop.packages.installed" => Some(packages_payload(false)),
            "sysop.packages.upgradable" => Some(packages_payload(true)),
            "sysop.cron" => Some(cron_payload()),
            cmd if cmd.starts_with("sysop.service.logs:") => {
                let svc = cmd.trim_start_matches("sysop.service.logs:");
                Some(service_logs_payload(asset_id, svc))
            }
            _ => None,
        }
    }
}

fn disks_payload(p: &NodeProfile) -> Value {
    let pct = (p.root_used as f64 / p.root_total as f64 * 1000.0).round() / 10.0;
    let mut mounts = vec![json!({
        "device": "/dev/nvme0n1p2",
        "mount_point": "/",
        "fs_type": "ext4",
        "total": p.root_total,
        "used": p.root_used,
        "available": p.root_total.saturating_sub(p.root_used),
        "use_pct": pct,
    })];
    if let Some((dev, mp, fs, total, used)) = p.extra_mount {
        let extra_pct = (used as f64 / total as f64 * 1000.0).round() / 10.0;
        mounts.push(json!({
            "device": dev,
            "mount_point": mp,
            "fs_type": fs,
            "total": total,
            "used": used,
            "available": total.saturating_sub(used),
            "use_pct": extra_pct,
        }));
    }
    json!({ "mounts": mounts, "total": mounts.len() })
}

fn network_payload(p: &NodeProfile) -> Value {
    let interfaces = vec![
        json!({
            "name": p.iface,
            "state": "UP",
            "mac": p.mac,
            "ips": [p.ip],
            "rx_bytes": 48_920_114_688_u64,
            "tx_bytes": 31_408_221_184_u64,
            "rx_packets": 41_806_210_u64,
            "tx_packets": 29_377_904_u64,
            "mtu": 1_500,
        }),
        json!({
            "name": "lo",
            "state": "UP",
            "mac": "00:00:00:00:00:00",
            "ips": ["127.0.0.1/8", "::1/128"],
            "rx_bytes": 1_284_912_000_u64,
            "tx_bytes": 1_284_912_000_u64,
            "rx_packets": 2_140_518_u64,
            "tx_packets": 2_140_518_u64,
            "mtu": 65_536,
        }),
    ];
    json!({ "interfaces": interfaces, "total": interfaces.len() })
}

fn processes_payload(p: &NodeProfile, sort_mem: bool) -> Value {
    let (name, cmd, cpu, mem, rss) = p.top_process;
    let mut list = vec![
        json!({ "pid": 1420, "name": name, "user": "root", "cpu_pct": cpu, "mem_pct": mem, "mem_rss": rss, "command": cmd }),
        json!({ "pid": 812, "name": "labtether-agent", "user": "labtether", "cpu_pct": 0.8, "mem_pct": 1.2, "mem_rss": 48_200, "command": "/usr/local/bin/labtether-agent-rs" }),
        json!({ "pid": 412, "name": "systemd-journald", "user": "root", "cpu_pct": 0.3, "mem_pct": 0.9, "mem_rss": 36_400, "command": "/lib/systemd/systemd-journald" }),
        json!({ "pid": 1024, "name": "sshd", "user": "root", "cpu_pct": 0.1, "mem_pct": 0.4, "mem_rss": 14_800, "command": "sshd: /usr/sbin/sshd -D" }),
    ];
    if sort_mem {
        list.sort_by(|a, b| {
            let ma = a["mem_pct"].as_f64().unwrap_or(0.0);
            let mb = b["mem_pct"].as_f64().unwrap_or(0.0);
            mb.total_cmp(&ma)
        });
    }
    json!({ "processes": list, "total": list.len() })
}

fn services_payload(p: &NodeProfile) -> Value {
    let services = vec![
        json!({
            "name": p.primary_service.0,
            "description": p.primary_service.1,
            "active_state": "active",
            "sub_state": "running",
            "enabled": "enabled",
            "load_state": "loaded",
        }),
        json!({
            "name": p.secondary_service.0,
            "description": p.secondary_service.1,
            "active_state": "active",
            "sub_state": "running",
            "enabled": "enabled",
            "load_state": "loaded",
        }),
        json!({
            "name": "labtether-agent.service",
            "description": "LabTether Host Agent",
            "active_state": "active",
            "sub_state": "running",
            "enabled": "enabled",
            "load_state": "loaded",
        }),
        json!({
            "name": "ssh.service",
            "description": "OpenBSD Secure Shell server",
            "active_state": "active",
            "sub_state": "running",
            "enabled": "enabled",
            "load_state": "loaded",
        }),
    ];
    json!({ "services": services, "total": services.len() })
}

fn packages_payload(upgradable_only: bool) -> Value {
    let mut pkgs = vec![
        json!({ "name": "openssl", "version": "3.4.0-1", "available_version": "3.4.1-1", "status": "upgradable" }),
        json!({ "name": "curl", "version": "8.11.0-1", "available_version": "8.12.0-1", "status": "upgradable" }),
        json!({ "name": "ca-certificates", "version": "20241223", "available_version": "20250419", "status": "upgradable" }),
    ];
    if !upgradable_only {
        pkgs.extend([
            json!({ "name": "systemd", "version": "257.2-1", "available_version": "", "status": "installed" }),
            json!({ "name": "openssh-server", "version": "9.9p1-3", "available_version": "", "status": "installed" }),
            json!({ "name": "zfsutils-linux", "version": "2.3.0-1", "available_version": "", "status": "installed" }),
        ]);
    }
    json!({ "packages": pkgs, "total": pkgs.len() })
}

fn cron_payload() -> Value {
    let entries = vec![
        json!({
            "source": "systemd-timer",
            "schedule": "Sun 02:00",
            "command": "/usr/sbin/zpool scrub tank",
            "user": "root",
            "next_run": "2026-12-30T02:00:00Z",
            "last_run": "2026-12-23T02:00:00Z",
        }),
        json!({
            "source": "crontab",
            "schedule": "0 4 * * *",
            "command": "/usr/local/bin/backup-verify.sh",
            "user": "root",
            "next_run": "2026-12-30T04:00:00Z",
            "last_run": "2026-12-29T04:00:00Z",
        }),
    ];
    json!({ "entries": entries, "total": entries.len() })
}

fn service_logs_payload(asset_id: &str, service: &str) -> Value {
    let entries = vec![
        json!({ "timestamp": "2026-12-29T02:10:00Z", "level": "info", "message": format!("{service} started on {asset_id}") }),
        json!({ "timestamp": "2026-12-29T02:45:12Z", "level": "info", "message": format!("{service} health probe passed (14 ms)") }),
    ];
    json!({ "entries": entries, "total": entries.len() })
}
