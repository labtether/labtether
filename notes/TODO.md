# TODO

Open v3 Rust + GPUI work and release prerequisites. Legacy Go/Next.js backlog
items were retired with the v3 cutover.

## Release prerequisites

- [ ] Resume release signing once the signing pause lifts, then run
  signed/notarized macOS, Windows, iOS, and container smoke checks against
  exact release candidates.
- [ ] Run physical-device iOS checks against a live v3 PQ HTTPS Hub
  (enrollment, terminal, remote view, push relay notifications, Live Activities).

## v3 Hub and Agent follow-ups

- [ ] Verify Hub-initiated agent self-update flow in v3: Hub reads target
  architecture from asset metadata and the Rust agent honors
  `LABTETHER_AUTO_UPDATE=false` for automatic update jobs while keeping
  explicit operator-triggered updates working.
- [ ] Complete zero-config Wayland PipeWire/portal capture and monitor
  enumeration for Linux remote view sessions.
- [ ] Expand v3 connector coverage: Unraid connector (GraphQL discovery,
  array/SMART/Docker/VM telemetry and actions).
- [ ] Add IPMI Serial Over LAN (SOL) and serial console protocol support.
- [ ] Evaluate ACME/Let's Encrypt certificate provisioning and Tailscale Funnel
  support for self-hosted v3 Hubs.
- [ ] Expand Home Assistant bi-directional automation bridge (alerts to HA
  notifications, HA state changes to LabTether actions).

## Launch and community tasks

- [ ] Redeploy demo instance on the v3 Rust Hub container stack.
- [ ] Enable GitHub Discussions (`Show & Tell`, `Q&A`, `Feature Requests`,
  `General`) and pin welcome/FAQ threads.
- [ ] Configure Discord welcome message with v3 install steps, demo link, and
  docs link.
- [ ] Capture fresh v3 GPUI desktop and iOS screenshots for docs and website.
