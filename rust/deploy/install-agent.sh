#!/usr/bin/env bash
# Installs the LabTether agent on Linux (systemd) or macOS and connects it to a Hub.
set -euo pipefail

DEFAULT_VERSION="v3.0.0-rc.1"
RELEASE_BASE="https://github.com/labtether/labtether/releases/download"
CONFIG_DIR="/etc/labtether"
STATE_DIR="/var/lib/labtether"
LOG_DIR="/var/log/labtether"
DEFAULT_INSTALL_DIR="/usr/local/bin"
# Used when other accounts can change the default folder.
OTHER_INSTALL_DIR="/opt/labtether/bin"
UNIT_NAME="labtether-agent-rs.service"
SYSTEMD_UNIT="/etc/systemd/system/${UNIT_NAME}"
LAUNCHD_LABEL="com.labtether.agent"
LAUNCHD_PLIST="/Library/LaunchDaemons/${LAUNCHD_LABEL}.plist"
# The helper for Remote View starts with the session of each person who signs in.
SCREEN_LABEL="${LAUNCHD_LABEL}.screen"
SCREEN_PLIST="/Library/LaunchAgents/${SCREEN_LABEL}.plist"
SCREEN_AUTOSTART="/etc/xdg/autostart/labtether-screen.desktop"
TOKEN_DEST="${CONFIG_DIR}/agent-token"
CA_DEST="${CONFIG_DIR}/ca.crt"
ENV_FILE="${CONFIG_DIR}/agent.env"
STATUS_FILE="${STATE_DIR}/agent-status.json"
# The Hub gives each device its own credential when it joins with a token.
CREDENTIAL="${STATE_DIR}/device-credential.json"
# The access of this device while a new token is tried. It is complete when it exists.
OLD_ACCESS="${STATE_DIR}/previous-access"
WAIT_SECONDS=30
VERSION="${DEFAULT_VERSION}" HUB_URL="" TOKEN="${LABTETHER_AGENT_TOKEN:-}" TOKEN_FILE=""
CA_CERT="" CA_FINGERPRINT="" DOWNLOAD_URL="" DRY_RUN=0 UNINSTALL=0 REMOTE_VIEW="auto" TMP_DIR=""
INSTALL_DIR="" OLD_BIN="" SERVICE_FILE="" LOG_COMMAND="" STOPPED=0 SWITCHING=0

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
  --install-dir <dir>      Where the program goes (default: /usr/local/bin).
                           Only root may be able to change it
  --with-remote-view       Install labtether-screen-helper for Remote View (default on macOS)
  --no-remote-view         Install only the headless agent without labtether-screen-helper
  --dry-run                Show what would be done, change nothing
  --uninstall              Remove the program and its service, keep the settings
  -h, --help               Show this help

Without --ca-fingerprint or --ca-cert the Hub's certificate must be trusted by
this device already. To update by hand, run the script again with --hub-url.
EOF
}

