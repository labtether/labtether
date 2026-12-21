<div align="center">

<img src=".github/logo.svg" alt="LabTether" width="120" />

# LabTether

**One self-hosted hub for every machine, VM and container in your homelab.**

[![CI](https://github.com/labtether/labtether/actions/workflows/ci.yml/badge.svg)](https://github.com/labtether/labtether/actions/workflows/ci.yml)
[![Rust + GPUI CI](https://github.com/labtether/labtether/actions/workflows/rust-ci.yml/badge.svg)](https://github.com/labtether/labtether/actions/workflows/rust-ci.yml)
[![License](https://img.shields.io/badge/License-Apache%202.0-blue?style=flat-square)](LICENSE)

[Docs](https://labtether.com/docs) &middot; [Website](https://labtether.com) &middot; [Discussions](https://github.com/labtether/labtether/discussions)

</div>

<p align="center">
  <img src="screenshots/dashboard.png" alt="LabTether dashboard" width="900" />
</p>

LabTether brings Proxmox, TrueNAS, Docker, Home Assistant, and host metrics into
one self-hosted Rust hub with a native GPUI desktop app, CLI, cross-platform
agents, and a companion iOS app. Every connection uses TLS 1.3 with hybrid
post-quantum key exchange (`X25519MLKEM768`) and `AES-256-GCM` encryption at rest.

## What is in this repo

- **Hub server (`rust/apps/labtether-hub`):** PostgreSQL 19 backend, REST API,
  WebSocket realtime feed, built-in MCP server, connectors, alerting, schedules,
  backup and restore.
- **Desktop app (`rust/apps/labtether-desktop`):** Native GPUI desktop client
  covering Dashboard, Devices, Topology, Services, Containers, Terminal, Files,
  Remote View, Logs, Alerts, Actions, Webhooks, Schedules, Groups, Health,
  Users, Security, Audit Log, and Settings.
- **Agents (`rust/apps/labtether-agent`):** Native Linux, macOS, and Windows
  agents connecting over strict post-quantum WSS.
- **CLI (`rust/apps/labtether-cli`):** Terminal client for hub health, nodes,
  alerts, groups, topology, services, actions, schedules, webhooks, logs, and
  audit events.
- **iOS core (`rust/crates/mobile-ffi`):** UniFFI Rust static library
  (`LabTetherCore.xcframework`) consumed by `labtether-ios`.
- **Push relay (`services/push-relay`):** Cloudflare Worker forwarding APNs
  alerts and Live Activity updates without placing Apple keys on self-hosted hubs.

## Run the v3 Hub with Docker Compose

You need Docker with Compose 2.33.1 or newer. From `rust/deploy/`:

```bash
cat > .env <<'EOF'
POSTGRES_PASSWORD=replace-with-url-safe-password
LABTETHER_API_TOKEN=replace-with-api-token
LABTETHER_AGENT_TOKEN=replace-with-agent-token
LABTETHER_TLS_CERT=/etc/labtether/certs/hub.crt
LABTETHER_TLS_KEY=/etc/labtether/certs/hub.key
LABTETHER_TLS_STRICT_PQ=true
EOF

docker compose -f docker-compose.v3.yml up -d --build
```

Full deployment, backup/restore, CLI, agent installer, and GPUI desktop
instructions live in [rust/docs/v3-cutover-guide.md](rust/docs/v3-cutover-guide.md).

## Install agents

- **Linux / macOS:** `rust/deploy/install-agent.sh`
- **Windows:** `rust/deploy/install-agent.ps1`

| Platform | Binary |
|---|---|
| Linux (`amd64`, `arm64`) | `labtether-hub-rs`, `labtether-agent-rs`, `labtether-cli-rs` |
| macOS (`universal`) | `labtether-agent-rs`, `labtether-cli-rs`, `labtether-desktop` |
| Windows (`amd64`) | `labtether-agent-rs.exe`, `labtether-cli-rs.exe`, `labtether-desktop.exe` |

## Companion repositories

- **[Home Assistant](https://github.com/labtether/labtether-homeassistant):**
  HACS integration and Supervisor add-on.
- **iOS (`labtether-ios`):** Native SwiftUI app built on `LabTetherCore.xcframework`.
- **Website (`labtether-website`):** Marketing site and documentation.

## Help

- [Docs](https://labtether.com/docs)
- [v3 Deployment & Operations Guide](rust/docs/v3-cutover-guide.md)
- [Known issues](KNOWN_ISSUES.md) and [support](SUPPORT.md)
- [Changelog](CHANGELOG.md)
- [Security policy](SECURITY.md)
- [GitHub Discussions](https://github.com/labtether/labtether/discussions)

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md). Architecture
and operations references live in [docs/internal/](docs/internal/).

## License

[Apache 2.0](LICENSE). Copyright 2026 LabTether.
