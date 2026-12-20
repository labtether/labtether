#!/usr/bin/env bash
set -euo pipefail

RELEASE_BASE="https://github.com/labtether/labtether/releases/download"
CONFIG_DIR="/etc/labtether"
STATE_DIR="/var/lib/labtether"
LOG_DIR="/var/log/labtether"
INSTALL_DIR="/usr/local/bin"
SYSTEMD_UNIT="/etc/systemd/system/labtether-agent-rs.service"
LAUNCHD_PLIST="/Library/LaunchDaemons/com.labtether.agent.plist"
LAUNCHD_LABEL="com.labtether.agent"
TOKEN_DEST="${CONFIG_DIR}/agent-token"
CA_DEST="${CONFIG_DIR}/ca.crt"
ENV_FILE="${CONFIG_DIR}/agent.env"
VERSION="" HUB_URL="" ENROLL_TOKEN_FILE="" CA_CERT="" CHECKSUM_URL=""
DRY_RUN=0 UNINSTALL=0 ALLOW_INSECURE=0 TMP_DIR=""

usage() {
  cat <<'EOF'
Usage: install-agent.sh [--version <v>] [--hub-url <url>] [options]
  --version <v>              Release version (e.g. v3.0.0-alpha.1)
  --hub-url <url>            Hub HTTPS URL (e.g. https://hub.example.test)
  --enroll-token-file <path> Enrollment token file (mode 0600)
  --ca-cert <path>           Hub CA certificate PEM file
  --checksum-url <url>       Override SHA256SUMS.txt URL
  --install-dir <dir>        Binary directory (default: /usr/local/bin)
  --dry-run                  Print planned actions without system changes
  --uninstall                Remove binary and service manifest; keep config
  -h, --help                 Show this help
EOF
}

die() { printf 'install-agent.sh: %s\n' "$*" >&2; exit 1; }
cleanup() { [ -n "${TMP_DIR}" ] && [ -d "${TMP_DIR}" ] && rm -rf "${TMP_DIR}" || true; }
trap cleanup EXIT INT TERM
require_val() { [ $# -ge 2 ] && [ -n "$2" ] || die "missing value for $1"; }
has_ws_ctl() { [ "$(printf '%s' "$1" | wc -l)" -gt 0 ] || printf '%s' "$1" | LC_ALL=C grep -q '[[:space:][:cntrl:]]'; }

validate_url() {
  label="$1" url="$2"
  [ -n "${url}" ] || die "${label} must not be empty"
  has_ws_ctl "${url}" && die "${label} contains whitespace or control chars"
  case "${url}" in
    *@*) die "${label} must not contain credentials" ;;
    https://?*)
      auth="${url#https://}"; auth="${auth%%/*}"
      [ -n "${auth}" ] || die "${label} has an empty host"
      printf 'https\n'
      ;;
    http://127.0.0.1|http://127.0.0.1:*|http://127.0.0.1/*|http://localhost|http://localhost:*|http://localhost/*)
      auth="${url#http://}"; auth="${auth%%/*}"
      case "${auth}" in
        127.0.0.1|localhost) ;;
        127.0.0.1:[0-9]*|localhost:[0-9]*)
          case "${auth#*:}" in ''|*[!0-9]*) die "${label} has an invalid port" ;; esac ;;
        *) die "${label} loopback URL host is invalid" ;;
      esac
      printf 'http-loopback\n'
      ;;
    *) die "${label} must use https:// (or http://127.0.0.1 / http://localhost)" ;;
  esac
}

derive_ws_url() {
  trimmed="${1%/}"
  case "${trimmed}" in
    https://*) ws="wss://${trimmed#https://}" ;;
    http://*) ws="ws://${trimmed#http://}" ;;
    *) die "cannot derive WebSocket URL from ${trimmed}" ;;
  esac
  case "${ws}" in */api/v2/agents/ws) printf '%s\n' "${ws}" ;; *) printf '%s/api/v2/agents/ws\n' "${ws}" ;; esac
}

