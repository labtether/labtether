#!/usr/bin/env bash
# Run by the owner. Makes a key that signs agent releases: the private half goes straight into a
# secret of the GitHub environment agent-release-signing, the public half into trusted-keys.txt.
# The private half is never shown, never an argument and never written to this computer.
set -euo pipefail

REPO="labtether/labtether"
ENVIRONMENT="agent-release-signing"
BRANCH="main"
# Two places, so that a new key can sign next to the old one before the old one goes.
SECRETS=(AGENT_RELEASE_KEY_1 AGENT_RELEASE_KEY_2)

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
KEYS_FILE="${ROOT}/rust/crates/release-trust/trusted-keys.txt"
KEY_TOOL=(cargo run --locked --quiet --release --manifest-path "${ROOT}/rust/Cargo.toml"
  -p labtether-release-trust --features signing --bin labtether-release-key --)

usage() {
  cat <<EOF
Usage: scripts/release/new-agent-key.sh

Makes a key that signs agent releases of ${REPO}.
Needs cargo, and gh signed in as an administrator of the repository.
How keys are replaced: docs/agent-release-signing.md
EOF
}

die() { printf '%s\n' "$*" >&2; exit 1; }

case "${1:-}" in
  "") ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac
for tool in cargo gh; do command -v "${tool}" >/dev/null 2>&1 || die "This script needs ${tool}."; done
[ -w "${KEYS_FILE}" ] || die "Cannot write to ${KEYS_FILE}. Nothing was changed."

branches() {
  gh api "repos/${REPO}/environments/${ENVIRONMENT}/deployment-branch-policies" \
    --jq '.branch_policies[] | (.type // "branch") + " " + .name'
}
custom_branches() {
  gh api "repos/${REPO}/environments/${ENVIRONMENT}" \
    --jq '.deployment_branch_policy.custom_branch_policies // false'
}

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TMP_DIR}"' EXIT
# A try without GitHub first: it builds the tool and shows that it works on this computer.
"${KEY_TOOL[@]}" new --public-out "${TMP_DIR}/try" 2>/dev/null >/dev/null \
  || die "The key tool did not build. Run: cd rust && cargo build --release -p labtether-release-trust --features signing"
[ "$(gh api "repos/${REPO}" --jq .permissions.admin)" = "true" ] \
  || die "gh is not signed in as an administrator of ${REPO}. Nothing was changed."

names="$(gh api "repos/${REPO}/environments" --paginate --jq '.environments[].name')"
if ! grep -qxF "${ENVIRONMENT}" <<< "${names}"; then
  printf '%s' '{"deployment_branch_policy":{"protected_branches":false,"custom_branch_policies":true}}' \
    | gh api -X PUT "repos/${REPO}/environments/${ENVIRONMENT}" --input - >/dev/null
  gh api -X POST "repos/${REPO}/environments/${ENVIRONMENT}/deployment-branch-policies" \
    -f name="${BRANCH}" -f type=branch >/dev/null
  printf 'Made the environment %s.\n' "${ENVIRONMENT}"
fi
# Read back, also right after making it: only runs from main may ever see the key.
if [ "$(custom_branches)" != "true" ] || [ "$(branches)" != "branch ${BRANCH}" ]; then
  die "The environment ${ENVIRONMENT} is not limited to the branch ${BRANCH}. No key was made."
fi

used="$(gh secret list --repo "${REPO}" --env "${ENVIRONMENT}" --json name --jq '.[].name')"
secret=""
for name in "${SECRETS[@]}"; do
  if [ -z "${secret}" ] && ! grep -qxF "${name}" <<< "${used}"; then secret="${name}"; fi
done
[ -n "${secret}" ] || die "Both keys are in use. Take the old one out first, as docs/agent-release-signing.md says."

# The place was free, so whatever a failed attempt left there may go.
undo() {
  gh secret delete "${secret}" --repo "${REPO}" --env "${ENVIRONMENT}" >/dev/null 2>&1 || true
  die "$1 No key is in use. Run this script again."
}
"${KEY_TOOL[@]}" new --public-out "${TMP_DIR}/public" 2>/dev/null \
  | gh secret set "${secret}" --repo "${REPO}" --env "${ENVIRONMENT}" \
  || undo "GitHub did not take the key."
read -r _ id _ < "${TMP_DIR}/public" || undo "The public key is missing."
cat "${TMP_DIR}/public" >> "${KEYS_FILE}" || undo "The public key was not saved."

printf 'Key %s is in %s. Its public half is in %s.\n' "${id}" "${secret}" "${KEYS_FILE#"${ROOT}/"}"
printf 'Commit that file through a pull request. Releases made after that are signed with the key.\n'
