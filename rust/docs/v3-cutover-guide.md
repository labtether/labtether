# LabTether v3 Cutover Guide

New to LabTether? Start with [Set up LabTether](set-up-labtether.md). To bring the data of a 2.0 Hub along, follow [Move from LabTether 2.0](move-from-2.0.md).

Run the Rust + GPUI v3 stack alongside the Go/Next.js v2 Hub until verification passes on your test hosts.

## Architecture

Active repositories (4 total):

- `labtether/labtether`: Unified v3 Rust + GPUI monorepo (`rust/` workspace plus `services/push-relay/`)
- `labtether/labtether-ios`: Swift iOS app consuming `LabTetherCore.xcframework`
- `labtether/labtether-homeassistant`: Home Assistant HACS integration
- `labtether/labtether-website`: Marketing site and docs

Former standalone repos (`protocol`, `labtether-agent`, `labtether-cli`, `mac-agent`, `win-agent`, `labtether-linux`) are archived and replaced by `rust/` crates.

Rust + GPUI workspace (`rust/Cargo.toml`, edition `2024`, `channel = "stable"`, `unsafe_code = "forbid"`):

| Layer | Workspace crates |
| --- | --- |
| Wire and crypto | `crates/protocol`, `crates/pq-crypto`, `crates/rfb` |
| Agent | `crates/agent/{capabilities,config,core,macos-sys,platform,screen,security,update,windows-sys}`, `crates/release-trust` |
| CLI and shared client | `crates/cli/{client,platform}`, `crates/client-core`, `crates/mobile-ffi` |
| Hub backend | `crates/hub-db`, `crates/hub-core`, `crates/hub-server` |
| Connectors | `crates/connectors/{proxmox,docker,storage,integrations}` |
| GPUI UI | `crates/ui-state`, `crates/ui-kit`, `crates/ui-desktop` |
| Binaries and tooling | `apps/{labtether-agent,labtether-cli,labtether-hub,labtether-desktop,labtether-web}`, `xtask` |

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
- `postgres_migrations_and_tests`: the base migrations `0001` through `0008` and the consolidated Postgres round-trip test suites (`pg_core.rs`, `pg_domains.rs`) present
- `connectors_wired`: all 4 connector crates in `[workspace].members` and `hub-server` dependencies
- `production_deploy_assets`: `deploy/Dockerfile.hub`, `deploy/Dockerfile.agent`, and `deploy/docker-compose.v3.yml` present

## Database Migrations, Backup, and Restore

When `DATABASE_URL` is unset, `labtether-hub-rs` uses a built-in SQLite (WAL mode) database at `$LABTETHER_DATA_DIR/hub.db`. Set `DATABASE_URL` to a `postgres://` URL to use PostgreSQL 19 instead. In either mode, `labtether-hub-rs` applies every SQLx migration before running `migrate`, `backup`, or `restore`:

```bash
# Optional: omit DATABASE_URL to use default SQLite at $LABTETHER_DATA_DIR/hub.db
export DATABASE_URL="postgres://labtether:replace-with-password@192.0.2.10:5432/labtether"

# Apply migrations
cargo run --release -p labtether-hub-rs -- migrate

# Export a JSON snapshot (mode 0600, atomic temp-file + rename)
cargo run --release -p labtether-hub-rs -- backup --output /var/lib/labtether/backups/hub-snapshot.json

# Restore a JSON snapshot
cargo run --release -p labtether-hub-rs -- restore --input /var/lib/labtether/backups/hub-snapshot.json
```

Run one Hub for each database. Device connections, terminals and screens live in its memory, and a second Hub on the same SQLite or PostgreSQL database stops at startup.

In containers, call `/usr/local/bin/labtether-hub-rs` with the same flags (`-o` and `-i` are aliases for `--output` and `--input`).

The JSON snapshot (`HubSnapshot` format version 2) exports and restores all tables from these migrations, except the recordings of terminals and screens, in foreign-key dependency order with atomic `0600` writes. Older format version 1 snapshots (`assets` and `alerts`) remain supported on restore.

