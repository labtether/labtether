# LabTether Rust + GPUI Workspace

Unified Cargo workspace for LabTether's protocol, agent, CLI, hub, shared client core, mobile FFI boundary, connectors, and GPUI desktop app.

## Layout

| Path | Responsibility |
|---|---|
| `crates/protocol` | Wire message types shared by hub and agents (zero async/IO deps) |
| `crates/pq-crypto` | Post-quantum TLS 1.3 (`X25519MLKEM768` via `aws-lc-rs`) and `AES-256-GCM` at-rest sealing |
| `crates/release-trust` | The keys that agents trust, and the signatures of a release |
| `crates/rfb` | The VNC protocol for Remote View |
| `crates/agent/*` | Agent config, platform readers, security policy, core WS loop, capabilities, `labtether-screen-helper` (`screen`), self-update |
| `crates/cli/*` | CLI HTTP client and OS config ACL support |
| `crates/client-core` | Shared typed post-quantum HTTPS Hub API client for CLI, GPUI desktop, and iOS |
| `crates/mobile-ffi` | UniFFI `0.33` Swift boundary over `client-core` for `LabTetherCore.xcframework` |
| `crates/hub-db` | `sqlx` SQLite (default, WAL mode) and PostgreSQL 19 migrations, store traits, and JSON backup/restore snapshots |
| `crates/hub-core` | Hub domain logic (assets, enrollment, heartbeat ingestion, auth, alerts) |
| `crates/hub-server` | Axum HTTP API and in-process test harness |
| `crates/ui-state` | Pure client state machines with zero `gpui` dependency |
| `crates/ui-kit` | WCAG AA design tokens and optional GPUI primitives |
| `crates/ui-desktop` | GPUI desktop views |
| `apps/*` | Thin binaries: `labtether-hub`, `labtether-agent`, `labtether-cli`, `labtether-desktop`, `labtether-web` |
| `crates/vendor` | `alacritty_terminal` with the change for browsers |
| `xtask` | Workspace automation (`affected`, `build-ios-xcframework`, `build-web`, `check`, `check-latest-gpui`, `check-policy`, `cutover-audit`, `pack-linux`, `pack-macos`, `pack-windows`, `package-release`, `seal-candidate`, `sign-file`, `smoke-desktop`, `smoke-docker`, `verify-seal`, `verify-sig`, `verify-workspace`, `visual-parity`, `workflow-costs`) |

## Common commands

Run from `rust/`:

```bash
rustup update stable
cargo xtask check-policy
cargo xtask check-latest-gpui
cargo xtask build-ios-xcframework --bindings-only --out-dir /tmp/lt-ios-bindings
cargo xtask check --base origin/main
cargo nextest run --profile gate
```

To check the GPUI desktop app (requires Wayland/XKB/Vulkan headers on Linux, or native macOS/Windows):

```bash
cargo check -p labtether-desktop
```

## Testing rules

- Always use the latest stable Rust (`rustup update stable`) and the latest non-yanked stable `gpui` release from crates.io.
- All TLS uses post-quantum hybrid key exchange (`X25519MLKEM768` via `rustls` + `aws-lc-rs`, never `ring`) and `AES-256-GCM` for at-rest sealing.
- Keep tests focused on security boundaries, migrations/state integrity, real in-process Hub/Agent/Client flows, and pure `ui-state` transitions.
- Do not add getter-only, duplicate, or mock-mirror unit tests.
- Keep `crates/ui-state` free of `gpui` and `crates/protocol` free of async/IO crates (`cargo xtask verify-workspace` enforces both).
