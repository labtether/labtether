<div align="center">

<img src=".github/logo.svg" alt="LabTether" width="120" />

# LabTether

**One self-hosted hub for every machine, VM and container in your homelab.**

[![CI](https://github.com/labtether/labtether/actions/workflows/ci.yml/badge.svg)](https://github.com/labtether/labtether/actions/workflows/ci.yml)
[![Rust + GPUI CI](https://github.com/labtether/labtether/actions/workflows/rust-ci.yml/badge.svg)](https://github.com/labtether/labtether/actions/workflows/rust-ci.yml)
[![License](https://img.shields.io/badge/License-Apache%202.0-blue?style=flat-square)](LICENSE)

[Docs](https://labtether.com/docs) &middot; [Website](https://labtether.com) &middot; [Discussions](https://github.com/labtether/labtether/discussions)

</div>

LabTether brings Proxmox, TrueNAS, Docker, and host metrics into one self-hosted
Rust hub that you use in a browser or in a native GPUI desktop app, with a CLI,
cross-platform agents, a Home Assistant integration, and a companion iOS app. Every connection uses TLS 1.3 with hybrid
post-quantum key exchange (`X25519MLKEM768`) and `AES-256-GCM` encryption at rest.

## What is in this repo

- **Hub server (`rust/apps/labtether-hub`):** SQLite (WAL mode, default) or
  PostgreSQL 19 backend, REST API, WebSocket realtime feed, built-in MCP
  server, connectors, alerting, schedules, backup and restore.
- **Desktop app (`rust/apps/labtether-desktop`):** Native GPUI desktop client
  covering Dashboard, Devices, Topology, Services, Containers, Terminal, Files,
  Remote View, Logs, Alerts, Actions, Webhooks, Schedules, Groups, Health,
  Users, Security, Audit Log, and Settings.
- **Browser (`rust/apps/labtether-web`):** The same app compiled to WebAssembly.
  The Hub serves it from its own address.
- **Agents (`rust/apps/labtether-agent`):** Headless native Linux, macOS, and
  Windows agents connecting over strict post-quantum WSS, plus the optional
  `labtether-screen-helper` binary (`rust/crates/agent/screen`) for Remote View.
- **CLI (`rust/apps/labtether-cli`):** Terminal client for hub health, nodes,
  alerts, groups, topology, services, actions, schedules, webhooks, logs, and
  audit events.
- **iOS core (`rust/crates/mobile-ffi`):** UniFFI Rust static library
  (`LabTetherCore.xcframework`) consumed by `labtether-ios`.
- **Push relay (`services/push-relay`):** Cloudflare Worker forwarding APNs
  alerts and Live Activity updates without placing Apple keys on self-hosted hubs.

## Set up LabTether

[Set up LabTether](rust/docs/set-up-labtether.md) goes from an empty folder to
the first connected device in six steps: get the compose file, write the
settings, start the Hub, open it in a browser, add a device, check it.

You need a Linux machine with Docker and the Compose plugin for the Hub. The Hub
makes its own certificates and listens on port 8443.

- Use your own certificates, back up, update and use the CLI:
  [v3 Deployment & Operations Guide](rust/docs/v3-cutover-guide.md)
- Build the image from this repo: `make hub-up`

## Agents and programs

- **Linux and macOS:** `rust/deploy/install-agent.sh`
- **Windows:** `rust/deploy/install-agent.ps1`

Each release has them for these platforms, with a `SHA256SUMS` file:

| Platform | Binary |
|---|---|
| Linux (`amd64`, `arm64`) | `labtether-hub-rs`, `labtether-agent-rs`, `labtether-screen-helper`, `labtether-agent-app`, `labtether-cli-rs` |
| macOS (`universal`) | `labtether-agent-rs`, `labtether-screen-helper`, `LabTether Agent.app`, `labtether-cli-rs`, `labtether-desktop` |
| Windows (`amd64`) | `labtether-agent-rs.exe`, `labtether-screen-helper.exe`, `labtether-agent-app.exe`, `labtether-cli-rs.exe`, `labtether-desktop.exe` |

To set up the agent of one computer with a window instead of a script, get its
package: `LabTether-Agent-*.dmg`, `LabTether-Agent-*-setup.exe`, or
`labtether-agent-app` as `.deb` or `.rpm`.

## Companion repositories

- **[Home Assistant](https://github.com/labtether/labtether-homeassistant):**
  HACS integration with live push on Hub 3.0.
- **iOS (`labtether-ios`):** Native SwiftUI app built on `LabTetherCore.xcframework`.
- **Website (`labtether-website`):** Marketing site and documentation.

## Help

- [Docs](https://labtether.com/docs)
- [Set up LabTether](rust/docs/set-up-labtether.md)
- [v3 Deployment & Operations Guide](rust/docs/v3-cutover-guide.md)
- [Known issues](KNOWN_ISSUES.md) and [support](SUPPORT.md)
- [Changelog](CHANGELOG.md)
- [Security policy](SECURITY.md)
- [GitHub Discussions](https://github.com/labtether/labtether/discussions)

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) and [AGENTS.md](AGENTS.md).
[docs/README.md](docs/README.md) lists the pages in this repo.

## License

[Apache 2.0](LICENSE). Copyright 2026 LabTether.
