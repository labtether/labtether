#!/usr/bin/env bash
set -euo pipefail

# Runs a slow setup command beside the next steps of a job.
#   in-background.sh start <name> <command...>
#   in-background.sh wait <name>      prints what it wrote and fails if it failed
action="${1:?action}" name="${2:?name}"
shift 2
dir="${RUNNER_TEMP:?}/background"
mkdir -p "${dir}"

case "${action}" in
  start)
    rm -f "${dir:?}/${name:?}.status"
    # shellcheck disable=SC2016
    nohup setsid bash -c '
      "${@:2}" > "$1.log" 2>&1 && status=0 || status=$?
      echo "${status}" > "$1.status.new" && mv "$1.status.new" "$1.status"
    ' _ "${dir}/${name}" "$@" > /dev/null 2>&1 < /dev/null &
    ;;
  wait)
    for _ in $(seq 1200); do
      [[ ! -f "${dir}/${name}.status" ]] || break
      sleep 0.25
    done
    cat "${dir}/${name}.log" 2>/dev/null || true
    status="$(cat "${dir}/${name}.status" 2>/dev/null || echo 124)"
    [[ "${status}" == "0" ]] || echo "${name} failed or did not end in 5 minutes (${status})." >&2
    exit "${status}"
    ;;
  *)
    echo "unknown action: ${action}" >&2
    exit 2
    ;;
esac