die() { printf '%s\n' "$*" >&2; exit 1; }
# Whatever stops this script before the new token works, the device keeps its access.
finish() {
  code=$?
  trap '' INT TERM HUP
  if [ "${SWITCHING}" -eq 1 ]; then
    SWITCHING=0
    end_switch || printf 'The earlier access is in %s. Run this script again to put it back.\n' "${OLD_ACCESS}" >&2
  elif [ "${STOPPED}" -eq 1 ] && [ -f "${SERVICE_FILE}" ]; then
    start_service || true
  fi
  if [ -n "${TMP_DIR}" ]; then rm -rf "${TMP_DIR}"; fi
  exit "${code}"
}
trap finish EXIT
trap 'exit 130' INT TERM HUP
require_val() { [ $# -ge 2 ] && [ -n "$2" ] || die "Missing value for $1."; }
has_space() { [[ "$1" =~ [[:space:][:cntrl:]] ]]; }

# Whether only root can change this folder and every folder above it. The agent runs as
# root, so another account must not be able to swap its program.
root_only() {
  dir="$1"
  while [ ! -d "${dir}" ]; do dir="$(dirname "${dir}")"; done
  # The path as given, then with its links followed.
  for dir in "${dir}" "$(cd -P "${dir}" && pwd -P)"; do
    while :; do
      read -r mode _ owner group _ <<< "$(ls -ldnL "${dir}")"
      [ "${owner}" = 0 ] || return 1
      case "${mode}" in ????????w*) return 1 ;; esac
      # Members of Debian's group staff (50) count as root there.
      case "${OS}:${group}:${mode}" in *:0:*|linux:50:*) ;; *:*:?????w*) return 1 ;; esac
      [ "${dir}" != / ] || break
      dir="$(dirname "${dir}")"
    done
  done
}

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
Environment=LABTETHER_SERVICE=systemd
# While an update is open, the earlier program decides which one starts.
ExecStartPre=-/bin/sh -c '[ ! -x ${UPDATE_DIR}/previous ] || exec ${UPDATE_DIR}/previous start-guard'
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
  <key>EnvironmentVariables</key><dict><key>LABTETHER_SERVICE</key><string>launchd</string></dict>
  <!-- While an update is open, the earlier program decides which one starts. -->
  <key>ProgramArguments</key><array>
    <string>/bin/sh</string><string>-c</string>
    <string>if [ -x ${UPDATE_DIR}/previous ]; then ${UPDATE_DIR}/previous start-guard; fi; exec ${BIN_DEST}</string>
  </array>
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

start_service() {
  if [ "${OS}" = "linux" ]; then
    systemctl daemon-reload && systemctl enable --now "${UNIT_NAME}" >/dev/null 2>&1
  else
    # launchd can still be closing the earlier one.
    for _ in 1 2 3 4 5; do
      if launchctl bootstrap system "${LAUNCHD_PLIST}" 2>/dev/null; then return 0; fi
      sleep 1
    done
    return 1
  fi
}

# Puts the access of this device aside before a new token is tried.
keep_old_access() {
  rm -rf "${OLD_ACCESS}.new"
  mkdir "${OLD_ACCESS}.new"
  for file in "${ENV_FILE}" "${TOKEN_DEST}" "${CA_DEST}" "${CREDENTIAL}"; do
    if [ -f "${file}" ]; then cp -p "${file}" "${OLD_ACCESS}.new/"; fi
  done
  mv "${OLD_ACCESS}.new" "${OLD_ACCESS}"
  SWITCHING=1
  rm -f "${CREDENTIAL}"
}

write_screen_autostart() {
  cat > "$1" <<EOF
[Desktop Entry]
Type=Application
Name=LabTether Remote View
Comment=Shows the screen of this device when its settings allow it
Exec=${HELPER_DEST}
Terminal=false
NoDisplay=true
EOF
}

write_screen_plist() {
  cat > "$1" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "https://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>${SCREEN_LABEL}</string>
  <key>ProgramArguments</key><array><string>${HELPER_DEST}</string></array>
  <key>LimitLoadToSessionType</key><string>Aqua</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
</dict>
</plist>
EOF
}

# The person who is signed in on this Mac now. Others get the helper when they sign in.
person_at_mac() { stat -f %u /dev/console 2>/dev/null || echo 0; }

install_screen_helper() {
  if [ "${OS}" = "linux" ]; then
    write_screen_autostart "${TMP_DIR}/screen.desktop"
    install -d -m 0755 "${SCREEN_AUTOSTART%/*}"
    install -m 0644 "${TMP_DIR}/screen.desktop" "${SCREEN_AUTOSTART}"
    return
  fi
  write_screen_plist "${TMP_DIR}/screen.plist"
  install -m 0644 "${TMP_DIR}/screen.plist" "${SCREEN_PLIST}"
  person="$(person_at_mac)"
  [ "${person}" -eq 0 ] || launchctl bootstrap "gui/${person}" "${SCREEN_PLIST}" 2>/dev/null || true
}

# On Linux a helper that runs turns into the new program by itself, or ends without one.
stop_screen_helper() {
  if [ "${OS}" = "darwin" ]; then
    launchctl bootout "gui/$(person_at_mac)/${SCREEN_LABEL}" >/dev/null 2>&1 || true
  fi
}

