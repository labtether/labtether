#!/usr/bin/env bash

set -euo pipefail

threshold="${PROXMOX_COVERAGE_THRESHOLD:-100}"
include_connector="${PROXMOX_INCLUDE_CONNECTOR:-1}"

tmp_cmd=""
tmp_connector="$(mktemp)"
cleanup() {
  [[ -z "$tmp_cmd" ]] || rm -f "$tmp_cmd"
  rm -f "$tmp_connector"
}
trap cleanup EXIT

echo "Running cmd/labtether Proxmox coverage check (threshold: ${threshold}%)"
if [[ -n "${LABTETHER_CMD_COVERPROFILE:-}" ]]; then
  if [[ ! -s "${LABTETHER_CMD_COVERPROFILE}" ]]; then
    echo "missing or empty coverage profile: ${LABTETHER_CMD_COVERPROFILE}" >&2
    exit 1
  fi
  cmd_profile="${LABTETHER_CMD_COVERPROFILE}"
else
  tmp_cmd="$(mktemp)"
  cmd_profile="$tmp_cmd"
  go test ./cmd/labtether -coverprofile="$cmd_profile" >/dev/null
fi

cmd_report="$(go tool cover -func="$cmd_profile")"
cmd_lines="$(awk '/cmd\/labtether\/proxmox_(action_runtime|api_handlers|stream_helpers)\.go:/ { print }' <<<"$cmd_report")"
printf '%s\n' "$cmd_lines"

cmd_fail=0
while IFS= read -r line; do
  [[ -n "$line" ]] || continue
  pct="$(awk '{print $NF}' <<<"$line" | tr -d '%')"
  if awk -v p="$pct" -v t="$threshold" 'BEGIN { exit (p+0 < t+0 ? 0 : 1) }'; then
    echo "LOW: $line"
    cmd_fail=1
  fi
done <<<"$cmd_lines"

connector_fail=0
if [[ "$include_connector" == "1" ]]; then
  echo
  echo "Running internal/connectors/proxmox coverage check (threshold: ${threshold}%)"
  go test ./internal/connectors/proxmox -coverprofile="$tmp_connector" >/dev/null

  connector_report="$(go tool cover -func="$tmp_connector")"
  connector_lines="$(awk '/internal\/connectors\/proxmox\/(client|connector)\.go:/ { print }' <<<"$connector_report")"
  printf '%s\n' "$connector_lines"

  while IFS= read -r line; do
    [[ -n "$line" ]] || continue
    pct="$(awk '{print $NF}' <<<"$line" | tr -d '%')"
    if awk -v p="$pct" -v t="$threshold" 'BEGIN { exit (p+0 < t+0 ? 0 : 1) }'; then
      echo "LOW: $line"
      connector_fail=1
    fi
  done <<<"$connector_lines"
fi

if [[ "$cmd_fail" -ne 0 || "$connector_fail" -ne 0 ]]; then
  echo
  echo "Proxmox coverage check failed."
  exit 1
fi

echo
echo "Proxmox coverage check passed."