An admin can also do this over the API, without stopping the Hub first: `GET /api/v2/backup/export` and `POST /api/v2/backup/restore`. After that restore the Hub disconnects all devices and answers every request with "A backup was restored. Restart the Hub to use it.", until you run `docker compose restart labtether-hub-rs`.

### The encryption key

The database holds the client keys of Docker hosts, the tokens of connections (Proxmox VE, Portainer, TrueNAS, Unraid, Proxmox Backup Server), the BMC passwords of IPMI consoles, the secrets of webhooks, the passwords and tokens of notification channels, the keys of two-factor sign-in and the client secret of single sign-on only in encrypted form. The key for them is not in the database, so a backup needs both. The Hub makes the key on its first start and keeps it in `encryption.key` in its data folder. It never replaces that file. `LABTETHER_ENCRYPTION_KEY` (32 random bytes in base64) is used instead when the Hub gets it.

With Docker Compose, save both:

```bash
docker compose exec labtether-hub-rs /usr/local/bin/labtether-hub-rs backup --output /var/lib/labtether/backups/hub.json
docker compose cp labtether-hub-rs:/var/lib/labtether/backups/hub.json hub.json
docker compose cp labtether-hub-rs:/var/lib/labtether/encryption.key encryption.key
```

Keep both files private. To put the key back, stop the Hub first:

```bash
docker compose stop labtether-hub-rs
docker compose run --rm --no-deps -T --entrypoint sh labtether-hub-rs \
  -c 'umask 077; cat > /var/lib/labtether/encryption.key' < encryption.key
docker compose up -d
```

Without the right key the Hub still starts. Its log, the Docker host, the connection, the webhook and the channel say that the saved secret cannot be read, and the webhook and the channel send nothing. Put the key back, enter the token of the connection or the password of the channel again, or remove the host or webhook and add it again.

No command encrypts the saved secrets again with another key. If somebody else got the key and the database, change the secrets themselves: the tokens of connections, the passwords of channels and the secrets of webhooks.

### Changing passwords and tokens

| Secret | How |
| --- | --- |
| `LABTETHER_API_TOKEN` | Change it in `.env`, then `docker compose up -d`. Programs that use it need the new one. |
| `LABTETHER_AGENT_TOKEN` | Change it in `.env`, then `docker compose up -d`. Devices that joined with it need the new one in their token file. Devices with their own credential go on. |
| `POSTGRES_PASSWORD` (PostgreSQL only) | Change it in the database first: `docker compose -f compose.yml -f docker-compose.postgres.yml exec postgres psql -U labtether -c '\password'`. Then change it in `.env` and run `docker compose -f compose.yml -f docker-compose.postgres.yml up -d`. A change in `.env` alone locks the Hub out, because PostgreSQL reads it only when it makes the database. |
| Password of a user | Your own: on the Security page. Of another person: an admin, on the Users page. An only admin who forgot it connects with `LABTETHER_API_TOKEN` and sets it on the Users page. `LABTETHER_ADMIN_PASSWORD` never changes an existing one. |

### Upgrading from PostgreSQL 18 to PostgreSQL 19

PostgreSQL major versions are not binary-compatible on disk, and `postgres:19-alpine` stores data under `/var/lib/postgresql/19/docker` rather than `/var/lib/postgresql/18/docker`. Before switching an existing deployment from PostgreSQL 18 to PostgreSQL 19:

1. Back up the running PostgreSQL 18 instance with both `labtether-hub-rs backup --output /var/lib/labtether/backups/pre-pg19.json` and `pg_dump --format=custom` (or `pg_dumpall`).
2. Stop the Hub and PostgreSQL 18 stack without deleting the backup volume.
3. Start the PostgreSQL 19 stack with a clean `/var/lib/postgresql/19/docker` data directory.
4. Run `labtether-hub-rs migrate`, then restore with `labtether-hub-rs restore --input /var/lib/labtether/backups/pre-pg19.json` (or `pg_restore`) and verify `/healthz` and fleet inventory before removing the old PostgreSQL 18 data directory.

