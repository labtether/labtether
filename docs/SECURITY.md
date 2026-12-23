# LabTether security rules and reviews

The security rules that every LabTether repository must keep, the reviews that
check them and the proof a release needs. [SECURITY.md](../SECURITY.md) says how
to report a vulnerability.

## Scope

LabTether is a privileged control plane. It can connect to hosts, run commands,
move files, collect telemetry, and install or update agents. A Hub compromise
can therefore become a fleet compromise.

The review covers the active LabTether v3 repositories:

- `labtether/labtether` (Unified Rust + GPUI monorepo: hub, agents, CLI, protocol, pq-crypto, connectors, desktop app, mobile FFI, and iOS push relay Worker)
- `labtether/labtether-ios` (SwiftUI iOS app backed by `LabTetherCore.xcframework`)
- `labtether/labtether-homeassistant` (Home Assistant integration and Supervisor add-on)
- `labtether/labtether-website` (Marketing site and docs)

Archived v2 repositories (`protocol`, `labtether-agent`, `labtether-cli`,
`labtether-linux`, `labtether-mac`, `labtether-win`, `demo-repository`) are
read-only and replaced by `rust/` in `labtether/labtether`.

Production systems are not part of a source review and must not be queried or
used as test evidence.

## Security rules

These rules are release blockers:

1. Every remote request is authenticated before it reaches a privileged action.
2. Authorization is checked against the exact asset and action, not only the
   route or screen.
3. Agent identity is unique, revocable, and cannot be silently reused after
   decommissioning.
4. Hub-to-agent and browser-to-Hub traffic verifies the expected peer. Any
   insecure transport mode is explicit, narrow, visible, and off by default.
5. User-controlled addresses cannot reach forbidden local, link-local, metadata,
   or control-plane targets unless a policy explicitly allows that destination.
6. Commands use typed arguments and allowlists. User input is never joined into
   a shell command.
7. File paths stay inside their allowed roots, including after symlink and archive
   extraction.
