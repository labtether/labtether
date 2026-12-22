#!/usr/bin/env bash
set -euo pipefail

# Helper subcommands for .github/workflows/promote.yml enforcing build-once
# immutability, workflow_dispatch origin, main ancestry, OCI label matching,
# signed-stable policy, and 403 workflow-diff diagnostics.

cmd_verify_rc_run() {
  local meta wf status conclusion event head_sha head_branch main_sha relation
  [[ "${RC_RUN_ID}" =~ ^[0-9]+$ ]] || { echo "::error::rc_run_id must contain digits only" >&2; exit 1; }
  meta="$(gh api "repos/${GITHUB_REPOSITORY}/actions/runs/${RC_RUN_ID}" \
    --jq '[.path, .status, .conclusion, .event, .head_sha, .head_branch] | @tsv')"
  IFS=$'\t' read -r wf status conclusion event head_sha head_branch <<< "${meta}"

  if [[ "${wf}" != ".github/workflows/rc.yml" ]]; then
    echo "::error::Run ${RC_RUN_ID} is ${wf}, not .github/workflows/rc.yml" >&2
    exit 1
  fi
  if [[ "${status}" != "completed" || "${conclusion}" != "success" ]]; then
    echo "::error::Run ${RC_RUN_ID} is '${status}/${conclusion}', expected 'completed/success'" >&2
    exit 1
  fi
  if [[ "${event}" != "workflow_dispatch" ]]; then
    echo "::error::Run ${RC_RUN_ID} event is '${event}', expected 'workflow_dispatch'" >&2
    exit 1
  fi
  if [[ "${head_branch}" != "main" ]]; then
    echo "::error::Run ${RC_RUN_ID} ran on branch '${head_branch}', expected 'main'" >&2
    exit 1
  fi
  if [[ ! "${head_sha}" =~ ^[0-9a-f]{40}$ ]]; then
    echo "::error::Run ${RC_RUN_ID} did not report a 40-char commit SHA" >&2
    exit 1
  fi

  main_sha="$(gh api "repos/${GITHUB_REPOSITORY}/git/ref/heads/main" --jq .object.sha)"
  relation="$(gh api "repos/${GITHUB_REPOSITORY}/compare/${head_sha}...${main_sha}" --jq .status)"
  if [[ "${relation}" != "identical" && "${relation}" != "ahead" ]]; then
    echo "::error::Candidate commit ${head_sha} is not reachable on main (${relation})" >&2
    exit 1
  fi

  mkdir -p sealed-candidate
  gh run download "${RC_RUN_ID}" --repo "${GITHUB_REPOSITORY}" \
    --name sealed-candidate --dir sealed-candidate
  {
    echo "head_sha=${head_sha}"
    echo "conclusion=${conclusion}"
  } >> "${GITHUB_OUTPUT}"
}

cmd_verify_seal() {
  local is_pre="false" docker_repo docker_digest
  [[ "${VERSION}" == *-* ]] && is_pre="true"
  local -a extra=()
  if [[ "${is_pre}" != "true" && "${ALLOW_UNSIGNED_STABLE:-false}" != "true" ]]; then
    extra+=(--require-signed)
  fi
  (
    cd rust
    ../scripts/ci/ensure-stable-rust.sh
    cargo xtask verify-seal \
      --candidate-dir ../sealed-candidate \
      --version "${VERSION}" \
      --git-sha "${GIT_SHA}" \
      --ref "${REF_NAME}" \
      --rc-conclusion "${RC_CONCLUSION}" \
      "${extra[@]}"
    # Agents refuse a release without this signature, so it is checked before anything is public.
    if [[ "$(jq -r .signed ../sealed-candidate/candidate-manifest.json)" == "true" ]]; then
      cargo run --locked -p labtether-release-trust --features signing \
        --bin labtether-release-key -- check --folder ../sealed-candidate --version "${VERSION}"
    fi
  )
  docker_repo="$(jq -r '.dockerImages[0].repository // ""' sealed-candidate/candidate-manifest.json)"
  docker_digest="$(jq -r '.dockerImages[0].digest // ""' sealed-candidate/candidate-manifest.json)"
  {
    echo "version=${VERSION}"
    echo "git_sha=${GIT_SHA}"
    echo "docker_repo=${docker_repo}"
    echo "docker_digest=${docker_digest}"
    echo "is_prerelease=${is_pre}"
  } >> "${GITHUB_OUTPUT}"
}