xml_esc() { printf '%s' "$1" | sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g; s/"/\&quot;/g; s/'"'"'/\&apos;/g'; }

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print tolower($1)}'
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | awk '{print tolower($1)}'
  else die "sha256sum or shasum is required"; fi
}

fetch_file() {
  command -v curl >/dev/null 2>&1 || die "curl is required"
  if [ "$3" = "https" ]; then curl -fsSL --proto '=https' --tlsv1.2 --retry 3 -o "$2" "$1"
  else curl -fsSL --proto '=http' -o "$2" "$1"; fi
}

verify_checksum() {
  expected="$(awk -v name="$3" '
    NF == 2 { h = tolower($1); f = $2; sub(/\r$/, "", f); sub(/^\*/, "", f); if (f == name) { n++; hash = h } }
    END { print (n == 1) ? hash : (n > 1 ? "DUPLICATE" : "MISSING") }
  ' "$1")"
  case "${expected}" in
    MISSING) die "checksum entry missing for $3" ;;
    DUPLICATE) die "duplicate checksum entries for $3" ;;
    *[!0-9a-f]*) die "invalid SHA-256 format for $3" ;;
  esac
  [ "${#expected}" -eq 64 ] || die "invalid SHA-256 length for $3"
  [ "$(sha256_of "$2")" = "${expected}" ] || die "SHA-256 mismatch for $3"
}

write_systemd_unit() {
  cat > "$1" <<EOF
[Unit]
Description=LabTether Agent (Rust)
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
Environment=LABTETHER_TLS_STRICT_PQ=true
EnvironmentFile=-${ENV_FILE}
ExecStart=${BIN_DEST}
Restart=on-failure
RestartSec=5s
LimitNOFILE=65536
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=read-only
PrivateTmp=true
ReadWritePaths=${STATE_DIR} ${CONFIG_DIR}
[Install]
WantedBy=multi-user.target
EOF
}

write_launchd_plist() {
  {
    printf '%s\n' '<?xml version="1.0" encoding="UTF-8"?>' \
      '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "https://www.apple.com/DTDs/PropertyList-1.0.dtd">' \
      '<plist version="1.0"><dict>' "  <key>Label</key><string>${LAUNCHD_LABEL}</string>" \
      "  <key>ProgramArguments</key><array><string>$(xml_esc "${BIN_DEST}")</string></array>" \
      '  <key>EnvironmentVariables</key><dict>' \
      '    <key>AGENT_NAME</key><string>labtether-agent</string>' \
      '    <key>LABTETHER_TLS_STRICT_PQ</key><string>true</string>' \
      "    <key>LABTETHER_API_BASE_URL</key><string>$(xml_esc "${HUB_URL}")</string>" \
      "    <key>LABTETHER_WS_URL</key><string>$(xml_esc "${WS_URL}")</string>"
    [ "${ALLOW_INSECURE}" -eq 1 ] && printf '    <key>LABTETHER_ALLOW_INSECURE_TRANSPORT</key><string>true</string>\n'
    [ -n "${ENROLL_TOKEN_FILE}" ] && printf '    <key>LABTETHER_ENROLLMENT_TOKEN_FILE</key><string>%s</string>\n' "$(xml_esc "${TOKEN_DEST}")"
    [ -n "${CA_CERT}" ] && printf '    <key>LABTETHER_TLS_CA_FILE</key><string>%s</string>\n' "$(xml_esc "${CA_DEST}")"
    printf '%s\n' '  </dict>' '  <key>RunAtLoad</key><true/><key>KeepAlive</key><true/>' \
      "  <key>StandardOutPath</key><string>${LOG_DIR}/agent.out.log</string>" \
      "  <key>StandardErrorPath</key><string>${LOG_DIR}/agent.err.log</string>" '</dict></plist>'
  } > "$1"
}