# Renamed first, so that a stop halfway leaves no incomplete copy to put back.
drop_old_access() {
  rm -rf "${OLD_ACCESS}.new"
  mv "${OLD_ACCESS}" "${OLD_ACCESS}.new" && rm -rf "${OLD_ACCESS}.new"
}

# Whether the Hub already gave this device a new credential for the new token.
has_new_credential() {
  [ -f "${CREDENTIAL}" ] && [ "$(cat "${CREDENTIAL}")" != "$(cat "${OLD_ACCESS}/${CREDENTIAL##*/}")" ]
}

put_back_old_access() {
  for file in "${ENV_FILE}" "${TOKEN_DEST}" "${CA_DEST}" "${CREDENTIAL}"; do
    if [ -f "${OLD_ACCESS}/${file##*/}" ]; then
      cp -p "${OLD_ACCESS}/${file##*/}" "${file}.new" && mv -f "${file}.new" "${file}" || return 1
    else
      rm -f "${file}"
    fi
  done
  drop_old_access
}

# Ends a switch to a new token that did not finish.
end_switch() {
  stop_service
  if has_new_credential; then
    drop_old_access
    printf 'This device has its new access. The agent keeps trying. Log: %s\n' "${LOG_COMMAND}" >&2
  else
    put_back_old_access || return 1
    printf 'This device keeps the access it had.\n' >&2
  fi
  rm -f "${STATUS_FILE}"
  start_service || printf 'The service did not start. Log: %s\n' "${LOG_COMMAND}" >&2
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
    --with-remote-view) REMOTE_VIEW=1; shift ;;
    --no-remote-view) REMOTE_VIEW=0; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    --uninstall) UNINSTALL=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "Unknown option: $1. Run with --help to see the options." ;;
  esac
done

case "$(uname -s)" in Linux) OS="linux" ;; Darwin) OS="darwin" ;; *) die "This script supports Linux and macOS, not $(uname -s)." ;; esac
case "$(uname -m)" in x86_64|amd64) ARCH="amd64" ;; aarch64|arm64) ARCH="arm64" ;; *) die "There is no agent for $(uname -m)." ;; esac
if [ "${OS}" = "darwin" ]; then ARCH="universal"; fi
case "${INSTALL_DIR}" in ""|/*) ;; *) die "--install-dir must be a full path." ;; esac
case "${INSTALL_DIR}" in *[!A-Za-z0-9/._-]*|*/../*|*/..) die "--install-dir may only use letters, digits and / . _ -" ;; esac
if [ -n "${INSTALL_DIR}" ]; then
  if [ "${UNINSTALL}" -eq 0 ] && ! root_only "${INSTALL_DIR}"; then
    die "Other accounts can change ${INSTALL_DIR} or a folder above it, and the agent runs as root. Choose a folder that only root can change."
  fi
elif root_only "${DEFAULT_INSTALL_DIR}"; then
  INSTALL_DIR="${DEFAULT_INSTALL_DIR}" OLD_BIN="${OTHER_INSTALL_DIR}/labtether-agent-rs"
else
  INSTALL_DIR="${OTHER_INSTALL_DIR}" OLD_BIN="${DEFAULT_INSTALL_DIR}/labtether-agent-rs"
  if [ "${UNINSTALL}" -eq 0 ]; then
    printf 'Other accounts can change %s, so the agent goes to %s.\n' "${DEFAULT_INSTALL_DIR}" "${INSTALL_DIR}"
    root_only "${INSTALL_DIR}" || die "Other accounts can change ${INSTALL_DIR} too. Choose a folder with --install-dir that only root can change."
  fi
fi
BIN_DEST="${INSTALL_DIR%/}/labtether-agent-rs"
HELPER_DEST="${INSTALL_DIR%/}/labtether-screen-helper"
if [ "${REMOTE_VIEW}" = "auto" ]; then
  if [ "${OS}" = "darwin" ] || [ -f "${HELPER_DEST}" ] || [ -f "${SCREEN_AUTOSTART}" ]; then REMOTE_VIEW=1; else REMOTE_VIEW=0; fi
fi
# The files of an update that the agent did itself.
UPDATE_DIR="${INSTALL_DIR%/}/.labtether-update"

