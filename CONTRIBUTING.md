# Contributing

Contributions to LabTether are welcome. This guide covers reporting bugs,
proposing changes, and running checks in the Rust + GPUI monorepo.

## Reporting Bugs

1. Check [KNOWN_ISSUES.md](KNOWN_ISSUES.md) first.
2. Follow the diagnostic checklist in [SUPPORT.md](SUPPORT.md).
3. Open a GitHub Issue with version, platform, reproduction steps, and redacted logs.

For undisclosed security vulnerabilities, use the private reporting channel in
[SECURITY.md](SECURITY.md).

## Suggesting Features

Use GitHub Discussions for feature ideas and design questions, or open an issue
labeled as a feature request.

## Development Setup

### Prerequisites

| Tool | Requirement |
|---|---|
| Rust | Latest stable (`rustup update stable`; tracked by `rust/rust-toolchain.toml`) |
| Docker + Compose | Recent stable (for PostgreSQL 19 and v3 Hub container builds) |
| Node.js | 26.x (only for markdown lint and `wrangler deploy` of the Rust WASM push relay) |
| Python | 3.11+ (for `scripts/ci/check-line-limit.py` and `check-private-info.py`) |
| macOS MetalToolchain | Required on macOS to compile GPUI shaders (`xcodebuild -downloadComponent MetalToolchain`) |

On Linux, install GPUI desktop build dependencies (`pkg-config`,
`libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libwayland-dev`, `libxcb1-dev`,
`libfontconfig1-dev`, `libvulkan-dev`, and `mold`).

## Running Checks

Run the local check loop with `just` (or `make`):

```bash
just check
```

Common targets in [Justfile](Justfile) and [Makefile](Makefile):

```bash
just version              # print hub/VERSION
just check                # line-limit, private-info, docs, push-relay, and Rust policy checks
just rust-check           # fmt, clippy, cargo deny, xtask check-policy, and cargo nextest (headless)
just check-linux          # run full Linux Rust + PG suite on the Linux QA host
just smoke-docker         # build and smoke-test hardened v3 Hub Docker image
just smoke-desktop        # run GPUI desktop crate checks and tests
just build-ios-xcframework # build LabTetherCore.xcframework for iOS
```

Equivalent `make` targets (`make fmt`, `make lint`, `make test`, `make audit`,
`make push-relay-test`, `make check-docs`, `make check-line-limit`) remain
available.

## Code Style And Invariants

- Format all Rust code with `cargo fmt`.
- Keep `unsafe_code = "forbid"` across the Rust workspace.
- Keep TLS on `rustls` + `aws-lc-rs` with hybrid `X25519MLKEM768` (no `ring`).
- Keep handwritten code files at or under 500 code lines (`cloc 2.10`).
- Keep personal names, home folders, lab host names, private IPs, and personal
  emails out of code, tests, docs, and commits.

## Pull Request Process

1. Create a branch from `main`.
2. Make focused changes and add tests only for concrete bugs or user promises.
3. Run the checks for the crates and docs you changed.
4. Open a pull request describing what changed and how you tested it.
5. Wait for CI and the merge queue to pass.

## License

By contributing, you agree that your contributions are licensed under the
[Apache License 2.0](LICENSE).
