# Privacy Policy

Effective date: December 24, 2026

LabTether is designed first as self-hosted software. In the default deployment model,
the hub, database, agents, and connected infrastructure run under the control of the
operator who deploys them rather than under a LabTether-hosted SaaS service.

This page explains the main categories of data processed by:

- the self-hosted LabTether hub
- the native apps, including the iOS app and the desktop app and agent on macOS, Windows, and Linux

## 1. Who Controls Data In A LabTether Deployment

For a self-hosted LabTether deployment, the operator who runs the hub is generally
the primary controller of the data collected through that deployment.

That means:

- infrastructure inventory, telemetry, logs, alerts, incidents, recordings, and audit data are stored in systems chosen by that operator
- connector credentials and remote-access targets are configured by that operator
- retention, backup, and access-control decisions are made by that operator

If you are using LabTether on behalf of a team, household, or client environment,
you are responsible for making sure your deployment and policies are appropriate for
that environment.

## 2. Data The Hub Processes

Depending on which features you enable, a LabTether hub may process:

- account and access data such as usernames, roles, local-auth records, session metadata, and optional OIDC identity claims
- infrastructure inventory such as asset names, hostnames, IPs, service metadata, connector object IDs, and platform details
- operational telemetry such as metrics, health snapshots, alert state, incidents, maintenance history, and audit logs
- remote-access metadata such as terminal and desktop session state, previous-session records, and workflow activity
- connector and integration data pulled from systems you choose to connect, such as Proxmox VE, Proxmox Backup Server, TrueNAS, Docker, Portainer, and Home Assistant

Because the product is self-hosted, this data normally stays inside the infrastructure,
network, and storage footprint selected by the operator.

## 3. Data Stored Locally On iPhone And iPad

The iOS app stores a limited set of data locally on the device to support login,
offline resilience, and operator preferences.

This can include:

- the configured hub URL and session token, stored in the iOS Keychain
- cached API responses used for faster reloads and limited offline viewing
- locally queued offline actions and audit state when offline action replay is enabled
- notification preferences, quiet hours, digest settings, Live Activity preferences, and other app settings stored in local app storage
- push-registration metadata for the active device and hub association

The iOS app requires origin-only hub URLs and uses `https` for non-loopback hubs.
For private or self-signed hubs, the app shows the SHA-256 fingerprint of the
certificate's public key and asks you to trust it once. It then pins that key in the
device Keychain for the exact hub origin and refuses any other certificate. The pin is
removed when that hub is changed or forgotten.

## 4. Data Stored Locally By The Desktop App And Agent

The desktop app and the agent on macOS, Windows, and Linux store configured credentials
and tokens in platform credential storage or owner-restricted local files and keep
runtime state local to the host.

Depending on configuration, they may locally store:

- hub URL, connection profiles, and local app or agent settings
- saved credentials and tokens in the macOS Keychain, Windows Credential Manager (or
  protected local user storage), or the Linux keyring and owner-only local files
- local runtime state and short-lived files

## 5. Optional Mobile Telemetry

The iOS app includes an optional `Share Mobile Telemetry` setting that is off by
default. When you turn it on, the app sends authenticated mobile observability events to the
configured LabTether hub.

These events are intended for product reliability and operator troubleshooting and can
include:

- API latency and error outcomes
- realtime reconnect state
- app lifecycle diagnostics related to the LabTether mobile client

This telemetry is best-effort, queued, and batched. In the current implementation,
it is sent to the configured hub's `POST /telemetry/mobile/client` endpoint rather
than to a separate LabTether-operated analytics service.

You can change this setting in the iOS app under `Settings -> Behavior -> Share Mobile Telemetry`.

## 6. Push Notifications, Live Activities, And Lock-Screen Content

If you enable notifications on iOS:

- the app requests push-notification permission from Apple
- the device registers with Apple Push Notification service (APNs)
- the official app registers its APNs token with the LabTether push relay and
  forwards only the relay registration ID, together with notification-routing
  preferences, to your configured LabTether hub
- with a 2.x hub that has its own Apple key, a self-built app forwards the APNs
  device token to the hub directly instead

Those preferences can include severity threshold, quiet hours, digest timing, and
category or toggle selections needed for delivery behavior.

### LabTether push relay

Apple only accepts pushes for the official app from LabTether's key, so a
self-hosted hub sends alerts and Live Activity updates for the official app
through the LabTether push relay (`https://push.labtether.com` by default), a
small service run by LabTether on Cloudflare Workers.

- Notification text (alert titles and bodies, incident summaries shown in Live
  Activities) passes through the relay on its way to Apple. The relay does not
  store or log it.
- The relay stores the APNs token for each registration, keyed by a hash of the
  registration ID, with its kind, environment and timestamps. It does not store
  the registration ID itself. Alert registrations expire after 400 days without
  a successful push, Live Activity registrations after 24 hours.
- The relay does not know which hub, user or alert a push belongs to beyond
  what the notification text itself contains. Rate limits are kept per client
  IP address and per hashed registration ID.
- Operators can turn the relay off with `LABTETHER_PUSH_RELAY_URL=off`. A v3 hub
  then sends nothing to iPhones.

If you enable Live Activities, LabTether may show incident or remote-session status on
the lock screen or Dynamic Island. The current default is redacted detail mode rather
than full-detail exposure. Full detail is an explicit operator choice in app settings.

## 7. Device Permissions Used By The iOS App

The iOS app currently uses these platform permissions:

- Local Network / Bonjour: to discover LabTether hubs on the local network
- Notifications: to receive alert and incident push notifications
- Face ID / Touch ID or equivalent device-owner authentication: to approve remote terminal and desktop actions when that setting is enabled

Biometric matching is handled by the operating system. LabTether uses the result of
that local device-owner approval flow; it does not receive raw biometric templates.

## 8. Third Parties And External Services

Depending on how you deploy LabTether, data may also be processed by services you choose
to use alongside the product, including:

- Apple services such as APNs and iOS/macOS system frameworks
- the LabTether push relay on Cloudflare Workers, which forwards iOS
  notifications for the official app to APNs (see section 6)
- your identity provider when optional OIDC sign-in is enabled
- your connected infrastructure platforms and APIs
- your own reverse proxy, certificate, DNS, VPN, or remote-access stack

For example, if you use Tailscale, your Tailscale configuration and policies are governed
by Tailscale's terms and privacy practices rather than this document.

## 9. Retention And Deletion

Retention is primarily determined by the operator's deployment and configuration choices.
LabTether includes retention controls for several hub-side data classes, but the exact
retention behavior depends on how the deployment is configured.

On iOS sign-out, the app clears:

- the session token
- hub cookies and URL cache artifacts
- the mobile offline API response cache
- persisted offline queues and related audit state for supported mobile workflows
- push registration for the active hub/device association, including the
  relay registration, so the relay stops delivering to that device

The hub URL is retained for faster re-login unless the operator explicitly changes or
clears the saved hub configuration.

## 10. Security And Operator Responsibilities

LabTether's security posture, transport rules, and secrets-handling model are documented
in [docs/SECURITY.md](docs/SECURITY.md). Operators are responsible for:

- choosing appropriate authentication and access controls
- protecting TLS trust and certificates
- setting sane retention and backup policies
- redacting secrets before sharing logs or screenshots
- validating connected-system permissions and connector scopes

## 11. Contact

For general support, setup help, or non-security questions, see [SUPPORT.md](SUPPORT.md).

For suspected vulnerabilities, use the private reporting guidance in [SECURITY.md](SECURITY.md).

This page may be updated as the public release contract evolves. When that happens,
the effective date at the top of this file will change.