## Hub Server and Docker Compose v3

[Set up LabTether](set-up-labtether.md) has the usual setup with Docker Compose. In a copy of this repo, `make hub-up` builds the image from source and starts the same stack from `rust/deploy/` with its `.env`.

Build container images from the repo root (build context is `rust/`):

```bash
docker build -f rust/deploy/Dockerfile.hub -t labtether-hub-rs:local rust
docker build -f rust/deploy/Dockerfile.agent -t labtether-agent-rs:local rust
```

### Certificates

| `.env` | What the Hub does |
| --- | --- |
| nothing (`LABTETHER_TLS_MODE=auto`) | Makes its own CA and certificate and keeps them in the `hub-data` volume. The certificate names `localhost` and the host in `LABTETHER_EXTERNAL_URL`. |
| `LABTETHER_TLS_MODE=acme` (or `letsencrypt`) | Requests and renews a Let's Encrypt certificate over HTTP-01 (`/.well-known/acme-challenge/`) and hot-reloads it over PQ TLS 1.3 without restarting. Persists account keys and PEM files in `$LABTETHER_DATA_DIR/certs/acme/`. |
| `LABTETHER_TLS_MODE=tailscale` | Fetches and renews your node's `.ts.net` Let's Encrypt certificate directly from `tailscaled` via LocalAPI and hot-reloads it over PQ TLS 1.3 (`X25519MLKEM768`). Combine with `LABTETHER_TAILSCALE_SERVE=serve` or `funnel` for end-to-end encrypted Tailscale passthrough with zero router port forwarding. |
| `LABTETHER_TLS_CERT` and `LABTETHER_TLS_KEY` | Uses your certificate. These win over `LABTETHER_TLS_MODE`. |
| `LABTETHER_TLS_MODE=disabled` | Serves plain HTTP. Only for a proxy on the same machine that handles HTTPS. Set `LABTETHER_EXTERNAL_URL` to the `https://` address of the proxy, or nobody can sign in with a browser. |
| `LABTETHER_TRUSTED_PROXIES` | Comma-separated proxy IP addresses or CIDRs (for example `127.0.0.1,172.16.0.0/12`). When empty, forwarded headers are ignored. Set it behind a reverse proxy so sign-in rate limits count per client address. |
| `LABTETHER_WOL_HUB_BROADCAST` | `true` lets a Hub in Docker send Wake-on-LAN packets itself. Use it only when the container has its own address in your network (macvlan or host networking). Without it, other devices with an agent send them. |

Let's Encrypt checks the name on port 80, which must reach the Hub from the internet. Set `LABTETHER_TLS_MODE=acme` and the public name in `LABTETHER_EXTERNAL_URL`, download [`docker-compose.acme.yml`](../deploy/docker-compose.acme.yml) beside `compose.yml`, and start with:

```bash
docker compose -f compose.yml -f docker-compose.acme.yml up -d
```

These go in `.env` too:

| Setting | Default | What it is for |
| --- | --- | --- |
| `LABTETHER_ACME_DOMAINS` | Host from `LABTETHER_EXTERNAL_URL` | Comma-separated public DNS hostnames for the certificate (HTTP-01 does not support wildcards or IPs). |
| `LABTETHER_ACME_EMAIL` | unset | Contact email registered on your Let's Encrypt account. |
| `LABTETHER_ACME_DIRECTORY_URL` | Let's Encrypt production | Set `staging` to test against Let's Encrypt staging, or pass a custom ACME v2 directory URL. |
| `LABTETHER_ACME_HTTP_BIND` | `0.0.0.0:80` | Bind address for the standalone HTTP-01 challenge listener. Inside a rootless container, set e.g. `0.0.0.0:8081` and publish `80:8081`. |

### Tailscale Serve and Funnel

