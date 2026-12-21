#!/usr/bin/env bash
set -euo pipefail

# Updates the stable Rust toolchain only when the installed version lags crates.io/rust-lang dist.
include_components="${1:-}"
local_ver="$(rustc +stable --version | sed 's/^rustc //')"
latest_ver="$(
  curl --fail --location --silent --show-error --retry 3 \
    https://static.rust-lang.org/dist/channel-rust-stable.toml \
  | python3 -c 'import sys, tomllib; print(tomllib.load(sys.stdin.buffer)["pkg"]["rustc"]["version"])'
)"
if [[ "${local_ver}" != "${latest_ver}" ]]; then
  rustup update stable --no-self-update
  if [[ "${include_components}" == "--with-lint-components" ]]; then
    rustup component add clippy rustfmt
  fi
fi
