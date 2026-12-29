//! Sample infrastructure connectors (Proxmox, Docker, TrueNAS, PBS), storage volumes,
//! incidents, and session recording metadata for read-only demo mode.

use std::collections::BTreeMap;

use labtether_client_core::connections::{ConnectionKind, ConnectionRecord, StorageVolume};
use labtether_client_core::docker_hosts::DockerHostRecord;
use labtether_client_core::endpoints::ContainerSummary;
use labtether_client_core::hub_records::{ContainerHostRecord, ContainerRecord};
use labtether_connector_docker::{ContainerPort, DockerContainer};
use labtether_connector_proxmox::{GuestKind, ProxmoxGuest, ProxmoxNode};
use labtether_connector_storage::{PbsDatastore, TrueNasPool};

use crate::connections::inventory::{Found, GuestPlace};
use crate::routes_connectors::{
    ConnectorKind, ConnectorSummary, LiveContainer, LiveContainers, ProxmoxGuestSummary,
};

/// Read-only connector snapshots returned by `ConnectorsApiState` in demo mode.
#[derive(Debug, Clone)]
pub(crate) struct DemoConnectorsData {
    pub summaries: Vec<ConnectorSummary>,
    pub proxmox_nodes: BTreeMap<String, Vec<ProxmoxNode>>,
    pub proxmox_guests: BTreeMap<(String, String), Vec<ProxmoxGuestSummary>>,
    pub truenas_pools: BTreeMap<String, Vec<TrueNasPool>>,
    pub pbs_datastores: BTreeMap<String, Vec<PbsDatastore>>,
    pub docker_hosts: Vec<DockerHostRecord>,
    pub docker_containers: BTreeMap<String, Vec<DockerContainer>>,
    pub live_containers: LiveContainers,
}

impl DemoConnectorsData {
    pub(crate) fn sample(now: i64) -> Self {
        let summaries = vec![
            ConnectorSummary {
                id: "demo-pve01".to_owned(),
                kind: ConnectorKind::Proxmox,
                name: "pve01".to_owned(),
                base_url: "https://192.0.2.10:8006".to_owned(),
            },
            ConnectorSummary {
                id: "demo-nas01".to_owned(),
                kind: ConnectorKind::Truenas,
                name: "nas01".to_owned(),
                base_url: "https://192.0.2.20".to_owned(),
            },
            ConnectorSummary {
                id: "docker01".to_owned(),
                kind: ConnectorKind::Docker,
                name: "docker01".to_owned(),
                base_url: "https://192.0.2.30:2376".to_owned(),
            },
            ConnectorSummary {
                id: "media01".to_owned(),
                kind: ConnectorKind::Docker,
                name: "media01".to_owned(),
                base_url: "https://192.0.2.60:2376".to_owned(),
            },
        ];

        let mut proxmox_nodes = BTreeMap::new();
        proxmox_nodes.insert(
            "demo-pve01".to_owned(),
            vec![ProxmoxNode {
                node: "pve01".to_owned(),
                status: "online".to_owned(),
                cpu: Some(0.34),
                maxcpu: Some(16),
                mem: Some(46_707_777_536),
                maxmem: Some(68_719_476_736),
                disk: Some(460_000_000_000),
                maxdisk: Some(1_000_000_000_000),
                uptime: Some(1_842_900),
                level: Some("c".to_owned()),
                ssl_fingerprint: None,
            }],
        );

        let mut proxmox_guests = BTreeMap::new();
        proxmox_guests.insert(
            ("demo-pve01".to_owned(), "pve01".to_owned()),
            vec![
                guest_summary(GuestKind::Qemu, 101, "app-vm01", 0.18, 4.0, 8_589_934_592),
                guest_summary(GuestKind::Lxc, 201, "dns-lxc01", 0.04, 2.0, 1_073_741_824),
                guest_summary(
                    GuestKind::Qemu,
                    102,
                    "backup-vm01",
                    0.09,
                    2.0,
                    4_294_967_296,
                ),
            ],
        );

        let mut truenas_pools = BTreeMap::new();
        truenas_pools.insert(
            "demo-nas01".to_owned(),
            vec![
                TrueNasPool {
                    id: 1,
                    name: "tank".to_owned(),
                    status: "ONLINE".to_owned(),
                    healthy: true,
                    size: Some(16_000_000_000_000),
                    allocated: Some(13_920_000_000_000),
                    free: Some(2_080_000_000_000),
                    fragmentation: Some("18%".to_owned()),
                    scan: None,
                },
                TrueNasPool {
                    id: 2,
                    name: "fast-nvme".to_owned(),
                    status: "ONLINE".to_owned(),
                    healthy: true,
                    size: Some(2_000_000_000_000),
                    allocated: Some(740_000_000_000),
                    free: Some(1_260_000_000_000),
                    fragmentation: Some("6%".to_owned()),
                    scan: None,
                },
            ],
        );

        let mut pbs_datastores = BTreeMap::new();
        pbs_datastores.insert(
            "demo-pbs01".to_owned(),
            vec![PbsDatastore {
                store: "backups".to_owned(),
                comment: Some("Nightly VM and LXC backups".to_owned()),
                mount_status: Some("mounted".to_owned()),
                maintenance: None,
            }],
        );

        let docker_hosts = vec![
            DockerHostRecord {
                id: "docker01".to_owned(),
                name: "docker01".to_owned(),
                address: "tls://192.0.2.30:2376".to_owned(),
                tls: true,
                has_client_certificate: true,
                created_by: "alex".to_owned(),
                created_unix: now - 86_400 * 30,
                reachable: Some(true),
                error: None,
                checked_unix: Some(now - 30),
            },
            DockerHostRecord {
                id: "media01".to_owned(),
                name: "media01".to_owned(),
                address: "tls://192.0.2.60:2376".to_owned(),
                tls: true,
                has_client_certificate: true,
                created_by: "alex".to_owned(),
                created_unix: now - 86_400 * 20,
                reachable: Some(true),
                error: None,
                checked_unix: Some(now - 30),
            },
        ];

        let (docker_containers, live_containers) = sample_containers(now);
        Self {
            summaries,
            proxmox_nodes,
            proxmox_guests,
            truenas_pools,
            pbs_datastores,
            docker_hosts,
            docker_containers,
            live_containers,
        }
    }
}