while [ $# -gt 0 ]; do
  case "$1" in
    --version) require_val "$@"; VERSION="$2"; shift 2 ;;
    --hub-url) require_val "$@"; HUB_URL="$2"; shift 2 ;;
    --enroll-token-file) require_val "$@"; ENROLL_TOKEN_FILE="$2"; shift 2 ;;
    --ca-cert) require_val "$@"; CA_CERT="$2"; shift 2 ;;
    --checksum-url) require_val "$@"; CHECKSUM_URL="$2"; shift 2 ;;
    --install-dir) require_val "$@"; INSTALL_DIR="$2"; shift 2 ;;
    --dry-run) DRY_RUN=1; shift ;;
    --uninstall) UNINSTALL=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

case "$(uname -s)" in Linux) OS="linux" ;; Darwin) OS="darwin" ;; *) die "unsupported OS: $(uname -s)" ;; esac
case "$(uname -m)" in x86_64|amd64) ARCH="x86_64" ;; aarch64|arm64) ARCH="aarch64" ;; *) die "unsupported arch: $(uname -m)" ;; esac
case "${INSTALL_DIR}" in /*) ;; *) die "--install-dir must be absolute" ;; esac
has_ws_ctl "${INSTALL_DIR}" && die "--install-dir contains whitespace or control chars"
case "${INSTALL_DIR}" in */../*|*/..) die "--install-dir must not contain '..'" ;; esac
BIN_DEST="${INSTALL_DIR%/}/labtether-agent-rs"

if [ "${UNINSTALL}" -eq 1 ]; then
  if [ "${DRY_RUN}" -eq 1 ]; then
    printf '[dry-run] platform=%s/%s remove=%s keep=%s,%s\n' "${OS}" "${ARCH}" "${BIN_DEST}" "${CONFIG_DIR}" "${STATE_DIR}"
    exit 0
  fi
  [ "$(id -u)" -eq 0 ] || die "run as root to uninstall"
  if [ "${OS}" = "linux" ]; then
    command -v systemctl >/dev/null 2>&1 && systemctl disable --now labtether-agent-rs.service 2>/dev/null || true
    rm -f "${SYSTEMD_UNIT}"; command -v systemctl >/dev/null 2>&1 && systemctl daemon-reload || true
  else
    command -v launchctl >/dev/null 2>&1 && launchctl bootout "system/${LAUNCHD_LABEL}" 2>/dev/null || true
    rm -f "${LAUNCHD_PLIST}"
  fi
  rm -f "${BIN_DEST}"
  printf 'Uninstalled labtether-agent-rs. Configuration kept in %s and %s.\n' "${CONFIG_DIR}" "${STATE_DIR}"
  exit 0
fi

[ -n "${VERSION}" ] || die "--version is required"
printf '%s\n' "${VERSION}" | grep -Eq '^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$' || die "invalid --version: ${VERSION}"
HUB_PROTO="$(validate_url "--hub-url" "${HUB_URL}")"
[ "${HUB_PROTO}" = "http-loopback" ] && ALLOW_INSECURE=1
WS_URL="$(derive_ws_url "${HUB_URL}")"
ASSET_NAME="labtether-agent-rs-${OS}-${ARCH}"
ASSET_URL="${RELEASE_BASE}/${VERSION}/${ASSET_NAME}"
if [ -n "${CHECKSUM_URL}" ]; then SUMS_PROTO="$(validate_url "--checksum-url" "${CHECKSUM_URL}")"
else CHECKSUM_URL="${RELEASE_BASE}/${VERSION}/SHA256SUMS.txt"; SUMS_PROTO="https"; fi
if [ -n "${ENROLL_TOKEN_FILE}" ]; then
  [ -f "${ENROLL_TOKEN_FILE}" ] && [ -r "${ENROLL_TOKEN_FILE}" ] || die "--enroll-token-file must be readable"
  [ -n "$(tr -d '[:space:]' < "${ENROLL_TOKEN_FILE}")" ] || die "--enroll-token-file is empty"
