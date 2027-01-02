# AGENTS.md — Hub Repo

Unified LabTether v3 monorepo: Rust + GPUI workspace (`rust/` — hub server,
agents, CLI, protocol, post-quantum cryptography, connectors, desktop app,
mobile FFI, pure-Rust Cloudflare push relay Worker, and `xtask`) plus Wrangler
deployment config (`services/push-relay/`).

## Read first

Claude Code (Opus 5.6), Gemini and Codex all load this file. Do
not add a `CLAUDE.md`.

This file covers routine work in this repo. The workspace guide,
`../AGENTS.md` (from a worktree:
`$HOME/Development/LabTether/AGENTS.md`), has the full rules, lab
machines and release stages. Read it before release, signing, QA, lab or
cross-repo work. If the two disagree, the workspace guide wins; fix the stale
line here.

## How to work

- Carry the task to a checked result. Make routine, reversible choices
  yourself. Stop to ask only for a decision that is the owner's or a boundary
  below, and keep doing independent work while you wait.
- Check the branch and dirty files before editing; leave unrelated work alone.
  Reuse this checkout. Make worktrees the way the workspace guide says;
  throwaway files go in the
  task's `work/` folder or `mktemp -d`, never directly in `$HOME` or
  `$HOME/Development`. Clean up only what you created.
- Run one broad build or suite at a time and reuse existing caches.
- Reply in short, plain words: what changed, whether it worked, what is next.
- User-facing text follows "No AI slop" below.

## No AI slop (owner rule)

Applies to every word a person reads: UI, CLI output, log and error messages,
docs, README, release notes, store listings, mockups and demo data. These are
the workspace "No AI Slop" rules in `../AGENTS.md`; keep the two in sync.

- Keep normal homelab words: device, node, host, hub, agent, VM, LXC,
  container, stack, pool, dataset, snapshot, backup, restore, SSH, console,
  VNC, RDP, uptime, latency, logs, alerts, webhooks, cron. Keep page names.
- State facts LabTether knows. No guesses ("probably", "likely", "should be")
  and no advice paragraphs. Put the fix in a button or a command.
- Do not explain or restate the screen: no subtitle that repeats the list's
  counts, no "Here you can…", no "You get an email for each".
- Labels are a verb or a noun ("Start VM", "Snooze"), not a sentence. Status
  is a word plus a time: "Offline since 21:12", "Recovered at 14:05".
- Cut hype: seamless, effortless, powerful, robust, blazing fast, magic,
  supercharge, unleash, elevate, next-level, game-changer, best-in-class,
  single pane of glass, mission control, peace of mind, "at a glance".
- Cut filler: simply, just, "That's it.", "No more X", "Say goodbye to X",
  "everything you need", "takes care of the rest".
- Cut structure tells: "X, Y, Z — tagline", "Not just X. It's Y.", questions
  as headings, em dashes used as commas, stacked adjectives, lists of three
  by habit.
- Cut internal words from user text: canonical, operator, lane, bucket,
  projection, entitlements, reconciliation, mutation, orchestration,
  provenance, dogfood, "source of truth", handoff, surfaces, preflight. Show
  no job or request IDs, raw event codes, bare status codes or API routes.
- No made-up numbers, fake testimonials or lorem ipsum. Demo data uses
  made-up host names, never the owner's real machines.
- Visuals: no icon in a coloured box as decoration, no rainbow charts, no
  decorative blobs, gradient washes or emoji icons. Text meets WCAG AA 4.5:1.

Read user-facing text once against this list before you ship it.

## Notes

- `docs/README.md` lists the pages in this repo. They say how things work now.
  Change the page in the same commit as the code. When a plan is finished, move
  what is still true into a page and delete the plan.
- Open work is in `TODO.md` in the workspace folder above this repo, not here.
- What changed, why and what was checked goes into the commit message.

## Boundaries

- Run VMs, Docker stacks, simulator QA, installed-agent tests and long suites
  on the lab test machines named in the workspace guide, never on the
  development laptop. One test file, lint or one compile is fine locally.
- Machines the workspace guide marks as no-touch are out of scope: do not
  query, operate on or cite them.
- Signing material stays in its local-only folder outside every repository.
  Never list, copy, print, stage or upload any of it. Signing and notarization
  need the owner's go-ahead for each release.
- Removing repos, branches, worktrees, user files or dirty work needs an exact
  preview and the owner's approval.
- Prefer a scoped disposable token or an existing session to changing auth.
  Before any temporary auth change, set restore traps and confirm the original
  state afterwards. Never rotate the owner password when a safer route exists.
- In `zsh`, `status` is reserved; name exit codes `rc` or `exit_code`.
- Keep personal details out of files, test data and commit messages: real
  names, home folders, lab host names, home IP addresses, personal emails and
  tailnet names. Use neutral examples such as `/Users/demo`, `nas01` and
  `user@example.com`. `python3 scripts/ci/check-private-info.py` and CI block
  them; the workspace git hooks also block the exact private values.

## Rust, GPUI and cryptography

