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
# Everybody at the device may read the status in the first. An agent of 3.0.0-rc.1 had the other.
STATUS=("/var/run/labtether" "${STATE_DIR}/agent-status.json")
# The Hub gives each device its own credential when it joins with a token.
CREDENTIAL="${STATE_DIR}/device-credential.json"
# The access of this device while a new token is tried. It is complete when it exists.
OLD_ACCESS="${STATE_DIR}/previous-access"
WAIT_SECONDS=30
VERSION="${DEFAULT_VERSION}" HUB_URL="" TOKEN="${LABTETHER_AGENT_TOKEN:-}" TOKEN_FILE=""
CA_CERT="" CA_FINGERPRINT="" DOWNLOAD_URL="" DRY_RUN=0 UNINSTALL=0 REMOTE_VIEW="auto" WITH_APP="auto" APP_FILE="" APP_END="" FROM="" TMP_DIR=""
INSTALL_DIR="" OLD_BIN="" BIN_DEST="" HELPER_DEST="" SERVICE_FILE="" LOG_COMMAND="" STOPPED=0 SWITCHING=0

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
  --from <folder>          Take the release files from this folder, without a download
  --install-dir <dir>      Where the program goes (default: /usr/local/bin).
                           Only root may be able to change it
  --with-remote-view       Install labtether-screen-helper for Remote View (default on macOS)
  --no-remote-view         Install only the headless agent without labtether-screen-helper
  --with-app               Install the LabTether Agent app too (default on macOS and desktops)
  --no-app                 Install only the agent without its app
  --dry-run                Show what would be done, change nothing
  --uninstall              Remove the program, its app and its service, keep the settings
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
  if [ -n "${TMP_DIR}" ]; then rm -rf "${TMP_DIR}" "${BIN_DEST}.new" "${HELPER_DEST}.new"; fi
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

verify_checksum() {
  expected="$(awk -v name="$3" '
    NF == 2 { f = $2; sub(/\r$/, "", f); sub(/^\*/, "", f); if (f == name) { n++; hash = tolower($1) } }
    END { print (n == 1) ? hash : "none" }' "$1")"
  [[ "${expected}" =~ ^[0-9a-f]{64}$ ]] || die "SHA256SUMS has no single entry for $3. Nothing was installed."
  found="$({ sha256sum "$2" 2>/dev/null || shasum -a 256 "$2"; } | awk '{print tolower($1)}')"
  [ "${found}" = "${expected}" ] || die "The checksum of $3 does not match. Nothing was installed."
}

version_of() { "$1" --version 2>/dev/null | awk '{print "v" $2}' || true; }

# Brings one file of the release to the temporary folder and checks it there.
fetch() {
  if [ -n "${FROM}" ]; then
    cp "${FROM}/$1" "${TMP_DIR}/$1" || die "Cannot read ${FROM}/$1. Nothing was installed."
  else
    curl -fsSL --proto '=https,http' --proto-redir '=https' --retry 3 -o "${TMP_DIR}/$1" "${DOWNLOAD_URL}/$1" \
      || die "Could not download ${DOWNLOAD_URL}/$1"
  fi
  [ "$1" = SHA256SUMS ] || verify_checksum "${TMP_DIR}/SHA256SUMS" "${TMP_DIR}/$1" "$1"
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

# Makes a settings file of launchd from the keys it is given.
write_plist() {
  printf '<?xml version="1.0" encoding="UTF-8"?>\n%s\n<plist version="1.0">\n<dict>\n%s\n</dict>\n</plist>\n' \
    '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "https://www.apple.com/DTDs/PropertyList-1.0.dtd">' "$(cat)" > "$1"
}

write_launchd_plist() {
  write_plist "$1" <<EOF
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

# For the person at this Mac: bootstrap "" <file>, or bootout /<label>. Others get it when they sign in.
in_mac_session() {
  person="$(stat -f %u /dev/console 2>/dev/null || echo 0)"
  [ "${OS}" = "linux" ] || [ "${person}" -eq 0 ] || launchctl "$1" "gui/${person}$2" ${3:+"$3"} >/dev/null 2>&1 || true
}

install_screen_helper() {
  if [ "${OS}" = "linux" ]; then
    install -d -m 0755 "${SCREEN_AUTOSTART%/*}"
    cat > "${TMP_DIR}/screen" <<EOF
[Desktop Entry]
Type=Application
Name=LabTether Remote View
Exec=${HELPER_DEST}
NoDisplay=true
EOF
    install -m 0644 "${TMP_DIR}/screen" "${SCREEN_AUTOSTART}"
    return
  fi
  write_plist "${TMP_DIR}/screen" <<EOF
  <key>Label</key><string>${SCREEN_LABEL}</string>
  <key>ProgramArguments</key><array><string>${HELPER_DEST}</string></array>
  <key>LimitLoadToSessionType</key><string>Aqua</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
EOF
  install -m 0644 "${TMP_DIR}/screen" "${SCREEN_PLIST}"
  in_mac_session bootstrap "" "${SCREEN_PLIST}"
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
  rm -rf "${STATUS[@]}"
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
    --from) require_val "$@"; FROM="${2%/}"; shift 2 ;;
    --install-dir) require_val "$@"; INSTALL_DIR="$2"; shift 2 ;;
    --with-remote-view) REMOTE_VIEW=1; shift ;;
    --no-remote-view) REMOTE_VIEW=0; shift ;;
    --with-app) WITH_APP="install"; shift ;;
    --no-app) WITH_APP="remove"; shift ;;
    --dry-run) DRY_RUN=1; shift ;;
    --uninstall) UNINSTALL=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "Unknown option: $1. Run with --help to see the options." ;;
  esac