The Hub speaks directly to `tailscaled`'s LocalAPI over `/var/run/tailscale/tailscaled.sock` (zero CLI subprocesses, zero new crates). Admins can inspect status and toggle **Off / Tailnet only (Serve) / Public HTTPS (Funnel)** live in **Settings -> Tailscale**, or configure startup defaults via `.env` (see `rust/deploy/docker-compose.tailscale.yml`):

| Setting | Default | What it is for |
| --- | --- | --- |
| `LABTETHER_TLS_MODE=tailscale` | unset | Pulls and auto-renews the node's `.ts.net` certificate from `tailscaled` into the Hub's PQ TLS 1.3 hot-reloading resolver, enabling end-to-end PQ TLS passthrough (`TCPForward`) over Serve and Funnel. |
| `LABTETHER_TAILSCALE_SOCKET` | `/var/run/tailscale/tailscaled.sock` | LocalAPI Unix socket path mounted into the Hub. |
| `LABTETHER_TAILSCALE_SERVE` | unset | Optional startup exposure: `off`, `serve` (private tailnet only), or `funnel` (public HTTPS). |
| `LABTETHER_TAILSCALE_PORT` | `443` | External HTTPS port (`443`, `8443`, or `10000`). |

To use your own certificate, copy `hub.crt`, `hub.key` and `ca.crt` into the `hub-certs` volume, readable by user `65532`, and add this to `.env`:

```bash
LABTETHER_TLS_CERT=/etc/labtether/certs/hub.crt
LABTETHER_TLS_KEY=/etc/labtether/certs/hub.key
LABTETHER_HEALTHCHECK_CA=/etc/labtether/certs/ca.crt
```

`LABTETHER_HEALTHCHECK_CA` is the CA that the Hub gives to agents and apps. Leave it out for a certificate from a public authority. The certificate needs only the names that browsers and agents use. Restart the Hub after you renew it: until then it uses the old one, and Docker calls it unhealthy.

The Hub serves its CA at `/api/v1/ca.crt` and prints the SHA-256 fingerprint in its log at each start.

When `LABTETHER_EXTERNAL_URL` names another host, the Hub makes its server certificate again at the next start, with the same CA and key. It never replaces a `server.crt` in the `certs` folder that another CA signed. If that one does not name the host, the Hub says so in its log.

### Updating from v3.0.0-alpha.1

- The published port was 8080 and is now 8443. If your `.env` has no `LABTETHER_PORT`, add `LABTETHER_PORT=8080` to keep the old one. Agents and apps that use the old address need this.
- The compose file now uses the published image instead of building it. `LABTETHER_HUB_IMAGE` selects another one.
- Your own certificates in `hub-certs` keep working with the same `.env`.
- Without `LABTETHER_TLS_CERT` the Hub used plain HTTP and now makes its own certificates. Behind a proxy that handles HTTPS, set `LABTETHER_TLS_MODE=disabled` and `LABTETHER_EXTERNAL_URL` to the `https://` address of the proxy.
- With `LABTETHER_TLS_MODE=auto` the Hub makes its server certificate once more, because Python 3.13 and newer, and so Home Assistant, refuse the old one. The CA, its fingerprint and the server's key stay the same.
- Schedules, actions and update plans that name a device now hold its ID. A name that matches no device, or several, gets the ending `(unknown device)` and receives no commands. Make those again with the device you want.
- `LABTETHER_ADMIN_PASSWORD` creates an account only when the Hub has none. It never changes an existing password.

### Without Docker

```bash
export LABTETHER_LISTEN_ADDR="0.0.0.0:8443"
export LABTETHER_EXTERNAL_URL="https://192.0.2.10:8443"
export LABTETHER_TLS_MODE="auto"
export LABTETHER_DATA_DIR="/var/lib/labtether"
# Optional: omit DATABASE_URL for built-in SQLite at $LABTETHER_DATA_DIR/hub.db
# export DATABASE_URL="postgres://labtether:replace-with-password@192.0.2.10:5432/labtether"
export LABTETHER_API_TOKEN="replace-with-api-token"
export LABTETHER_AGENT_TOKEN="replace-with-agent-token"

/usr/local/bin/labtether-hub-rs
```

