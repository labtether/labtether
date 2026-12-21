# LabTether v3 Cutover Guide

Run the Rust + GPUI v3 stack alongside the Go/Next.js v2 Hub until verification passes on your test hosts.

## Architecture

Active repositories (4 total):

- `labtether/labtether`: Unified v3 Rust + GPUI monorepo (`rust/` workspace plus `services/push-relay/`)
- `labtether/labtether-ios`: Swift iOS app consuming `LabTetherCore.xcframework`
- `labtether/labtether-homeassistant`: Home Assistant integration and add-on
- `labtether/labtether-website`: Marketing site and docs

Former standalone repos (`protocol`, `labtether-agent`, `labtether-cli`, `mac-agent`, `win-agent`, `labtether-linux`) are archived and replaced by `rust/` crates.

Rust + GPUI workspace (`rust/Cargo.toml`, edition `2024`, `channel = "stable"`, `unsafe_code = "forbid"`):

| Layer | Workspace crates |
| --- | --- |
| Wire and crypto | `crates/protocol`, `crates/pq-crypto` |
| Agent | `crates/agent/{capabilities,config,core,local-api,macos-sys,platform,security}` |
| CLI and shared client | `crates/cli/{client,platform}`, `crates/client-core`, `crates/mobile-ffi` |
| Hub backend | `crates/hub-db`, `crates/hub-core`, `crates/hub-server` |
| Connectors | `crates/connectors/{proxmox,docker,storage,integrations}` |
| GPUI UI | `crates/ui-state`, `crates/ui-kit`, `crates/ui-desktop` |
| Binaries and tooling | `apps/{labtether-agent,labtether-cli,labtether-hub,labtether-desktop}`, `xtask` |

Encryption requirements:

- Transport: TLS 1.3 with hybrid `X25519MLKEM768` via `rustls` + `aws-lc-rs` (`prefer-post-quantum`, no `ring`).
- Data at rest: `AES-256-GCM` via `crates/pq-crypto`.

## Pre-Cutover Checks

Run from `rust/`:

```bash
rustup update stable
cargo xtask verify-workspace
cargo xtask check-latest-gpui
cargo xtask cutover-audit
```

`cargo xtask cutover-audit` (also run as part of `cargo xtask check-policy`) checks:

- `no_ring_in_lockfile`: zero active `ring` packages in `Cargo.lock`
- `forbid_unsafe_workspace`: `unsafe_code = "forbid"` in `[workspace.lints.rust]`
- `latest_stable_toolchain`: `channel = "stable"` in `rust-toolchain.toml`
- `pq_tls_everywhere`: `X25519MLKEM768` enforced in `pq-crypto` and wired in `hub-server`, `client-core`, `agent/core`, and `ui-desktop`
- `all_19_gpui_pages`: all 19 page variants and view files present
- `postgres_migrations_and_tests`: migrations `0001` through `0008` and consolidated Postgres round-trip test suites (`pg_core.rs`, `pg_domains.rs`) present
- `connectors_wired`: all 4 connector crates in `[workspace].members` and `hub-server` dependencies
- `production_deploy_assets`: `deploy/Dockerfile.hub`, `deploy/Dockerfile.agent`, and `deploy/docker-compose.v3.yml` present

## Database Migrations, Backup, and Restore

`labtether-hub-rs` reads `DATABASE_URL` and applies SQLx migrations `0001` through `0008` before running `migrate`, `backup`, or `restore`:

```bash
export DATABASE_URL="postgres://labtether:replace-with-password@192.0.2.10:5432/labtether"

# Apply migrations
cargo run --release -p labtether-hub-rs -- migrate

# Export a JSON snapshot (mode 0600, atomic temp-file + rename)
cargo run --release -p labtether-hub-rs -- backup --output /var/lib/labtether/backups/hub-snapshot.json

# Restore a JSON snapshot
cargo run --release -p labtether-hub-rs -- restore --input /var/lib/labtether/backups/hub-snapshot.json
```

In containers, call `/usr/local/bin/labtether-hub-rs` with the same flags (`-o` and `-i` are aliases for `--output` and `--input`).

The JSON snapshot (`HubSnapshot` format version 2) exports and restores all 33 tables from migrations `0001` through `0008` in foreign-key dependency order with atomic `0600` writes. Older format version 1 snapshots (`assets` and `alerts`) remain supported on restore.

### Upgrading from PostgreSQL 18 to PostgreSQL 19

PostgreSQL major versions are not binary-compatible on disk, and `postgres:19-alpine` stores data under `/var/lib/postgresql/19/docker` rather than `/var/lib/postgresql/18/docker`. Before switching an existing deployment from PostgreSQL 18 to PostgreSQL 19:

1. Back up the running PostgreSQL 18 instance with both `labtether-hub-rs backup --output /var/lib/labtether/backups/pre-pg19.json` and `pg_dump --format=custom` (or `pg_dumpall`).
2. Stop the Hub and PostgreSQL 18 stack without deleting the backup volume.
3. Start the PostgreSQL 19 stack with a clean `/var/lib/postgresql/19/docker` data directory.
4. Run `labtether-hub-rs migrate`, then restore with `labtether-hub-rs restore --input /var/lib/labtether/backups/pre-pg19.json` (or `pg_restore`) and verify `/healthz` and fleet inventory before removing the old PostgreSQL 18 data directory.

