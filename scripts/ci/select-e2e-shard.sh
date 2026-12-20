#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo "usage: $0 <1|2|3|4>" >&2
  exit 2
fi

shard="$1"
case "${shard}" in
  1|2|3|4) ;;
  *)
    echo "invalid E2E shard '${shard}' (expected 1, 2, 3, or 4)" >&2
    exit 2
    ;;
esac

script_dir="$(cd "$(dirname "$0")" && pwd)"
e2e_dir="${script_dir}/../../web/console/e2e"

shard_1=(
  accessibility.spec.ts
  console-add-device.spec.ts
  console-dashboard.spec.ts
  console-homeassistant.spec.ts
  console-portainer.spec.ts
  console-remote-view.spec.ts
  console-settings.spec.ts
  files-browser.spec.ts
  notification-settings.spec.ts
  resilience-pbs-tasks.spec.ts
  resilience-services.spec.ts
  services-mobile-layout.spec.ts
)
shard_2=(
  console-agent-offers.spec.ts
  desktop-transfers.spec.ts
  enrollment-target-selector.spec.ts
  resilience-nodes.spec.ts
  resilience-pbs-setup.spec.ts
  resilience-realtime.spec.ts
  responsive.spec.ts
)
shard_3=(
  console-nodes.spec.ts
  desktop-input.spec.ts
  desktop-remote-view.spec.ts
  route-integrity.spec.ts
  settings-user-access.spec.ts
  terminal-streaming.spec.ts
  terminal-workspace.spec.ts
)
shard_4=(
  console.spec.ts
  desktop-credentials.spec.ts
  desktop-reconnect.spec.ts
  resilience.spec.ts
  services-discovery-policy.spec.ts
  soak.spec.ts
  terminal-clipboard.spec.ts
  topology.spec.ts
)

assigned=("${shard_1[@]}" "${shard_2[@]}" "${shard_3[@]}" "${shard_4[@]}")
for spec in "${assigned[@]}"; do
  if [[ ! -f "${e2e_dir}/${spec}" ]]; then
    echo "missing E2E spec listed in shard table: ${spec}" >&2
    exit 1
  fi
done

dups="$(printf '%s\n' "${assigned[@]}" | sort | uniq -d)"
if [[ -n "${dups}" ]]; then
  echo "duplicate E2E spec(s) in shard table:" >&2
  echo "${dups}" >&2
  exit 1
fi

expected_file="$(mktemp)"
assigned_file="$(mktemp)"
trap 'rm -f "${expected_file}" "${assigned_file}"' EXIT

for path in "${e2e_dir}"/*.spec.ts; do
  name="$(basename "${path}")"
  if [[ "${name}" != "visual-regression.spec.ts" ]]; then
    printf '%s\n' "${name}"
  fi
done | sort >"${expected_file}"

printf '%s\n' "${assigned[@]}" | sort >"${assigned_file}"

if ! diff -u "${expected_file}" "${assigned_file}" >&2; then
  echo "E2E shard table does not match web/console/e2e/*.spec.ts" >&2
  exit 1
fi

case "${shard}" in
  1) selected=("${shard_1[@]}") ;;
  2) selected=("${shard_2[@]}") ;;
  3) selected=("${shard_3[@]}") ;;
  4) selected=("${shard_4[@]}") ;;
esac

for spec in "${selected[@]}"; do
  printf 'e2e/%s\n' "${spec}"
done