`docker-compose.v3.yml` probes `/healthz` with `/usr/local/bin/labtether-hub-rs healthcheck`, which negotiates strict post-quantum TLS 1.3 (`X25519MLKEM768`) directly without shipping `curl` in the container image.

### Demo mode

Set `LABTETHER_DEMO_MODE=true` to run a read-only demo Hub with sample devices, charts, containers, alerts, and incidents in memory. It does not write to a database or run external collectors.

| Setting | Default | What it does |
| --- | --- | --- |
| `LABTETHER_DEMO_MODE` | `false` | Starts the Hub in read-only demo mode. Browser visitors are signed in as the `demo` viewer; all writes, Terminal, Files, and Remote View return `403`. |
| `LABTETHER_DEMO_PASSWORD` | `demo-viewer` | Password for explicit `POST /api/v2/auth/login` sign-in as `demo` (at least 8 characters). |

`/healthz` and `/api/v1/discover` include `"demo_mode": true` when demo mode is enabled.

## Notifications

An admin or operator adds channels in the desktop app under Settings: email (SMTP), ntfy, Gotify, Slack and iPhone. Test sends a message with the settings in the form before they are saved. Each channel gets all alerts of all devices until it is limited to warnings, critical alerts, or some devices and groups.

- The Hub waits 20 seconds for more alerts, at most a minute, and joins them into one message.
- An alert that is acknowledged, silenced or in maintenance sends nothing. The end is sent only when the start was.
- A channel sends at most 10 messages in 10 minutes. The rest waits and is joined.
- After 3 alerts from one device in an hour, the channel says so once. It sends nothing more about the device until that stays the same for 15 minutes.
- When a server does not answer, the Hub tries again after 30 seconds and then less and less often, for 24 hours. After a refused password it tries again after 15 minutes, or when the channel is changed or tested. This continues after a restart of the Hub.
- After a start, the Hub waits a minute for its devices before it sends.
- If the Hub is killed between sending a message and saving that it did, the message can arrive twice.

| Setting | What it is for |
| --- | --- |
| `TZ` | The time zone of the times in messages, such as `Europe/Berlin`. |
| `LABTETHER_EXTERNAL_URL` | The link in the messages. |
| `LABTETHER_PUSH_RELAY_URL` | The relay for iPhones, `https://push.labtether.com` by default. `off` sends nothing to iPhones. |

Mail needs STARTTLS or TLS when the server asks for a password. For a server with a private CA, choose Own CA and enter its certificate.

## Agent

`install-agent.sh` and `install-agent.ps1` download a release, check it against `SHA256SUMS`, trust the Hub's CA by its fingerprint and start the agent. On Linux, pass `--with-remote-view` to also install `labtether-screen-helper` for Remote View; on macOS and Windows it is installed by default (`--no-remote-view` or `-NoRemoteView` skips it). Run the installer with `--help` (`Get-Help` on Windows) for all options.

The agent reads `/etc/labtether/agent.env` (`C:\ProgramData\LabTether\agent.env` on Windows). The process environment wins over the file.

