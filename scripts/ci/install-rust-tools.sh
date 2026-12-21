#!/usr/bin/env bash
set -euo pipefail

# Installs pinned, SHA256-verified Linux x86_64 prebuilt cargo-nextest (and optionally cargo-deny).
NEXTEST_VER="0.9.140"
NEXTEST_SHA="4ee9aaa0d0171a985a5d0eb735b87355894c1c455972e9674fb9fdbd1387c9a3"
NEXTEST_URL="https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-${NEXTEST_VER}/cargo-nextest-${NEXTEST_VER}-x86_64-unknown-linux-gnu.tar.gz"

DENY_VER="0.20.2"
DENY_SHA="9f12ed4c49936e09b48bf862b595cde2fe64fcbd9d74dfacac6131ca824c8d5f"
DENY_URL="https://github.com/EmbarkStudios/cargo-deny/releases/download/${DENY_VER}/cargo-deny-${DENY_VER}-x86_64-unknown-linux-musl.tar.gz"

cache_dir="${HOME}/.cache/labtether/rust-tools"
bin_dir="${RUNNER_TEMP:-/tmp}/rust-tools-bin"
mkdir -p "${cache_dir}" "${bin_dir}"

fetch_archive() {
  local archive="$1" sha="$2" url="$3"
  if [[ ! -f "${archive}" ]] || ! echo "${sha}  ${archive}" | sha256sum --check --quiet; then
    curl --fail --location --silent --show-error --retry 3 "${url}" --output "${archive}"
    echo "${sha}  ${archive}" | sha256sum --check --quiet
  fi
}

for tool in "$@"; do
  case "${tool}" in
    nextest)
      if ! command -v cargo-nextest >/dev/null 2>&1; then
        arc="${cache_dir}/cargo-nextest-${NEXTEST_VER}.tar.gz"
        fetch_archive "${arc}" "${NEXTEST_SHA}" "${NEXTEST_URL}"
        tar -xzf "${arc}" -C "${bin_dir}" cargo-nextest
      fi
      ;;
    deny)
      if ! command -v cargo-deny >/dev/null 2>&1; then
        arc="${cache_dir}/cargo-deny-${DENY_VER}.tar.gz"
        fetch_archive "${arc}" "${DENY_SHA}" "${DENY_URL}"
        tar -xzf "${arc}" --strip-components=1 -C "${bin_dir}" "cargo-deny-${DENY_VER}-x86_64-unknown-linux-musl/cargo-deny"
      fi
      ;;
    *)
      echo "unknown tool: ${tool}" >&2
      exit 2
      ;;
  esac
done

if [[ -n "${GITHUB_PATH:-}" ]]; then
  echo "${bin_dir}" >> "${GITHUB_PATH}"
fi
