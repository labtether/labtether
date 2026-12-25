#!/usr/bin/env bash
set -euo pipefail

# Waits for the `web-pages` artifact of this run and puts it into the folder in $1.
# Stops at once when the job that builds the pages failed.
# Needs GH_TOKEN with actions:read, GITHUB_REPOSITORY and GITHUB_RUN_ID.
dir="$1"
deadline=$((SECONDS + 20 * 60))
run="repos/${GITHUB_REPOSITORY}/actions/runs/${GITHUB_RUN_ID}"

while true; do
  # A failed answer is not a result. Ask again until the deadline.
  found="$(gh api "${run}/artifacts?name=web-pages" --jq '.total_count' || true)"
  if [[ "${found}" =~ ^[1-9][0-9]*$ ]]; then
    break
  fi
  state="$(gh api --paginate "${run}/jobs?filter=latest&per_page=100" \
    --jq '.jobs[] | select(.name | startswith("build-web")) | .conclusion // "running"' || true)"
  if [[ "${state}" =~ (failure|cancelled|timed_out|skipped) ]]; then
    echo "The job that builds the web pages ended with: ${state}" >&2
    exit 1
  fi
  if ((SECONDS > deadline)); then
    echo "No web pages after 20 minutes" >&2
    exit 1
  fi
  sleep 5
done

rm -rf "${dir}"
gh run download "${GITHUB_RUN_ID}" --repo "${GITHUB_REPOSITORY}" --name web-pages --dir "${dir}"
test -s "${dir}/index.html.br"