| Setting | What it is for |
| --- | --- |
| `LABTETHER_HUB_URL` | The Hub's address |
| `LABTETHER_AGENT_TOKEN_FILE` | File with the token (`LABTETHER_AGENT_TOKEN` holds the token itself) |
| `LABTETHER_TLS_CA_FILE` | The Hub's CA certificate |
| `LABTETHER_LOG_STREAM_ENABLED` | `false` keeps the system log on the device; see [Device logs](device-logs.md) |
| `LABTETHER_UPDATES` | `on` (default), `manual` or `off`; see [Updates](#updates) |
| `LABTETHER_SHELL_COMMAND_ALLOWLIST_PREFIXES`, `LABTETHER_EXEC_ALLOWED_BINARIES` | What actions and schedules may run; see [Commands on devices](commands-on-devices.md) |

A device joins with an enrollment token, made for one device, or with the Hub's `LABTETHER_AGENT_TOKEN`. After an enrollment token the Hub gives the device its own credential. The agent saves it as `/var/lib/labtether/device-credential.json` (`C:\ProgramData\LabTether\device-credential.json` on Windows), connects with it and then deletes the token file. Keep that file: without it the device needs a new token. When the Hub says the device is already connected, revoke its access there first, then run the installer again.

`labtether-agent-rs settings wizard` asks for all three settings. `labtether-agent-rs status` says whether the device is connected and exits with 0 when it is.

In a container, with a volume for the device's credential:

```bash
docker run -d --name labtether-agent --hostname nas01 \
  -v ./ca.crt:/etc/labtether/ca.crt:ro \
  -v labtether-agent:/var/lib/labtether \
  -e LABTETHER_HUB_URL=https://192.0.2.10:8443 \
  -e LABTETHER_AGENT_TOKEN=replace-with-agent-token \
  -e LABTETHER_TLS_CA_FILE=/etc/labtether/ca.crt \
  labtether-agent-rs:local
```

### Updates

An agent updates to the version of its Hub. The Hub does it by itself, or a person selects **Update** on the Devices page or in Settings. Automatic updates are turned off for all devices in Settings, and for one device in its `agent.env`:

| `LABTETHER_UPDATES` | What happens |
| --- | --- |
| `on` | Updates by hand and automatically |
| `manual` | Only updates that a person starts |
| `off` | No updates |

The device's own setting wins over the Hub. Restart the agent after a change.

On the device itself, `sudo labtether-agent-rs update` does the same. With `--allow-older` it also goes back to an older version. The Hub can never do that.

The agent accepts only programs that [LabTether signed](../../docs/agent-release-signing.md). It downloads them from its Hub, so a device needs no internet access. It keeps the earlier program until the new one is connected to the Hub. When that takes longer than 120 seconds (`LABTETHER_UPDATE_WAIT_SECS`), or the new program stops three times, the earlier program comes back and the Hub shows why. That also works when the service or the computer stops in the middle of an update.

On a device with Remote View the update also replaces `labtether-screen-helper`, and both programs go back together. The helper starts again within seconds, or when an open screen closes. A device without Remote View does not get the helper.

On Windows the service `LabTetherAgent` starts from `.labtether-update\previous.exe` in the program's folder while an update is open.

Before the agent restarts, it lets the device finish its work:

- It never cuts off a command, a package update, a Compose run or a file on its way. After 30 minutes without a pause (`LABTETHER_UPDATE_BUSY_SECS`) there is no update, and the agent stays as it is. The Hub goes on with the other devices, and tries this one again after an hour when automatic updates are on.
- It waits up to 5 minutes for open terminals and Remote View, then closes them. The result names how many.
- The Hub shows what an update waits for.

`sudo labtether-agent-rs update` does not wait.

The Hub updates one device first and then the others in steps. It stops when a device fails. **Stop** under **Settings** leaves the devices alone that the update has not reached; **Update** goes on with them later. Automatic updates stay stopped until an update works that a person started.

Updated another way:

- Agents in a container: pull the new image.
- Agents from a package manager: update the package.
- Agents that an earlier version of the installer set up: run the installer once.

The Hub asks GitHub for the release with its own version when it starts, and then each hour until it finds it. Automatic updates begin two minutes later. `LABTETHER_AGENT_RELEASE_URL` names another folder with the same files, for a Hub without internet access. The Hub itself is not updated this way. Settings shows its version.

## CLI v3

Save the address, the CA and an API key once. Every command uses them, `v3` too:

```bash
labtether-cli-rs config set-host https://192.0.2.10:8443
labtether-cli-rs config set-ca ca.crt
labtether-cli-rs config set-key

labtether-cli-rs v3 health
labtether-cli-rs v3 nodes --json
labtether-cli-rs v3 alerts
labtether-cli-rs v3 ack-alert nas01
labtether-cli-rs v3 logs --asset nas01 --limit 50
labtether-cli-rs v3 audit --limit 50
```

`labtether-cli-rs v3 --help` lists the other commands. A LabTether 3 Hub answers the `v3` commands; the others need a LabTether 2 Hub or say "This hub does not support this command."

Flags win over environment variables, and these win over the saved settings:

| Saved with | Variable | Flag |
| --- | --- | --- |
| `config set-host` | `LABTETHER_HOST` | `--host` (or `--hub-url`) |
| `config set-key` | `LABTETHER_API_KEY` (or `LABTETHER_API_TOKEN`) | `--api-key-file` |
| `config set-ca` | `LABTETHER_TLS_CA_FILE` | `--tls-ca-file` (or `--ca-cert`) |

`v3 --token` still works but is deprecated: a key on the command line stays in the shell history.

The `v3` commands require a post-quantum key exchange. `--no-strict-pq` or `LABTETHER_TLS_STRICT_PQ=false` turns that off. Plain HTTP works only to the same machine.

Exit codes, for every command:

| Code | Meaning |
| --- | --- |
| 0 | It worked |
| 1 | It failed, or the command line is wrong |
| 2 | The Hub rejected the API key, or the key does not allow this |
| 3 | Not found, or this Hub does not support the command |
| 4 | A setting is missing or wrong: address, key, CA file |

Up to v3.0.0-alpha.1 the `v3` commands used 2 for a wrong setting and 3 for a rejected key.

## GPUI Desktop

`labtether-desktop` defaults `LABTETHER_TLS_STRICT_PQ` to `true` when unset. Pass `LABTETHER_TLS_STRICT_PQ=false` only when connecting to a non-PQ legacy server.

```bash
export LABTETHER_HUB_URL="https://hub.example.test:8443"
export LABTETHER_API_TOKEN="replace-with-api-token"
export LABTETHER_CA_CERT="/etc/labtether/certs/ca.pem"
export LABTETHER_TLS_STRICT_PQ="true"

cargo run --release -p labtether-desktop
```

Pages included: Dashboard, Devices, Topology, Services, Containers, Terminal, Files, Remote View, Logs, Alerts, Actions, Webhooks, Schedules, Groups, Health, Users, Security, Audit Log, Settings.

### IPMI 2.0 SOL and Hardware Serial Consoles

Admins can add out-of-band consoles under **Settings -> Consoles** and open them from **Terminal**:

- **IPMI 2.0 Serial over LAN (SOL):** Pure-Rust RMCP+ over UDP (default port `623`) using `aws-lc-rs`. Automatically negotiates Cipher Suite 17 (`RAKP-HMAC-SHA256` / `HMAC-SHA256-128` / `AES-CBC-128`) with fallback to Cipher Suite 3 (`RAKP-HMAC-SHA1` / `HMAC-SHA1-96` / `AES-CBC-128`), or pins either suite explicitly. BMC passwords are stored AES-256-GCM encrypted in `encrypted_secrets`.
- **Agent Hardware Serial Port:** Safe pure-Rust `serial2` backend on Linux, macOS, and Windows agents for USB-to-serial adapters and motherboard COM ports (`/dev/ttyUSB*`, `/dev/ttyS*`, `/dev/ttyACM*`, `/dev/ttyAMA*`, `/dev/serial/by-id/*`, `/dev/cu.*`, `COM*`) at standard baud rates (`1200`–`921600`).
- Both console types bridge directly into the existing Terminal WebSocket broker (`/api/v2/consoles/{id}/open` -> `/api/v2/terminal/{session_id}/ws`), inherit session recording, RBAC (`terminal:write`), revocation, and audit logging, and support hardware `BREAK` (`POST /api/v2/terminal/{session_id}/break` or the **Send Break** button).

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