done

case "$(uname -s)" in
  Linux) OS="linux" SERVICE_FILE="${SYSTEMD_UNIT}" LOG_COMMAND="journalctl -u labtether-agent-rs -n 50" ;;
  Darwin) OS="darwin" SERVICE_FILE="${LAUNCHD_PLIST}" LOG_COMMAND="sudo tail -n 50 ${LOG_DIR}/agent.err.log" ;;
  *) die "This script supports Linux and macOS, not $(uname -s)." ;;
esac
case "$(uname -m)" in x86_64|amd64) ARCH="amd64" ;; aarch64|arm64) ARCH="arm64" ;; *) die "There is no agent for $(uname -m)." ;; esac
if [ "${OS}" = "darwin" ]; then ARCH="universal" APP_END=".tar.gz"; fi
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
  if [ -n "${FROM}" ]; then [ ! -f "${FROM}/labtether-screen-helper" ] && REMOTE_VIEW=0 || REMOTE_VIEW=1
  elif [ "${OS}" = "darwin" ] || [ -f "${HELPER_DEST}" ] || [ -f "${SCREEN_AUTOSTART}" ]; then REMOTE_VIEW=1; else REMOTE_VIEW=0; fi
fi
# The files of an update that the agent did itself.
UPDATE_DIR="${INSTALL_DIR%/}/.labtether-update"

if [ "${UNINSTALL}" -eq 1 ]; then
  if [ "${DRY_RUN}" -eq 1 ]; then
    printf 'Would remove %s, its service and the LabTether Agent app, and keep %s and %s.\n' "${BIN_DEST}" "${CONFIG_DIR}" "${STATE_DIR}"
    exit 0
  fi
  [ "$(id -u)" -eq 0 ] || die "Run this script with sudo."
  stop_service
  in_mac_session bootout "/${SCREEN_LABEL}"
  # An agent from before the app does not know this command.
  "${BIN_DEST}" app remove 2>/dev/null || true
  rm -f "${SYSTEMD_UNIT}" "${LAUNCHD_PLIST}" "${SCREEN_AUTOSTART}" "${SCREEN_PLIST}" "${BIN_DEST}" "${HELPER_DEST}"
  rm -rf "${UPDATE_DIR}" "${STATUS[@]}"
  if [ -n "${OLD_BIN}" ]; then rm -rf "${OLD_BIN%/*}"/{labtether-agent-rs,labtether-screen-helper,labtether-agent-app,.labtether-update}; fi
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
APP_PROGRAM="labtether-agent-app-${VERSION#v}-${OS/darwin/macos}-${ARCH}${APP_END}"
if [ -n "${FROM}" ]; then
  DOWNLOAD_URL="${FROM}" PROGRAM="labtether-agent-rs" HELPER_PROGRAM="labtether-screen-helper" APP_PROGRAM="labtether-agent-app"
fi
if [ -n "${CA_CERT}" ] && [ -n "${CA_FINGERPRINT}" ]; then die "Use --ca-cert or --ca-fingerprint, not both."; fi
if [ -n "${CA_CERT}" ]; then grep -q -- '-----BEGIN CERTIFICATE-----' "${CA_CERT}" || die "${CA_CERT} is not a PEM certificate."; fi

if [ "${DRY_RUN}" -eq 1 ]; then
  printf 'Would take %s/%s, install it as %s and connect it to %s.\n' "${DOWNLOAD_URL}" "${PROGRAM}" "${BIN_DEST}" "${HUB_URL}"
  if [ "${REMOTE_VIEW}" -eq 1 ]; then
    printf 'Would also take %s/%s and install it as %s.\n' "${DOWNLOAD_URL}" "${HELPER_PROGRAM}" "${HELPER_DEST}"
  fi
  [ "${WITH_APP}" = "remove" ] \
    || printf 'Would also take %s/%s and install the LabTether Agent app (without --with-app only on macOS or a desktop, if it is there).\n' "${DOWNLOAD_URL}" "${APP_PROGRAM}"
  exit 0
