set shell := ["bash", "-euo", "pipefail", "-c"]

linux_host := env_var_or_default("LABTETHER_LINUX_QA_HOST", "")
linux_target_dir := "/opt/labtether-qa/cache/cargo-target/hub-rust"
linux_lock := "/opt/labtether-qa/.heavy.lock"

# Print the repository version.
version:
    @cat VERSION

# Loop 1: fast local hygiene, docs, line-limit, and push-relay checks (safe on laptop).
check:
    python3 scripts/ci/check-line-limit.py
    python3 scripts/ci/check-private-info.py
    python3 scripts/ci/check-debug-secrets.py
    python3 scripts/ci/test_debug_secrets.py
    ./scripts/check-docs.sh
    cd rust && cargo test --locked -p labtether-push-relay
    @if command -v actionlint >/dev/null 2>&1; then actionlint; fi

# Loop 2: Rust workspace format, policy, deny, clippy, and nextest (run on QA host).
rust-check:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "$(uname -s)" == "Linux" ]] && command -v mold >/dev/null 2>&1; then
      export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold"
      export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold"
    fi
    cd rust
    cargo fmt --all -- --check
    cargo xtask check-policy
    if command -v cargo-deny >/dev/null 2>&1; then cargo deny check; fi
    cargo clippy --locked --no-deps --all-targets -- -D warnings
    cargo nextest run --locked --profile gate

# Run full Linux Rust + PostgreSQL checks on the Linux QA host under LabTether's lease.
check-linux:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ -z "{{linux_host}}" ]]; then
      echo "Set LABTETHER_LINUX_QA_HOST (for example: LABTETHER_LINUX_QA_HOST=linux-qa just check-linux)" >&2
      exit 2
    fi
    stage="/opt/labtether-qa/work/hub-check-linux-$$"
    ssh "{{linux_host}}" "mkdir -p '${stage}' '{{linux_target_dir}}'"
    trap 'ssh "{{linux_host}}" "rm -rf \"${stage}\"" >/dev/null 2>&1 || true' EXIT
    rsync -az --delete \
      --exclude '.git' \
      --exclude 'agent-dist' \
      --exclude 'build' \
      --exclude 'labtether' \
      --exclude 'web' \
      --exclude 'rust/target' \
      ./ "{{linux_host}}:${stage}/"
    ssh "{{linux_host}}" "flock -w 1800 '{{linux_lock}}' bash -euo pipefail -c '
      export CARGO_TARGET_DIR=\"{{linux_target_dir}}\"
      export CARGO_BUILD_JOBS=\"\${CARGO_BUILD_JOBS:-4}\"
      if command -v mold >/dev/null 2>&1; then
        export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS=\"-C link-arg=-fuse-ld=mold\"
        export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS=\"-C link-arg=-fuse-ld=mold\"
      fi
      cd \"${stage}/rust\"
      cargo fmt --all -- --check
      cargo xtask check-policy
      if command -v cargo-deny >/dev/null 2>&1; then cargo deny check; fi
      cargo clippy --locked --workspace --all-targets -- -D warnings
      cargo nextest run --locked --profile gate
    '"

# Build and smoke-test the hardened v3 Hub Docker image.
smoke-docker image="labtether-hub-rs:smoke":
    DOCKER_BUILDKIT=1 docker build -f rust/deploy/Dockerfile.hub -t "{{image}}" rust
    cd rust && cargo xtask smoke-docker --image "{{image}}"

# Lint and test GPUI desktop crates (requires display headers on Linux or native macOS/Windows).
smoke-desktop:
    cd rust && cargo xtask check-latest-gpui
    cd rust && cargo clippy --locked --no-deps --all-targets -p labtether-ui-desktop -p labtether-desktop -p labtether-agent-app -- -D warnings
    cd rust && cargo nextest run --locked --profile gate -p labtether-ui-desktop -p labtether-desktop -p labtether-agent-app

# Build LabTetherCore.xcframework and Swift bindings for iOS.
build-ios-xcframework *args:
    cd rust && cargo xtask build-ios-xcframework {{args}}