fn guest_summary(
    kind: GuestKind,
    vmid: u64,
    name: &str,
    cpu: f64,
    cpus: f64,
    maxmem: u64,
) -> ProxmoxGuestSummary {
    ProxmoxGuestSummary {
        kind,
        guest: ProxmoxGuest {
            vmid,
            name: Some(name.to_owned()),
            status: "running".to_owned(),
            cpu: Some(cpu),
            cpus: Some(cpus),
            mem: Some(maxmem / 2),
            maxmem: Some(maxmem),
            disk: Some(18_000_000_000),
            maxdisk: Some(64_000_000_000),
            netin: Some(820_000_000),
            netout: Some(540_000_000),
            uptime: Some(640_200),
            template: Some(false),
            tags: Some("demo".to_owned()),
        },
    }
}

fn sample_containers(now: i64) -> (BTreeMap<String, Vec<DockerContainer>>, LiveContainers) {
    let specs = [
        (
            "docker01",
            "ctr-demo-nginx",
            "nginx-proxy",
            "nginx:1.27-alpine",
            "running",
            "Up 14 days",
            "proxy",
            443_u16,
        ),
        (
            "docker01",
            "ctr-demo-grafana",
            "grafana",
            "grafana/grafana:11.4",
            "running",
            "Up 14 days",
            "monitoring",
            3000_u16,
        ),
        (
            "docker01",
            "ctr-demo-prometheus",
            "prometheus",
            "prom/prometheus:v3.2.0",
            "running",
            "Up 14 days",
            "monitoring",
            9090_u16,
        ),
        (
            "docker01",
            "ctr-demo-postgres",
            "postgres",
            "postgres:19-alpine",
            "running",
            "Up 21 days",
            "core",
            5432_u16,
        ),
        (
            "docker01",
            "ctr-demo-kuma",
            "uptime-kuma",
            "louislam/uptime-kuma:1",
            "running",
            "Up 9 days",
            "monitoring",
            3001_u16,
        ),
        (
            "media01",
            "ctr-demo-jellyfin",
            "jellyfin",
            "jellyfin/jellyfin:10.10",
            "running",
            "Up 6 days",
            "media",
            8096_u16,
        ),
    ];

    let mut by_host: BTreeMap<String, Vec<DockerContainer>> = BTreeMap::new();
    let mut live_list = Vec::with_capacity(specs.len());
    for (host, id, name, image, state, status, stack, port) in specs {
        let mut labels = BTreeMap::new();
        labels.insert("com.docker.compose.project".to_owned(), stack.to_owned());
        by_host
            .entry(host.to_owned())
            .or_default()
            .push(DockerContainer {
                id: id.to_owned(),
                names: vec![format!("/{name}")],
                image: image.to_owned(),
                image_id: format!("sha256:demo-{name}"),
                state: state.to_owned(),
                status: status.to_owned(),
                created: now - 86_400 * 14,
                ports: vec![ContainerPort {
                    ip: "192.0.2.30".to_owned(),
                    private_port: port,
                    public_port: port,
                    port_type: "tcp".to_owned(),
                }],
                labels,
            });
        live_list.push(LiveContainer {
            stack: Some(stack.to_owned()),
            record: ContainerRecord {
                summary: ContainerSummary {
                    id: id.to_owned(),
                    host_asset_id: host.to_owned(),
                    name: name.to_owned(),
                    image: image.to_owned(),
                    state: state.to_owned(),
                    status: status.to_owned(),
                    ports: vec![format!("{port}:{port}/tcp")],
                },
                connector_id: Some(host.to_owned()),
                can_control: false,
            },
        });
    }

    let hosts = vec![
        ContainerHostRecord {
            connector_id: "docker01".to_owned(),
            name: "docker01".to_owned(),
            reachable: true,
            container_count: 5,
            error: None,
        },
        ContainerHostRecord {
            connector_id: "media01".to_owned(),
            name: "media01".to_owned(),
            reachable: true,
            container_count: 1,
            error: None,
        },
    ];
    (
        by_host,
        LiveContainers {
            hosts,
            containers: live_list,
        },
    )
}