8. Secrets are never committed, logged, returned in errors, or included in build
   artifacts. Saved secrets are encrypted in the database with `AES-256-GCM`.
   The key for them is the file `encryption.key` in the data folder of the Hub,
   and the tokens of the Hub are in `.env`. Neither file is encrypted: only
   their owner may read them. Protect the data volume and its backups.
   [The encryption key](../rust/docs/v3-cutover-guide.md#the-encryption-key).
9. Updates and installers verify version, platform, digest, and signature before
   execution.
10. Backups are restorable and access-controlled, keep saved secrets encrypted,
    and exclude forbidden assets. The backup file itself is not encrypted: keep it
    private, and keep it apart from the key.
11. Security controls fail closed. A timeout, parser panic, or unavailable policy
    service must not silently grant access.
12. Logs record who did what to which asset, but never record the secret used.

## Review program

### Trust boundaries

Run focused reviews, one boundary at a time:

1. **Enrollment and identity**: first enrollment, re-enrollment, key rotation,
   duplicate identity, revoked agent reconnects, decommission, and stale sessions.
2. **Authentication and authorization**: owner bootstrap, OIDC, cookies, API
   tokens, WebSocket upgrades, tenant/asset ownership, admin-only actions, and
   audit-log coverage.
3. **Remote execution**: terminal, saved actions, jobs, PowerShell, shell, SSH,
   cancellation, output limits, environment variables, and command allowlists.
4. **Outbound connections**: HTTP probes, web services, SSH/SFTP, SMB, FTP,
   proxies, redirects, DNS rebinding, IPv4/IPv6 private ranges, and cloud metadata.
5. **File operations**: traversal, symlinks, archive extraction, recursive delete,
   overwrite rules, permission preservation, quotas, and partial transfers.
6. **Agent transport**: TLS/WSS verification, certificate pinning or trust roots,
   replay resistance, message size limits, sequencing, reconnect behavior, and
   malformed protocol messages.
7. **Update and install paths**: manifest provenance, checksums, signatures,
   downgrade prevention, platform matching, rollback, and privileged service setup.
8. **Backup and restore**: encryption, integrity, restore authorization, retention,
   secret handling, and explicit VM 102 exclusion for any separately authorized
   production configuration work.

Each review must produce a small threat model, reproducible evidence, regression
coverage, and either a fix or a documented accepted risk. High-impact parser and
network findings should also receive a bounded hostile-peer test.

Exit gate: every boundary has an owner, tests for its security rules, and no
untracked high-risk finding.

### Secrets and repository rules

- Classify every candidate of a redacted history scan without printing its value.
- Revoke and rotate any confirmed credential before rewriting history.
- Keep only clearly fake fixtures; mark them with narrow scanner allowlist rules.
- Keep secret scanning and push protection on for every repository that supports
  them.
- Keep required CI, conversation resolution and no force pushes on protected
  default branches. The owner-approved solo workflow requires zero external
  approvals; authors may merge after checks pass. This does not create a GitHub
  self-approval or permit bypassing required checks. Private repositories whose
  plan does not support branch rules still require the same checks before merge.
- Add `CODEOWNERS` for authentication, authorization, protocol, update, release,
  and deployment paths.
- Pin third-party GitHub Actions to reviewed commit SHAs and schedule dependency
  update review.
- Enable private vulnerability reporting where supported.

Exit gate: secret protection is verified with a safe fixture where supported,
required checks block failing changes, and repository settings are recorded as
evidence. Source review remains part of engineering even without an external
approval requirement.

### Release and supply chain

- Produce an SBOM for each shipped binary, container, app, and website worker.
- Generate provenance that binds source commit, builder, dependencies, and output
  digest.
- Keep native signing secrets local and outside every repository and build context.
- Verify signatures and checksums again after upload, from the public artifact.
- Add malicious-package, wrong-platform, wrong-version, missing-asset, downgrade,
  and interrupted-release tests.
- Preserve the staged release order: publish and verify prerequisites first, then
  allow Hub release generation.
- Define an emergency revoke-and-republish procedure that does not bypass normal
  verification.

Exit gate: a release can be traced from reviewed commit to verified public bytes,
and a bad or missing prerequisite prevents Hub publication.

### Reliability and abuse

- Put explicit size, time, concurrency, and output limits on parsers, uploads,
  downloads, logs, terminal streams, WebSockets, and discovery jobs.
- Fuzz protocol decoding, archive/file parsing, URL handling, SSH/SFTP, and SMB
  adapters.
- Ensure cancellations close sockets, child processes, tasks, file handles,
  and temporary data.
- Add rate limits and backoff to login, enrollment, token creation, remote command,
  file-transfer, and notification endpoints.
- Test restart and partial-failure behavior for jobs that can change hosts.

Exit gate: hostile inputs cannot cause an unbounded allocation, process-wide
panic, stuck privileged job, or silent retry storm.

### Reviewable code

- Split by responsibility and trust boundary, not by arbitrary line count.
- Move parsing and validation into small pure functions with table tests.
- Replace repeated route checks and stringly typed permissions with shared policy
  functions and typed capabilities.
- Record dependency direction so UI, transport, policy, and persistence do not
  call through each other.
- Enforce the hard 500 code-line limit on every handwritten code file, including
  tests, scripts and executable CI/build/config code. Use pinned `cloc 2.10`;
  exclude only genuine generated or vendored code. No legacy exemptions. Run
  `python3 scripts/ci/check-line-limit.py` in each changed repository.

Exit gate: privileged changes can be reviewed without reading unrelated UI,
transport, or persistence logic.

## Proof matrix

Every security change runs the smallest relevant checks and required CI. The
following matrix lists the additional evidence needed for a release; a source
change does not authorize native signing, publication or production operations:

| Repository | Required proof |
|---|---|
| Hub (`labtether/labtether`) | `cargo fmt`, `cargo clippy -D warnings`, `cargo deny check`, `cargo xtask check-policy`, `cargo nextest` (headless + GPUI + live Postgres 19), push-relay `node --test`, CodeQL, `smoke-docker` |
| iOS (`labtether/labtether-ios`) | `LabTetherCore.xcframework` PQ TLS 1.3 handshake checks, Xcode build/test, entitlement review, archive/signature inspection |
| Home Assistant (`labtether/labtether-homeassistant`) | supported Python matrix, component/add-on tests, dependency audit, packaging validation |
| Website (`labtether/labtether-website`) | supported Node/npm install, dependency policy, test/lint/build, Cloudflare worker runtime smoke |
| All repositories | workflow lint (`actionlint`), secret scan (`gitleaks`), 500-line limit, private-info scan, protected-branch checks, artifact inventory |

## Finding records and cadence

Keep one private record per confirmed vulnerability. Include affected commit,
entry point, required actor, impact, proof, fix, regression test, owner, target
date, and release/backport status. Do not put exploit details or secrets in public
issues.

- Review new high/critical alerts immediately.
- Review dependency and secret dashboards weekly.
- Run the full cross-repository audit monthly and before a coordinated release.
- Review this document after a new remote-control feature, auth design, deployment
  model, supported platform, or security incident.

The program is complete only when the proof gates pass. A scanner count of zero
by itself is not proof that LabTether is secure.
