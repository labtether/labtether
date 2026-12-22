#!/usr/bin/env bash
# Installs the LabTether agent on Linux (systemd) or macOS and connects it to a Hub.
set -euo pipefail

DEFAULT_VERSION="v3.0.0-alpha.1"
RELEASE_BASE="https://github.com/labtether/labtether/releases/download"
CONFIG_DIR="/etc/labtether"
STATE_DIR="/var/lib/labtether"
LOG_DIR="/var/log/labtether"
INSTALL_DIR="/usr/local/bin"
UNIT_NAME="labtether-agent-rs.service"
SYSTEMD_UNIT="/etc/systemd/system/${UNIT_NAME}"
LAUNCHD_LABEL="com.labtether.agent"
LAUNCHD_PLIST="/Library/LaunchDaemons/${LAUNCHD_LABEL}.plist"
TOKEN_DEST="${CONFIG_DIR}/agent-token"
CA_DEST="${CONFIG_DIR}/ca.crt"
ENV_FILE="${CONFIG_DIR}/agent.env"
STATUS_FILE="${STATE_DIR}/agent-status.json"
WAIT_SECONDS=30
VERSION="${DEFAULT_VERSION}" HUB_URL="" TOKEN="${LABTETHER_AGENT_TOKEN:-}" TOKEN_FILE=""
CA_CERT="" CA_FINGERPRINT="" DOWNLOAD_URL="" DRY_RUN=0 UNINSTALL=0 TMP_DIR=""

usage() {
  cat <<EOF
Usage: install-agent.sh --hub-url <url> [options]
       install-agent.sh --uninstall

  --hub-url <url>          Hub address, like https://192.0.2.10:8443
  --token <token>          Token for this device. Without it you are asked for one
  --token-file <path>      Read the token from a file
  --ca-fingerprint <hex>   SHA-256 of the Hub's CA, from the Hub's log. The CA is
                           downloaded from the Hub and checked against it
  --ca-cert <path>         Use this CA certificate file instead
  --version <version>      Release to install (default: ${DEFAULT_VERSION})
  --download-url <url>     Folder with the release files (default: GitHub)
  --install-dir <dir>      Where the program goes (default: /usr/local/bin)
  --dry-run                Show what would be done, change nothing
  --uninstall              Remove the program and its service, keep the settings
  -h, --help               Show this help

Without --ca-fingerprint or --ca-cert the Hub's certificate must be trusted by
this device already. To update, run the script again with --hub-url.
EOF
}

die() { printf '%s\n' "$*" >&2; exit 1; }
cleanup() { if [ -n "${TMP_DIR}" ]; then rm -rf "${TMP_DIR}"; fi; }
trap cleanup EXIT
trap 'exit 130' INT TERM
require_val() { [ $# -ge 2 ] && [ -n "$2" ] || die "Missing value for $1."; }
has_space() { [[ "$1" =~ [[:space:][:cntrl:]] ]]; }

check_url() {
  has_space "$2" && die "$1 must not contain spaces."
  case "$2" in
    *@*) die "$1 must not contain a user name or password." ;;
    https://[!/]*|http://127.0.0.1:[0-9]*|http://localhost:[0-9]*) ;;
    *) die "$1 must start with https://, like https://192.0.2.10:8443." ;;
  esac
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print tolower($1)}'
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | awk '{print tolower($1)}'
  else die "sha256sum or shasum is needed to check the download."; fi
}

download() {
  curl -fsSL --proto '=https,http' --proto-redir '=https' --retry 3 -o "$2" "$1" \
    || die "Could not download $1"
}

verify_checksum() {
  expected="$(awk -v name="$3" '
    NF == 2 { f = $2; sub(/\r$/, "", f); sub(/^\*/, "", f); if (f == name) { n++; hash = tolower($1) } }
    END { print (n == 1) ? hash : "none" }' "$1")"
  [[ "${expected}" =~ ^[0-9a-f]{64}$ ]] || die "SHA256SUMS has no single entry for $3. Nothing was installed."
  [ "$(sha256_of "$2")" = "${expected}" ] || die "The checksum of $3 does not match. Nothing was installed."
}

write_systemd_unit() {
  cat > "$1" <<EOF
[Unit]
Description=LabTether Agent
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=root
Group=root
StateDirectory=labtether
StateDirectoryMode=0700
ConfigurationDirectory=labtether
ConfigurationDirectoryMode=0700
EnvironmentFile=-${ENV_FILE}
ExecStart=${BIN_DEST}
Restart=always
RestartSec=5s
LimitNOFILE=65536
NoNewPrivileges=true
# Package updates write to system folders.
ProtectSystem=off
PrivateTmp=true

[Install]
WantedBy=multi-user.target
EOF
}

write_launchd_plist() {
  cat > "$1" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "https://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>${LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key><array><string>${BIN_DEST}</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>${LOG_DIR}/agent.out.log</string>
  <key>StandardErrorPath</key><string>${LOG_DIR}/agent.err.log</string>
</dict>
</plist>
EOF
}

