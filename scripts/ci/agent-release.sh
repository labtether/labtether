#!/usr/bin/env bash
set -euo pipefail

# Helper subcommands for .github/workflows/rc-agent.yml: the signed list of agent programs that
# agents check before they update themselves. See docs/agent-release-signing.md.

KEYS_FILE="rust/crates/release-trust/trusted-keys.txt"
MANIFEST="agent-manifest.json"

fail() {
  echo "::error::$1" >&2
  exit 1
}

sha256_of() {
  sha256sum "$1" | awk '{print $1}'
}

# Agents of a release without a public key can never update themselves.
cmd_require_key() {
  grep -q '^labtether-agent-key-v1 ' "${KEYS_FILE}" \
    || fail "${KEYS_FILE} has no key. The owner runs scripts/release/new-agent-key.sh first."
}

# Copies the agent programs of this run under the names that agents and the Hub look for.
cmd_collect() {
  local out="dist/agent" mac="dist/rust-darwin-universal" win="dist/rust-windows-xwin-amd64" start
  if [[ "${SIGN}" == "true" ]]; then
    mac="dist/rust-darwin-universal-signed"
    win="dist/rust-windows-signed"
  fi
  start="${out}/labtether-agent-rs-${VERSION#v}"
  rm -rf "${out}"
  mkdir -p "${out}"
  cp dist/rust-linux-amd64/labtether-agent-rs "${start}-linux-amd64"
  cp dist/rust-linux-arm64/labtether-agent-rs "${start}-linux-arm64"
  cp "${mac}/labtether-agent-rs" "${start}-macos-universal"
  cp "${win}/labtether-agent-rs.exe" "${start}-windows-amd64.exe"
  "${KEY_TOOL}" manifest --folder "${out}" --version "${VERSION}"
  cat "${out}/${MANIFEST}"
  [[ "$(jq '.files | length' "${out}/${MANIFEST}")" == 4 ]] \
    || fail "The list does not have the four agent programs."
  {
    echo "manifest_sha256=$(sha256_of "${out}/${MANIFEST}")"
    echo "key_tool_sha256=$(sha256_of "${KEY_TOOL}")"
  } >> "${GITHUB_OUTPUT}"
}

# Runs in the job that can read the private keys. It starts one program, the key tool, whose
# checksum it knows, and gives it the keys on stdin only. The agent programs are only read.
cmd_sign() {
  local dir="${RUNNER_TEMP}/agent" tool="${RUNNER_TEMP}/key-tool/labtether-release-key"
  local first="${AGENT_RELEASE_KEY_1:-}" second="${AGENT_RELEASE_KEY_2:-}"
  export -n AGENT_RELEASE_KEY_1 AGENT_RELEASE_KEY_2
  unset AGENT_RELEASE_KEY_1 AGENT_RELEASE_KEY_2
  [[ -n "${first}${second}" ]] || fail "The environment agent-release-signing holds no key."
  [[ -f "${tool}" && ! -L "${tool}" && "$(sha256_of "${tool}")" == "${KEY_TOOL_SHA256}" ]] \
    || fail "The key tool is not the one that this run built."
  [[ "$(sha256_of "${dir}/${MANIFEST}")" == "${MANIFEST_SHA256}" ]] \
    || fail "The list of agent programs is not the one that this run made."
  chmod 0755 "${tool}"
  printf '%s\n%s\n' "${first}" "${second}" \
    | "${tool}" sign --folder "${dir}" --version "${VERSION}"
}

case "${1:-}" in
  require-key) cmd_require_key ;;
  collect) cmd_collect ;;
  sign) cmd_sign ;;
  *)
    echo "usage: $0 {require-key|collect|sign}" >&2
    exit 2
    ;;
esac
