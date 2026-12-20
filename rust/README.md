# LabTether Rust + GPUI Workspace

Unified Cargo workspace for LabTether's protocol, agent, CLI, hub, shared client core, mobile FFI boundary, and GPUI desktop app. It ships beside the existing Go/Next.js hub until each component reaches parity on the lab machines.

## Layout

| Path | Responsibility |
|---|---|
| `crates/protocol` | Wire message types shared by hub and agents (zero async/IO deps) |
| `crates/agent/*` | Agent config, platform readers, security policy, core WS loop, capabilities, local API |
| `crates/cli/*` | CLI HTTP client and OS config ACL support |
| `crates/client-core` | Shared typed Hub API client for CLI, GPUI desktop, and iOS |
| `crates/mobile-ffi` | Thin FFI boundary over `client-core` for the iOS SwiftUI shell (`xcframework`) |
| `crates/hub-db` | Database schema migrations and repository traits |
| `crates/hub-core` | Hub domain logic (assets, enrollment, heartbeat ingestion, auth, alerts) |
| `crates/hub-server` | Axum HTTP API and in-process test harness |
| `crates/ui-state` | Pure client state machines with zero `gpui` dependency |
| `crates/ui-kit` | WCAG AA design tokens and optional GPUI primitives |
| `crates/ui-desktop` | GPUI desktop views |
| `apps/*` | Thin binaries: `labtether-hub`, `labtether-agent`, `labtether-cli`, `labtether-desktop` |
| `xtask` | Workspace automation (`affected`, `check`, `check-latest-gpui`, `verify-workspace`) |

## Common commands

Run from `rust/`:

```bash
rustup update stable
cargo xtask verify-workspace
cargo xtask check --base origin/main
cargo nextest run
```

To check the GPUI desktop app (requires Wayland/XKB/Vulkan headers on Linux, or native macOS/Windows):

```bash
cargo check -p labtether-desktop
```

## Testing rules

- Always use the latest stable Rust (`rustup update stable`) and the latest non-yanked stable `gpui` release from crates.io.
- Keep tests focused on security boundaries, migrations/state integrity, real in-process Hub/Agent/Client flows, and pure `ui-state` transitions.
- Do not add getter-only, duplicate, or mock-mirror unit tests.
- Keep `crates/ui-state` free of `gpui` and `crates/protocol` free of async/IO crates (`cargo xtask verify-workspace` enforces both).