- Use the latest stable Rust (`channel = "stable"` in `rust/rust-toolchain.toml`)
  and latest non-yanked `gpui` from crates.io (`0.3.0`). Run `rustup update stable`
  before builds and checks.
- Workspace lints set `unsafe_code = "forbid"`.
- All TLS uses TLS 1.3 with hybrid `X25519MLKEM768` key exchange via `rustls` +
  `aws-lc-rs` (`prefer-post-quantum`, zero active `ring` crates). Data at rest
  uses `AES-256-GCM`.

## Checks

- Hard limit: 500 code lines per handwritten file (source, tests, scripts,
  executable CI/build/config), counted by pinned `cloc 2.10`. Run
  `python3 scripts/ci/check-line-limit.py` here. Split by responsibility; do
  not minify, number chunks or move code into data.
- Add or keep a test only when it catches a real fault or guards a user
  promise, and name that risk. Skip getter-only, duplicate and
  implementation-mirror tests. Docs-only edits need path, link, diff and
  line-limit checks, not builds.
- Before starting or rerunning remote CI, check the remaining minutes and
  spend cap and name what the run proves. Do not rerun for another green.
- Report what actually passed. A build does not prove runtime behavior, a mock
  does not prove a live result, and a backup is not a restore.
- Run these checks before pushing:
  - `just check` (runs `python3 scripts/ci/check-line-limit.py`,
    `python3 scripts/ci/check-private-info.py`,
    `python3 scripts/ci/check-debug-secrets.py` and its test, `./scripts/check-docs.sh`,
    and `cargo test --locked -p labtether-push-relay`)
  - From `rust/` (or via `just rust-check` / `just check-linux` on the Linux
    QA host): `cargo fmt --all -- --check`, `cargo xtask check-policy`,
    `cargo deny check`, `cargo clippy --locked --no-deps --all-targets -p <pkg> -- -D warnings`,
    and `cargo nextest run --locked --profile gate -p <pkg>`
  - When changing the push relay: `cargo test --locked -p labtether-push-relay`
    and `cargo clippy --locked --no-deps --target wasm32-unknown-unknown -p labtether-push-relay-worker -- -D warnings`
  - `./scripts/check-docs.sh` when changing docs
- Merge with `gh pr merge <number> --auto`. This repo uses a merge queue: when
  the pull request's checks pass it joins the queue, which tests it on the
  newest `main` with a short CI pass and merges it. Do not run
  `gh pr update-branch`; the queue does that step.
- Put related small fixes in one pull request. Each pull request costs one
  CI run plus one queue run.

## This repo

- `Justfile` / `VERSION` — developer task runner (`check`, `rust-check`, `check-linux`, `smoke-docker`, `smoke-desktop`, `build-ios-xcframework`) and repo version
- `rust/crates/protocol`, `rust/crates/pq-crypto` — wire types and post-quantum TLS/AEAD
- `rust/crates/hub-db`, `rust/crates/hub-core`, `rust/crates/hub-server` — SQLite (default, WAL mode) and PostgreSQL 19 hub backend, HTTP/WS/MCP server
- `rust/crates/agent/*` — cross-platform host agent (Linux, macOS, Windows)
- `rust/crates/cli/*`, `rust/crates/client-core`, `rust/crates/mobile-ffi`, `rust/crates/push-relay` — CLI, shared PQ HTTP client, UniFFI iOS core, pure-Rust APNs push relay core
- `rust/crates/connectors/*` — Proxmox, Docker, storage, and integration connectors
- `rust/crates/ui-state`, `rust/crates/ui-kit`, `rust/crates/ui-desktop` — GPUI desktop UI (all 19 pages)
- `rust/apps/*` — `labtether-hub-rs`, `labtether-agent-rs`, `labtether-agent-app` (its app; packages in `packaging/`), `labtether-cli-rs`, `labtether-desktop`, `labtether-web` (GPUI browser WASM), and `labtether-push-relay-worker` (Cloudflare Workers WASM push relay)
- Code in `client-core`, `ui-state`, `ui-kit` and `ui-desktop` also runs in a browser: no threads, files, sockets or clocks of `std` or `tokio`. In `ui-desktop` take `spawn`, `sleep` and `timeout` from `crate::tasks`; what only one side has goes behind `cfg(target_family = "wasm")`
- `rust/deploy/` — hardened Dockerfiles, `docker-compose.v3.yml` (`docker-compose.build.yml` builds its image from source), and agent installers; the setup guide is `rust/docs/set-up-labtether.md`
- `rust/xtask/` — workspace verification, affected-crate selector, cutover audit, iOS XCFramework builder
- `services/push-relay/` — Wrangler config and docs for deploying the pure-Rust WASM push relay Worker

## Sibling repos

Active sibling repos under `../`: `ios/` (`labtether-ios`),
`labtether-homeassistant/`, and `website/` (`labtether-website`). Former
standalone Go/Swift/C# repos (`protocol`, `labtether-agent`, `labtether-cli`,
`mac-agent`, `win-agent`, `labtether-linux`) are archived and replaced by `rust/`.