# Keeps other settings in agent.env and replaces the ones this script sets.
write_env_file() {
  managed='LABTETHER_(HUB_URL|WS_URL|API_BASE_URL|AGENT_TOKEN|AGENT_TOKEN_FILE|ENROLLMENT_TOKEN_FILE|CA_CERT)'
  if [ -f "${CA_NEW}" ]; then managed="${managed%)}|TLS_CA_FILE)"; fi
  if [ -f "${ENV_FILE}" ]; then grep -Ev "^[[:space:]]*${managed}[[:space:]]*=" "${ENV_FILE}" > "$1" || true; fi
  {
    printf 'LABTETHER_HUB_URL=%s\nLABTETHER_AGENT_TOKEN_FILE=%s\n' "${HUB_URL}" "${TOKEN_DEST}"
    if [ -f "${CA_NEW}" ]; then printf 'LABTETHER_TLS_CA_FILE=%s\n' "${CA_DEST}"; fi
  } >> "$1"
}

stop_service() {
  if [ "${OS}" = "linux" ]; then
    systemctl disable --now "${UNIT_NAME}" >/dev/null 2>&1 || true
  else
    launchctl bootout "system/${LAUNCHD_LABEL}" >/dev/null 2>&1 || true
  fi
}

while [ $# -gt 0 ]; do
  case "$1" in
    --hub-url) require_val "$@"; HUB_URL="${2%/}"; shift 2 ;;
    --token) require_val "$@"; TOKEN="$2"; shift 2 ;;
    --token-file|--enroll-token-file) require_val "$@"; TOKEN_FILE="$2"; shift 2 ;;
    --ca-fingerprint) require_val "$@"; CA_FINGERPRINT="$2"; shift 2 ;;
    --ca-cert) require_val "$@"; CA_CERT="$2"; shift 2 ;;
    --version) require_val "$@"; VERSION="v${2#v}"; shift 2 ;;
    --download-url) require_val "$@"; DOWNLOAD_URL="${2%/}"; shift 2 ;;
    --install-dir) require_val "$@"; INSTALL_DIR="$2"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    --uninstall) UNINSTALL=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "Unknown option: $1. Run with --help to see the options." ;;
  esac
done

case "$(uname -s)" in Linux) OS="linux" ;; Darwin) OS="darwin" ;; *) die "This script supports Linux and macOS, not $(uname -s)." ;; esac
case "$(uname -m)" in x86_64|amd64) ARCH="amd64" ;; aarch64|arm64) ARCH="arm64" ;; *) die "There is no agent for $(uname -m)." ;; esac
if [ "${OS}" = "darwin" ]; then ARCH="universal"; fi
case "${INSTALL_DIR}" in /*) ;; *) die "--install-dir must be a full path." ;; esac
case "${INSTALL_DIR}" in *[!A-Za-z0-9/._-]*|*/../*|*/..) die "--install-dir may only use letters, digits and / . _ -" ;; esac
BIN_DEST="${INSTALL_DIR%/}/labtether-agent-rs"

if [ "${UNINSTALL}" -eq 1 ]; then
  if [ "${DRY_RUN}" -eq 1 ]; then
    printf 'Would remove %s and its service, and keep %s and %s.\n' "${BIN_DEST}" "${CONFIG_DIR}" "${STATE_DIR}"
    exit 0
  fi
  [ "$(id -u)" -eq 0 ] || die "Run this script with sudo."
  stop_service
  rm -f "${SYSTEMD_UNIT}" "${LAUNCHD_PLIST}" "${BIN_DEST}" "${STATUS_FILE}"
  if [ "${OS}" = "linux" ] && command -v systemctl >/dev/null 2>&1; then systemctl daemon-reload || true; fi
  printf 'The agent is removed. Its settings are still in %s and %s.\n' "${CONFIG_DIR}" "${STATE_DIR}"
  exit 0
fi