## Hub Server and Docker Compose v3

Direct server launch with strict post-quantum TLS 1.3:

```bash
export LABTETHER_LISTEN_ADDR="0.0.0.0:8080"
export DATABASE_URL="postgres://labtether:replace-with-password@192.0.2.10:5432/labtether"
export LABTETHER_API_TOKEN="replace-with-api-token"
export LABTETHER_AGENT_TOKEN="replace-with-agent-token"
export LABTETHER_TLS_CERT="/etc/labtether/certs/hub.crt"
export LABTETHER_TLS_KEY="/etc/labtether/certs/hub.key"
export LABTETHER_TLS_STRICT_PQ="true"

/usr/local/bin/labtether-hub-rs
```

Build container images from the repo root (build context is `rust/`):

```bash
docker build -f rust/deploy/Dockerfile.hub -t labtether-hub-rs:local rust
docker build -f rust/deploy/Dockerfile.agent -t labtether-agent-rs:local rust
```

Start PostgreSQL 19 and the v3 Hub stack from `rust/deploy/`:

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

`docker-compose.v3.yml` probes `/healthz` with `/usr/local/bin/labtether-hub-rs healthcheck`, which negotiates strict post-quantum TLS 1.3 (`X25519MLKEM768`) directly without shipping `curl` in the container image.

## CLI v3

The `v3` namespace defaults to `--strict-pq` (`LABTETHER_TLS_STRICT_PQ=true`) and rejects plaintext HTTP to non-loopback hosts with exit code `2`.

```bash
export LABTETHER_HOST="https://hub.example.test:8080"
export LABTETHER_API_TOKEN="replace-with-api-token"

labtether-cli-rs v3 --ca-cert /etc/labtether/certs/ca.pem health
labtether-cli-rs v3 --ca-cert /etc/labtether/certs/ca.pem nodes --json
labtether-cli-rs v3 --ca-cert /etc/labtether/certs/ca.pem alerts
labtether-cli-rs v3 --ca-cert /etc/labtether/certs/ca.pem ack-alert nas01
labtether-cli-rs v3 --ca-cert /etc/labtether/certs/ca.pem logs --asset nas01 --limit 50
labtether-cli-rs v3 --ca-cert /etc/labtether/certs/ca.pem audit --limit 50
```

Other `v3` commands: `whoami`, `groups`, `topology`, `services`, `actions`, `run-action <id>`, `schedules`, `webhooks`.

## GPUI Desktop

`labtether-desktop` defaults `LABTETHER_TLS_STRICT_PQ` to `true` when unset. Pass `LABTETHER_TLS_STRICT_PQ=false` only when connecting to a non-PQ legacy server.

```bash
export LABTETHER_HUB_URL="https://hub.example.test:8080"
export LABTETHER_API_TOKEN="replace-with-api-token"
export LABTETHER_CA_CERT="/etc/labtether/certs/ca.pem"
export LABTETHER_TLS_STRICT_PQ="true"

cargo run --release -p labtether-desktop
```

Pages included: Dashboard, Devices, Topology, Services, Containers, Terminal, Files, Remote View, Logs, Alerts, Actions, Webhooks, Schedules, Groups, Health, Users, Security, Audit Log, Settings.

## iOS `LabTetherCore.xcframework` Rebuild

Run from `rust/`:

```bash
# Preview commands without building
cargo xtask build-ios-xcframework --dry-run

# Generate Swift bindings only (Linux, Windows, or macOS)
cargo xtask build-ios-xcframework --bindings-only --out-dir ../dist/ios

# Build full XCFramework (macOS with Xcode; targets aarch64-apple-ios, aarch64-apple-ios-sim, x86_64-apple-ios)
cargo xtask build-ios-xcframework --out-dir ../dist/ios
```

Copy the rebuilt `dist/ios/LabTetherCore.xcframework` and generated Swift bindings into the `labtether-ios` project before archiving a release.

## Rollback to Legacy Go Hub

1. Export a pre-rollback snapshot from the v3 Hub and keep the v3 database volume intact:
   ```bash
   docker compose -f rust/deploy/docker-compose.v3.yml exec labtether-hub-rs \
     /usr/local/bin/labtether-hub-rs backup --output /var/lib/labtether/backups/pre-rollback.json
   ```
2. Stop the v3 stack without removing volumes (do not pass `-v`):
   ```bash
   docker compose -f rust/deploy/docker-compose.v3.yml down
   ```
3. Restore the legacy v2 Hub database from the pre-cutover backup, then start a pinned v2.x release image by tag and digest from GitHub Container Registry (for example `ghcr.io/labtether/labtether:<v2-tag>@sha256:<digest>`).
4. Repoint DNS or the reverse proxy for `hub.example.test` to the legacy Hub address if changed during cutover.
5. Verify `/healthz` responds, check agent reconnects on hosts such as `nas01`, and retain `/var/lib/labtether/backups/pre-rollback.json` for diagnosis.