fi
if [ -n "${CA_CERT}" ]; then
  [ -f "${CA_CERT}" ] && [ -r "${CA_CERT}" ] && [ -s "${CA_CERT}" ] || die "--ca-cert must be readable and non-empty"
  grep -q '-----BEGIN CERTIFICATE-----' "${CA_CERT}" || die "--ca-cert must be a PEM certificate"
fi
if [ "${DRY_RUN}" -eq 1 ]; then
  printf '[dry-run] platform=%s/%s download=%s checksum=%s\n[dry-run] install=%s env=%s hub=%s ws=%s LABTETHER_TLS_STRICT_PQ=true\n' \
    "${OS}" "${ARCH}" "${ASSET_URL}" "${CHECKSUM_URL}" "${BIN_DEST}" "${ENV_FILE}" "${HUB_URL}" "${WS_URL}"
  exit 0
fi

[ "$(id -u)" -eq 0 ] || die "run as root to install"
umask 077
TMP_DIR="$(mktemp -d)"
fetch_file "${CHECKSUM_URL}" "${TMP_DIR}/SHA256SUMS.txt" "${SUMS_PROTO}"
fetch_file "${ASSET_URL}" "${TMP_DIR}/${ASSET_NAME}" "https"
verify_checksum "${TMP_DIR}/SHA256SUMS.txt" "${TMP_DIR}/${ASSET_NAME}" "${ASSET_NAME}"

install -d -m 0700 "${CONFIG_DIR}" "${STATE_DIR}"
install -d -m 0755 "${INSTALL_DIR}"
install -m 0755 "${TMP_DIR}/${ASSET_NAME}" "${BIN_DEST}"
[ -n "${ENROLL_TOKEN_FILE}" ] && install -m 0600 "${ENROLL_TOKEN_FILE}" "${TOKEN_DEST}"
[ -n "${CA_CERT}" ] && install -m 0600 "${CA_CERT}" "${CA_DEST}"
{
  printf 'LABTETHER_API_BASE_URL=%s\nLABTETHER_WS_URL=%s\nLABTETHER_TLS_STRICT_PQ=true\n' "${HUB_URL}" "${WS_URL}"
  [ "${ALLOW_INSECURE}" -eq 1 ] && printf 'LABTETHER_ALLOW_INSECURE_TRANSPORT=true\n'
  [ -n "${ENROLL_TOKEN_FILE}" ] && printf 'LABTETHER_ENROLLMENT_TOKEN_FILE=%s\n' "${TOKEN_DEST}"
  [ -n "${CA_CERT}" ] && printf 'LABTETHER_TLS_CA_FILE=%s\n' "${CA_DEST}"
} > "${TMP_DIR}/agent.env"
install -m 0600 "${TMP_DIR}/agent.env" "${ENV_FILE}"

if [ "${OS}" = "linux" ]; then
  write_systemd_unit "${TMP_DIR}/labtether-agent-rs.service"
  install -m 0644 "${TMP_DIR}/labtether-agent-rs.service" "${SYSTEMD_UNIT}"
  command -v systemctl >/dev/null 2>&1 && { systemctl daemon-reload; systemctl enable --now labtether-agent-rs.service; }
else
  install -d -m 0750 "${LOG_DIR}"
  write_launchd_plist "${TMP_DIR}/com.labtether.agent.plist"
  install -o 0 -g 0 -m 0644 "${TMP_DIR}/com.labtether.agent.plist" "${LAUNCHD_PLIST}"
  command -v launchctl >/dev/null 2>&1 && { launchctl bootout "system/${LAUNCHD_LABEL}" 2>/dev/null || true; launchctl bootstrap system "${LAUNCHD_PLIST}"; }
fi
printf 'Installed labtether-agent-rs %s to %s with LABTETHER_TLS_STRICT_PQ=true.\n' "${VERSION}" "${BIN_DEST}"