cmd_publish_docker() {
  if [[ -z "${DOCKER_REPO}" || -z "${DOCKER_DIGEST}" ]]; then
    echo "No Docker digest recorded in candidate-manifest.json; skipping."
    exit 0
  fi
  local src="${DOCKER_REPO}@${DOCKER_DIGEST}"
  if [[ "${DRY_RUN}" == "true" ]]; then
    echo "[dry-run] would verify OCI labels and re-tag ${src} -> ${DOCKER_REPO}:${VERSION}"
    exit 0
  fi
  echo "${GH_TOKEN}" | docker login ghcr.io -u "${GITHUB_ACTOR}" --password-stdin
  docker buildx imagetools inspect "${src}" --format '{{json .Image}}' | python3 - <<'PY'
import json
import os
import sys

data = json.load(sys.stdin)
found = []

def walk(node):
    if isinstance(node, dict):
        cfg = node.get("config") or node.get("Config")
        if isinstance(cfg, dict) and cfg.get("Labels"):
            found.append(cfg["Labels"])
        for child in node.values():
            walk(child)
    elif isinstance(node, list):
        for child in node:
            walk(child)

walk(data)
if not found:
    raise SystemExit("No OCI image config labels found on sealed digest")
for labels in found:
    got_ver = labels.get("org.opencontainers.image.version")
    got_rev = labels.get("org.opencontainers.image.revision")
    if got_ver != os.environ["VERSION"]:
        raise SystemExit(f"Image version label {got_ver!r} != {os.environ['VERSION']!r}")
    if got_rev != os.environ["GIT_SHA"]:
        raise SystemExit(f"Image revision label {got_rev!r} != {os.environ['GIT_SHA']!r}")
print(f"Verified OCI labels on {len(found)} image config(s).")
PY
  local -a tags=(-t "${DOCKER_REPO}:${VERSION}")
  if [[ "${IS_PRE}" != "true" ]]; then
    tags+=(-t "${DOCKER_REPO}:latest")
  fi
  docker buildx imagetools create "${tags[@]}" "${src}"
}

cmd_publish_release() {
  if [[ "${DRY_RUN}" == "true" ]]; then
    echo "[dry-run] would publish GitHub Release ${VERSION} from RC run ${RC_RUN_ID}"
    exit 0
  fi
  mkdir -p sealed-candidate
  gh run download "${RC_RUN_ID}" --repo "${GITHUB_REPOSITORY}" \
    --name sealed-candidate --dir sealed-candidate
  local -a extra=()
  [[ "${IS_PRE}" == "true" ]] && extra+=(--prerelease)
  local is_draft err_file wf_diff
  if is_draft="$(gh release view "${VERSION}" --repo "${GITHUB_REPOSITORY}" --json isDraft -q .isDraft 2>/dev/null)"; then
    if [[ "${is_draft}" != "true" ]]; then
      echo "::error::Release ${VERSION} already exists and is published; refusing to overwrite" >&2
      exit 1
    fi
    gh release upload "${VERSION}" sealed-candidate/* --clobber --repo "${GITHUB_REPOSITORY}"
    gh release edit "${VERSION}" --draft=false "${extra[@]}" \
      --target "${GIT_SHA}" \
      --title "LabTether ${VERSION}" \
      --notes "Promoted from sealed rc.yml run ${RC_RUN_ID} (${GIT_SHA})." \
      --repo "${GITHUB_REPOSITORY}"
  else
    err_file="$(mktemp)"
    trap 'rm -f "${err_file}"' EXIT
    if ! gh release create "${VERSION}" sealed-candidate/* \
      --repo "${GITHUB_REPOSITORY}" \
      --target "${GIT_SHA}" "${extra[@]}" \
      --title "LabTether ${VERSION}" \
      --notes "Promoted from sealed rc.yml run ${RC_RUN_ID} (${GIT_SHA})." 2>"${err_file}"; then
      cat "${err_file}" >&2
      if wf_diff="$(gh api "repos/${GITHUB_REPOSITORY}/compare/${GIT_SHA}...${GITHUB_SHA}" \
        --jq '.files[].filename' 2>/dev/null | grep '^\.github/workflows/' || true)" && [[ -n "${wf_diff}" ]]; then
        echo "::error::Workflow files changed between ${GIT_SHA} and ${GITHUB_SHA}; GITHUB_TOKEN cannot create a tag pointing behind workflow changes:" >&2
        sed 's/^/  /' <<< "${wf_diff}" >&2
      fi
      exit 1
    fi
  fi
}

subcommand="${1:-}"
case "${subcommand}" in
  verify-rc-run) cmd_verify_rc_run ;;
  verify-seal) cmd_verify_seal ;;
  publish-docker) cmd_publish_docker ;;
  publish-release) cmd_publish_release ;;
  *)
    echo "usage: $0 {verify-rc-run|verify-seal|publish-docker|publish-release}" >&2
    exit 2
    ;;
esac