/// Sample infrastructure connections shown on `GET /api/v2/connections`.
pub(crate) fn demo_connections(now: i64) -> Vec<ConnectionRecord> {
    vec![
        ConnectionRecord {
            id: "demo-pve01".to_owned(),
            kind: ConnectionKind::Proxmox,
            name: "pve01".to_owned(),
            address: "https://192.0.2.10:8006".to_owned(),
            token_id: "labtether@pve!demo".to_owned(),
            ca_cert_pem: None,
            fingerprint: None,
            created_by: "alex".to_owned(),
            created_unix: now - 86_400 * 45,
            reachable: Some(true),
            error: None,
            checked_unix: Some(now - 30),
            found: Some("Proxmox VE 9.0, 1 node, 3 guests".to_owned()),
            version: "demo-1".to_owned(),
        },
        ConnectionRecord {
            id: "demo-nas01".to_owned(),
            kind: ConnectionKind::Truenas,
            name: "nas01".to_owned(),
            address: "https://192.0.2.20".to_owned(),
            token_id: String::new(),
            ca_cert_pem: None,
            fingerprint: None,
            created_by: "alex".to_owned(),
            created_unix: now - 86_400 * 45,
            reachable: Some(true),
            error: None,
            checked_unix: Some(now - 30),
            found: Some("TrueNAS 25.04, 2 pools".to_owned()),
            version: "demo-1".to_owned(),
        },
    ]
}

/// Sample Proxmox guests and storage volumes loaded into `CollectorSupervisor::inventory()`.
pub(crate) fn demo_inventory(now: i64) -> Vec<(&'static str, Found)> {
    let mut guests = BTreeMap::new();
    guests.insert(
        "pve01-vm-101".to_owned(),
        GuestPlace {
            node: "pve01".to_owned(),
            node_asset_id: "pve01".to_owned(),
            kind: GuestKind::Qemu,
            vmid: 101,
            name: "app-vm01".to_owned(),
        },
    );
    guests.insert(
        "pve01-lxc-201".to_owned(),
        GuestPlace {
            node: "pve01".to_owned(),
            node_asset_id: "pve01".to_owned(),
            kind: GuestKind::Lxc,
            vmid: 201,
            name: "dns-lxc01".to_owned(),
        },
    );
    guests.insert(
        "pve01-vm-102".to_owned(),
        GuestPlace {
            node: "pve01".to_owned(),
            node_asset_id: "pve01".to_owned(),
            kind: GuestKind::Qemu,
            vmid: 102,
            name: "backup-vm01".to_owned(),
        },
    );
    vec![
        (
            "demo-pve01",
            Found {
                words: "Proxmox VE 9.0, 1 node, 3 guests".to_owned(),
                volumes: vec![StorageVolume {
                    asset_id: "pve01".to_owned(),
                    name: "local-zfs".to_owned(),
                    kind: "ZFS storage".to_owned(),
                    problem: None,
                    used_bytes: Some(980_000_000_000),
                    total_bytes: Some(2_000_000_000_000),
                    checked_unix: now - 30,
                }],
                guests,
                environments: Vec::new(),
            },
        ),
        (
            "demo-nas01",
            Found {
                words: "TrueNAS 25.04, 2 pools".to_owned(),
                volumes: vec![
                    StorageVolume {
                        asset_id: "nas01".to_owned(),
                        name: "tank".to_owned(),
                        kind: "ZFS pool".to_owned(),
                        problem: Some("87% full".to_owned()),
                        used_bytes: Some(13_920_000_000_000),
                        total_bytes: Some(16_000_000_000_000),
                        checked_unix: now - 30,
                    },
                    StorageVolume {
                        asset_id: "nas01".to_owned(),
                        name: "fast-nvme".to_owned(),
                        kind: "ZFS pool".to_owned(),
                        problem: None,
                        used_bytes: Some(740_000_000_000),
                        total_bytes: Some(2_000_000_000_000),
                        checked_unix: now - 30,
                    },
                ],
                guests: BTreeMap::new(),
                environments: Vec::new(),
            },
        ),
    ]
}