fi

[ "$(id -u)" -eq 0 ] || die "Run this script with sudo."
[ -n "${FROM}" ] || command -v curl >/dev/null 2>&1 || die "This script needs curl."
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
fetch SHA256SUMS
fetch "${PROGRAM}"
# Install first: /tmp may not allow programs to run. macOS makes the folders above it with the
# umask, and the screen helper runs as the person at the Mac, who must be able to open them.
(umask 022 && install -d -m 0755 "${INSTALL_DIR}")
install -m 0755 "${TMP_DIR}/${PROGRAM}" "${BIN_DEST}.new"
if [ "${REMOTE_VIEW}" -eq 1 ]; then fetch "${HELPER_PROGRAM}"; install -m 0755 "${TMP_DIR}/${HELPER_PROGRAM}" "${HELPER_DEST}.new"; fi
if [ -n "${FROM}" ]; then
  VERSION="$(version_of "${BIN_DEST}.new")" INSTALLED="$(version_of "${BIN_DEST}")"
  # An agent that updated itself is newer than the folder, so its programs stay. 3.0.0-rc.1 comes before 3.0.0.
  if [ "$(printf '%s\n' "${VERSION}" "${INSTALLED}" | tr - '~' | sort -V | tail -n 1 | tr '~' -)" != "${VERSION}" ]; then
    VERSION="${INSTALLED}" && cp -p "${BIN_DEST}" "${BIN_DEST}.new"
    if [ -f "${HELPER_DEST}" ] && [ "${REMOTE_VIEW}" -eq 1 ]; then cp -p "${HELPER_DEST}" "${HELPER_DEST}.new"; fi
    [ ! -f "${INSTALL_DIR%/}/labtether-agent-app" ] || [ "${WITH_APP}" = "remove" ] || WITH_APP="keep"
  fi
fi
"${BIN_DEST}.new" help status >/dev/null 2>&1 || die "Agent ${VERSION} is too old for this script. Give a newer --version."
# "keep": only an app that is there already starts with each session.
if [ "${WITH_APP}" = "auto" ]; then
  grep -qF "${APP_PROGRAM}" "${TMP_DIR}/SHA256SUMS" && { [ -n "${FROM}" ] || "${BIN_DEST}.new" app wanted >/dev/null; } \
    && WITH_APP="install" || WITH_APP="keep"
fi
if [ "${WITH_APP}" = "install" ]; then fetch "${APP_PROGRAM}"; APP_FILE="${TMP_DIR}/${APP_PROGRAM}"; fi
if [ -n "${CA_CERT}" ]; then
  cp "${CA_CERT}" "${CA_NEW}"
elif [ -n "${CA_FINGERPRINT}" ]; then
  "${BIN_DEST}.new" trust-hub --hub-url "${HUB_URL}" --fingerprint "${CA_FINGERPRINT}" --out "${CA_NEW}" || die "Nothing was installed."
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

# An update that was still open is over: its earlier program must not come back.
rm -rf "${UPDATE_DIR}" "${STATUS[@]}"
mv -f "${BIN_DEST}.new" "${BIN_DEST}"
if [ "${OS}" = "linux" ]; then
  write_systemd_unit "${TMP_DIR}/${UNIT_NAME}"
  install -m 0644 "${TMP_DIR}/${UNIT_NAME}" "${SYSTEMD_UNIT}"
else
  install -d -m 0750 "${LOG_DIR}"
  write_launchd_plist "${TMP_DIR}/agent.plist"
  install -m 0644 "${TMP_DIR}/agent.plist" "${LAUNCHD_PLIST}"
fi
if [ -n "${OLD_BIN}" ]; then rm -rf "${OLD_BIN%/*}"/{labtether-agent-rs,labtether-screen-helper,labtether-agent-app,.labtether-update}; fi
# On Linux a helper that runs turns into the new program by itself, or ends without one.
in_mac_session bootout "/${SCREEN_LABEL}"
if [ "${REMOTE_VIEW}" -eq 1 ]; then
  mv -f "${HELPER_DEST}.new" "${HELPER_DEST}"
  install_screen_helper
else
  rm -f "${HELPER_DEST}" "${SCREEN_AUTOSTART}" "${SCREEN_PLIST}"
fi
if "${BIN_DEST}" help app >/dev/null 2>&1; then "${BIN_DEST}" app "${WITH_APP}" ${APP_FILE:+"${APP_FILE}"}; fi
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