[[ "${VERSION}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || die "--version must look like ${DEFAULT_VERSION}."
[ -n "${HUB_URL}" ] || die "Give the Hub's address with --hub-url, like https://192.0.2.10:8443."
check_url "--hub-url" "${HUB_URL}"
DOWNLOAD_URL="${DOWNLOAD_URL:-${RELEASE_BASE}/${VERSION}}"
check_url "--download-url" "${DOWNLOAD_URL}"
ARCHIVE="rust-${OS}-${ARCH}-${VERSION}.tar.gz"
if [ -n "${CA_CERT}" ] && [ -n "${CA_FINGERPRINT}" ]; then die "Use --ca-cert or --ca-fingerprint, not both."; fi
if [ -n "${CA_CERT}" ]; then grep -q -- '-----BEGIN CERTIFICATE-----' "${CA_CERT}" || die "${CA_CERT} is not a PEM certificate."; fi

if [ "${DRY_RUN}" -eq 1 ]; then
  printf 'Would download %s/%s, install it as %s and connect it to %s.\n' "${DOWNLOAD_URL}" "${ARCHIVE}" "${BIN_DEST}" "${HUB_URL}"
  exit 0
fi

[ "$(id -u)" -eq 0 ] || die "Run this script with sudo."
for tool in curl tar; do command -v "${tool}" >/dev/null 2>&1 || die "This script needs ${tool}."; done
if [ "${OS}" = "linux" ]; then
  command -v systemctl >/dev/null 2>&1 || die "This script needs systemd. Run the agent in a container instead."
  if systemctl is-active --quiet labtether-agent.service; then
    die "The LabTether 2 agent is running here. Turn it off first: systemctl disable --now labtether-agent"
  fi
fi

if [ -n "${TOKEN_FILE}" ]; then
  [ -r "${TOKEN_FILE}" ] || die "Cannot read ${TOKEN_FILE}."
  TOKEN="$(tr -d '[:space:]' < "${TOKEN_FILE}")"
  [ -n "${TOKEN}" ] || die "${TOKEN_FILE} is empty."
fi
if [ -z "${TOKEN}" ] && [ ! -s "${TOKEN_DEST}" ]; then
  if ! { : < /dev/tty; } 2>/dev/null; then die "Give a token with --token or --token-file."; fi
  printf 'Token for this device: ' > /dev/tty
  IFS= read -r -s TOKEN < /dev/tty || true
  printf '\n' > /dev/tty
  [ -n "${TOKEN}" ] || die "A token is needed. Nothing was installed."
fi
if [ -n "${TOKEN}" ] && has_space "${TOKEN}"; then die "The token must not contain spaces."; fi

umask 077
TMP_DIR="$(mktemp -d)"
CA_NEW="${TMP_DIR}/ca.crt"
download "${DOWNLOAD_URL}/SHA256SUMS" "${TMP_DIR}/SHA256SUMS"
download "${DOWNLOAD_URL}/${ARCHIVE}" "${TMP_DIR}/${ARCHIVE}"
verify_checksum "${TMP_DIR}/SHA256SUMS" "${TMP_DIR}/${ARCHIVE}" "${ARCHIVE}"
tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "${TMP_DIR}" ./labtether-agent-rs || die "${ARCHIVE} does not contain the agent."
# Install first: /tmp may not allow programs to run.
install -d -m 0755 "${INSTALL_DIR}"
install -m 0755 "${TMP_DIR}/labtether-agent-rs" "${BIN_DEST}.new"
if ! "${BIN_DEST}.new" help status >/dev/null 2>&1; then
  rm -f "${BIN_DEST}.new"
  die "Agent ${VERSION} is too old for this script. Give a newer --version."
fi
if [ -n "${CA_CERT}" ]; then
  cp "${CA_CERT}" "${CA_NEW}"
elif [ -n "${CA_FINGERPRINT}" ]; then
  if ! "${BIN_DEST}.new" trust-hub --hub-url "${HUB_URL}" --fingerprint "${CA_FINGERPRINT}" --out "${CA_NEW}"; then
    rm -f "${BIN_DEST}.new"
    die "Nothing was installed."
  fi
fi

install -d -m 0700 "${CONFIG_DIR}" "${STATE_DIR}"
write_env_file "${TMP_DIR}/agent.env"
if [ -n "${TOKEN}" ]; then
  printf '%s\n' "${TOKEN}" > "${TMP_DIR}/agent-token"
  install -m 0600 "${TMP_DIR}/agent-token" "${TOKEN_DEST}"
fi
if [ -f "${CA_NEW}" ]; then install -m 0644 "${CA_NEW}" "${CA_DEST}"; fi
install -m 0600 "${TMP_DIR}/agent.env" "${ENV_FILE}"

stop_service
rm -f "${STATUS_FILE}"
mv -f "${BIN_DEST}.new" "${BIN_DEST}"
if [ "${OS}" = "linux" ]; then
  LOG_COMMAND="journalctl -u labtether-agent-rs -n 50"
  write_systemd_unit "${TMP_DIR}/${UNIT_NAME}"
  install -m 0644 "${TMP_DIR}/${UNIT_NAME}" "${SYSTEMD_UNIT}"
  systemctl daemon-reload
  systemctl enable --now "${UNIT_NAME}" >/dev/null 2>&1 || die "The agent is installed but its service did not start. Log: ${LOG_COMMAND}"
else
  LOG_COMMAND="sudo tail -n 50 ${LOG_DIR}/agent.err.log"
  install -d -m 0750 "${LOG_DIR}"
  write_launchd_plist "${TMP_DIR}/agent.plist"
  install -m 0644 "${TMP_DIR}/agent.plist" "${LAUNCHD_PLIST}"
  launchctl bootstrap system "${LAUNCHD_PLIST}" || die "The agent is installed but its service did not start. Log: ${LOG_COMMAND}"
fi

printf 'Installed agent %s. Connecting to %s\n' "${VERSION}" "${HUB_URL}"
if ! "${BIN_DEST}" status --wait "${WAIT_SECONDS}"; then
  printf 'The agent keeps trying. Log: %s\n' "${LOG_COMMAND}" >&2
  exit 1
fi