if [ "${UNINSTALL}" -eq 1 ]; then
  if [ "${DRY_RUN}" -eq 1 ]; then
    printf 'Would remove %s and its service, and keep %s and %s.\n' "${BIN_DEST}" "${CONFIG_DIR}" "${STATE_DIR}"
    exit 0
  fi
  [ "$(id -u)" -eq 0 ] || die "Run this script with sudo."
  stop_service
  stop_screen_helper
  rm -f "${SYSTEMD_UNIT}" "${LAUNCHD_PLIST}" "${SCREEN_AUTOSTART}" "${SCREEN_PLIST}" "${BIN_DEST}" "${HELPER_DEST}" "${STATUS_FILE}"
  rm -rf "${UPDATE_DIR}"
  if [ -n "${OLD_BIN}" ]; then rm -rf "${OLD_BIN}" "${OLD_BIN%/*}/labtether-screen-helper" "${OLD_BIN%/*}/.labtether-update"; fi
  if [ "${OS}" = "linux" ] && command -v systemctl >/dev/null 2>&1; then systemctl daemon-reload || true; fi
  printf 'The agent is removed. Its settings are still in %s and %s.\n' "${CONFIG_DIR}" "${STATE_DIR}"
  exit 0
fi

[[ "${VERSION}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || die "--version must look like ${DEFAULT_VERSION}."
[ -n "${HUB_URL}" ] || die "Give the Hub's address with --hub-url, like https://192.0.2.10:8443."
check_url "--hub-url" "${HUB_URL}"
DOWNLOAD_URL="${DOWNLOAD_URL:-${RELEASE_BASE}/${VERSION}}"
check_url "--download-url" "${DOWNLOAD_URL}"
# The same file that an agent downloads when it updates itself.
PROGRAM="labtether-agent-rs-${VERSION#v}-${OS/darwin/macos}-${ARCH}"
HELPER_PROGRAM="labtether-screen-helper-${VERSION#v}-${OS/darwin/macos}-${ARCH}"
if [ -n "${CA_CERT}" ] && [ -n "${CA_FINGERPRINT}" ]; then die "Use --ca-cert or --ca-fingerprint, not both."; fi
if [ -n "${CA_CERT}" ]; then grep -q -- '-----BEGIN CERTIFICATE-----' "${CA_CERT}" || die "${CA_CERT} is not a PEM certificate."; fi

if [ "${DRY_RUN}" -eq 1 ]; then
  printf 'Would download %s/%s, install it as %s and connect it to %s.\n' "${DOWNLOAD_URL}" "${PROGRAM}" "${BIN_DEST}" "${HUB_URL}"
  if [ "${REMOTE_VIEW}" -eq 1 ]; then
    printf 'Would also download %s/%s and install it as %s.\n' "${DOWNLOAD_URL}" "${HELPER_PROGRAM}" "${HELPER_DEST}"
  fi
  exit 0
fi

[ "$(id -u)" -eq 0 ] || die "Run this script with sudo."
command -v curl >/dev/null 2>&1 || die "This script needs curl."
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
if [ -z "${TOKEN}" ] && [ ! -s "${TOKEN_DEST}" ] && [ ! -s "${CREDENTIAL}" ] && [ ! -d "${OLD_ACCESS}" ]; then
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
download "${DOWNLOAD_URL}/${PROGRAM}" "${TMP_DIR}/${PROGRAM}"
verify_checksum "${TMP_DIR}/SHA256SUMS" "${TMP_DIR}/${PROGRAM}" "${PROGRAM}"
if [ "${REMOTE_VIEW}" -eq 1 ]; then
  download "${DOWNLOAD_URL}/${HELPER_PROGRAM}" "${TMP_DIR}/${HELPER_PROGRAM}"
  verify_checksum "${TMP_DIR}/SHA256SUMS" "${TMP_DIR}/${HELPER_PROGRAM}" "${HELPER_PROGRAM}"
fi
# Install first: /tmp may not allow programs to run. macOS makes the folders above it with the
# umask, and the screen helper runs as the person at the Mac, who must be able to open them.
(umask 022 && install -d -m 0755 "${INSTALL_DIR}")
install -m 0755 "${TMP_DIR}/${PROGRAM}" "${BIN_DEST}.new"
if [ "${REMOTE_VIEW}" -eq 1 ]; then install -m 0755 "${TMP_DIR}/${HELPER_PROGRAM}" "${HELPER_DEST}.new"; fi
if ! "${BIN_DEST}.new" help status >/dev/null 2>&1; then
  rm -f "${BIN_DEST}.new" "${HELPER_DEST}.new"
  die "Agent ${VERSION} is too old for this script. Give a newer --version."
fi
if [ -n "${CA_CERT}" ]; then
  cp "${CA_CERT}" "${CA_NEW}"
elif [ -n "${CA_FINGERPRINT}" ]; then
  if ! "${BIN_DEST}.new" trust-hub --hub-url "${HUB_URL}" --fingerprint "${CA_FINGERPRINT}" --out "${CA_NEW}"; then
    rm -f "${BIN_DEST}.new" "${HELPER_DEST}.new"
    die "Nothing was installed."
  fi
fi

if [ "${OS}" = "linux" ]; then
  SERVICE_FILE="${SYSTEMD_UNIT}" LOG_COMMAND="journalctl -u labtether-agent-rs -n 50"
else
  SERVICE_FILE="${LAUNCHD_PLIST}" LOG_COMMAND="sudo tail -n 50 ${LOG_DIR}/agent.err.log"
fi
STOPPED=1
stop_service
install -d -m 0700 "${CONFIG_DIR}" "${STATE_DIR}"
# An earlier run was cut off, for example by a power failure.
if [ -d "${OLD_ACCESS}" ]; then
  if has_new_credential; then drop_old_access; else put_back_old_access; fi
fi
if [ -n "${TOKEN}" ] && [ -f "${CREDENTIAL}" ]; then keep_old_access; fi
write_env_file "${TMP_DIR}/agent.env"
if [ -n "${TOKEN}" ]; then
  printf '%s\n' "${TOKEN}" > "${TMP_DIR}/agent-token"
  install -m 0600 "${TMP_DIR}/agent-token" "${TOKEN_DEST}"
fi
if [ -f "${CA_NEW}" ]; then install -m 0644 "${CA_NEW}" "${CA_DEST}"; fi
install -m 0600 "${TMP_DIR}/agent.env" "${ENV_FILE}"

rm -f "${STATUS_FILE}"
# An update that was still open is over: its earlier program must not come back.
rm -rf "${UPDATE_DIR}"
mv -f "${BIN_DEST}.new" "${BIN_DEST}"
if [ "${OS}" = "linux" ]; then
  write_systemd_unit "${TMP_DIR}/${UNIT_NAME}"
  install -m 0644 "${TMP_DIR}/${UNIT_NAME}" "${SYSTEMD_UNIT}"
else
  install -d -m 0750 "${LOG_DIR}"
  write_launchd_plist "${TMP_DIR}/agent.plist"
  install -m 0644 "${TMP_DIR}/agent.plist" "${LAUNCHD_PLIST}"
fi
if [ -n "${OLD_BIN}" ]; then rm -rf "${OLD_BIN}" "${OLD_BIN%/*}/labtether-screen-helper" "${OLD_BIN%/*}/.labtether-update"; fi
stop_screen_helper
if [ "${REMOTE_VIEW}" -eq 1 ]; then
  mv -f "${HELPER_DEST}.new" "${HELPER_DEST}"
  install_screen_helper
else
  rm -f "${HELPER_DEST}" "${SCREEN_AUTOSTART}" "${SCREEN_PLIST}"
fi
STOPPED=0
start_service || die "The agent is installed but its service did not start. Log: ${LOG_COMMAND}"

printf 'Installed agent %s. Connecting to %s\n' "${VERSION}" "${HUB_URL}"
result=0
"${BIN_DEST}" status --wait "${WAIT_SECONDS}" || result=$?
if [ "${result}" -ne 0 ]; then
  # `finish` puts back the access that this device had.
  if [ "${SWITCHING}" -eq 1 ]; then exit 1; fi
  die "The agent keeps trying. Log: ${LOG_COMMAND}"
fi
if [ "${SWITCHING}" -eq 1 ]; then
  SWITCHING=0
  drop_old_access
fi
