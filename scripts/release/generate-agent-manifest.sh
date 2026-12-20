#!/usr/bin/env bash
# generate-agent-manifest.sh — fetch and cryptographically verify coordinated
# agent releases before assembling the hub's agent-manifest.json.
#
# Usage: ./scripts/release/generate-agent-manifest.sh <exact-version-tag> <output-dir>

set -euo pipefail
set +x
set +a
umask 077

unset github_token
github_token="${GITHUB_TOKEN-}"
unset GITHUB_TOKEN
unset CURL_CA_BUNDLE SSL_CERT_FILE SSL_CERT_DIR SSLKEYLOGFILE
unset CURL_HOME NETRC CURL_SSL_BACKEND

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/../.." && pwd)"

RELEASE_TAG="${1:?Usage: $0 <exact-version-tag> <output-dir>}"
OUTPUT_DIR="${2:?Usage: $0 <exact-version-tag> <output-dir>}"
TRUSTED_PUBLIC_KEY_FILE="${LABTETHER_AGENT_RELEASE_TRUSTED_PUBLIC_KEY_FILE:-${SCRIPT_DIR}/agent-release-public-key.b64}"
GITHUB_API="https://api.github.com"
MAX_AGENT_BINARY_BYTES=$((100 * 1024 * 1024))
MAX_SMALL_ASSET_BYTES=$((1024 * 1024))
MAX_PARALLEL_DOWNLOADS=6
RELEASE_LOOKUP_ATTEMPTS="${LABTETHER_RELEASE_LOOKUP_ATTEMPTS:-60}"
RELEASE_LOOKUP_DELAY_SECONDS="${LABTETHER_RELEASE_LOOKUP_DELAY_SECONDS:-10}"

die() {
  echo "generate-agent-manifest: $*" >&2
  exit 2
}
if [[ ! "${RELEASE_TAG}" =~ ^v[0-9A-Za-z][0-9A-Za-z._-]{0,127}$ ]]; then
  die "release tag must start with v and contain only letters, digits, dot, underscore, or hyphen"
fi
if [[ ! "${RELEASE_LOOKUP_ATTEMPTS}" =~ ^[0-9]+$ ]] || ((RELEASE_LOOKUP_ATTEMPTS < 1 || RELEASE_LOOKUP_ATTEMPTS > 120)); then
  die "LABTETHER_RELEASE_LOOKUP_ATTEMPTS must be between 1 and 120"
fi
if [[ ! "${RELEASE_LOOKUP_DELAY_SECONDS}" =~ ^[0-9]+$ ]] || ((RELEASE_LOOKUP_DELAY_SECONDS < 0 || RELEASE_LOOKUP_DELAY_SECONDS > 30)); then
  die "LABTETHER_RELEASE_LOOKUP_DELAY_SECONDS must be between 0 and 30"
fi
if [[ ! -f "${TRUSTED_PUBLIC_KEY_FILE}" || -L "${TRUSTED_PUBLIC_KEY_FILE}" ]]; then
  die "trusted agent release public key must be a regular, non-symlink file"
fi
portable_stat() {
  stat -c "$1" -- "$3" 2>/dev/null || stat -f "$2" -- "$3"
}
is_private_owned_path() {
  local path=$1 allow_root=${2:-0} owner mode
  owner="$(portable_stat '%u' '%u' "${path}" 2>/dev/null || true)"
  mode="$(portable_stat '%a' '%Lp' "${path}" 2>/dev/null || true)"
  [[ -n "${owner}" && ( "${owner}" == "$(id -u)" || ( "${allow_root}" == "1" && "${owner}" == "0" ) ) ]] || return 1
  [[ "${mode}" =~ ^[0-7]{3,4}$ && ! "${mode: -2:1}" =~ [2367] && ! "${mode: -1}" =~ [2367] ]]
}
is_private_owned_path "${TRUSTED_PUBLIC_KEY_FILE}" 1 || die "trusted public key must be owned by current user or root and not group/other writable"
[[ ! ( -e "${OUTPUT_DIR}" && -L "${OUTPUT_DIR}" ) ]] || die "output directory must not be a symlink"
for required_tool in awk curl go install jq mktemp stat; do
  command -v "${required_tool}" >/dev/null 2>&1 || die "required tool is missing: ${required_tool}"
done
if command -v sha256sum >/dev/null 2>&1; then
  SHA256_CMD=(sha256sum)
elif command -v shasum >/dev/null 2>&1; then
  SHA256_CMD=(shasum -a 256)
else
  die "required SHA-256 command is missing: install sha256sum or shasum"
fi

STAGING_DIR="$(mktemp -d "${TMPDIR:-/tmp}/labtether-agent-release.XXXXXX")"
active_pids=()
cleanup() {
  local pid
  for pid in ${active_pids[@]+"${active_pids[@]}"}; do
    kill "${pid}" 2>/dev/null || true
  done
  for pid in ${active_pids[@]+"${active_pids[@]}"}; do
    wait "${pid}" 2>/dev/null || true
  done
  rm -rf "${STAGING_DIR}"
}
trap cleanup EXIT

mkdir -p "${OUTPUT_DIR}"
[[ -d "${OUTPUT_DIR}" && ! -L "${OUTPUT_DIR}" ]] || die "output path must remain a non-symlink directory"
is_private_owned_path "${OUTPUT_DIR}" 0 || die "output directory must be owned by the current user and not group/other writable"

TRUSTED_PUBLIC_KEY_COPY="${STAGING_DIR}/trusted-agent-release-public-key.b64"
install -m 0600 "${TRUSTED_PUBLIC_KEY_FILE}" "${TRUSTED_PUBLIC_KEY_COPY}"
sha256_file() {
  "${SHA256_CMD[@]}" "$1" | awk '{print $1}'
}
sha256_stream() {
  "${SHA256_CMD[@]}" | awk '{print $1}'
}
build_verifier() {
  local cache_base="${XDG_CACHE_HOME:-}" cache_dir="" cached_bin="" cache_key="" src tmp_bin
  [[ -z "${cache_base}" && -n "${HOME:-}" ]] && cache_base="${HOME}/.cache"
  if [[ -n "${cache_base}" ]]; then
    cache_key="$({
      go version
      uname -s
      uname -m
      cat "${ROOT_DIR}/go.mod" "${ROOT_DIR}/go.sum"
      for src in "${SCRIPT_DIR}/verify-agent-release/"*.go; do
        [[ "${src}" == *_test.go ]] && continue
        printf '%s\n' "${src##*/}"
        cat "${src}"
      done
    } | sha256_stream)"
    cache_dir="${cache_base}/labtether/verify-agent-release"
    cached_bin="${cache_dir}/verify-agent-release-${cache_key}"
    if [[ -f "${cached_bin}" && ! -L "${cached_bin}" && -x "${cached_bin}" ]] && \
      is_private_owned_path "${cache_dir}" 0 && is_private_owned_path "${cached_bin}" 0; then
      VERIFIER="${cached_bin}"
      return 0
    fi
  fi
  VERIFIER="${STAGING_DIR}/verify-agent-release"
  (
    unset GOOS GOARCH
    cd "${ROOT_DIR}"
    go build -trimpath -o "${VERIFIER}" ./scripts/release/verify-agent-release
  )
  if [[ -n "${cache_dir}" && -x "${VERIFIER}" ]] && \
    (mkdir -p "${cache_dir}" 2>/dev/null && [[ ! -L "${cache_dir}" ]] && is_private_owned_path "${cache_dir}" 0) && \
    tmp_bin="$(mktemp "${cache_dir}/.verify-agent-release.XXXXXX" 2>/dev/null)"; then
    if install -m 0700 "${VERIFIER}" "${tmp_bin}" 2>/dev/null; then
      mv -f "${tmp_bin}" "${cached_bin}" 2>/dev/null || rm -f "${tmp_bin}"
    else
      rm -f "${tmp_bin}"
    fi
  fi
}
build_verifier

curl_common=(--disable --fail --silent --show-error --proto '=https' --proto-redir '=https' --tlsv1.2 --retry 3 --retry-delay 1 --retry-all-errors --connect-timeout 10 --max-time 600)
case "$(printf '%s' "${LABTETHER_ALLOW_PROXY:-0}" | tr '[:upper:]' '[:lower:]')" in
  1|true|yes|on) ;;
  *) curl_common+=(--noproxy '*') ;;
esac
gh_headers=(-H "Accept: application/vnd.github+json")
download_headers=(-H "Accept: application/octet-stream")
github_auth_args=()
if [[ -n "$github_token" ]]; then
  [[ "$github_token" =~ [[:cntrl:]] ]] && die "GITHUB_TOKEN contains an invalid control character"
  github_token_escaped=${github_token//\\/\\\\}
  github_token_escaped=${github_token_escaped//\"/\\\"}
  github_auth_config="${STAGING_DIR}/github-auth.curlrc"
  printf 'header = "Authorization: Bearer %s"\n' "$github_token_escaped" >"$github_auth_config"
  chmod 600 "$github_auth_config"
  github_auth_args=(--config "$github_auth_config")
  unset github_token github_token_escaped
fi

gh_api() { curl "${curl_common[@]}" ${github_auth_args[@]+"${github_auth_args[@]}"} --max-filesize $((10 * 1024 * 1024)) "${gh_headers[@]}" -- "$1"; }
download_url() { curl "${curl_common[@]}" ${github_auth_args[@]+"${github_auth_args[@]}"} --location --max-redirs 5 --max-filesize "$3" "${download_headers[@]}" -o "$2" -- "$1"; }
file_size() { stat -f%z "$1" 2>/dev/null || stat -c%s "$1" 2>/dev/null; }

fetch_exact_release() {
  local repo="$1"
  local destination="$2"
  local label="$3"
  shift 3
  local required_assets=("$@")
  local candidate="${destination}.candidate"
  local api_url="${GITHUB_API}/repos/${repo}/releases/tags/${RELEASE_TAG}"
  local required_assets_json
  required_assets_json="$(printf '%s\n' "${required_assets[@]}" | jq -Rsc 'split("\n")[:-1]')"

  for ((attempt = 1; attempt <= RELEASE_LOOKUP_ATTEMPTS; attempt++)); do
    if gh_api "${api_url}" >"${candidate}" && \
      jq -e --arg tag "${RELEASE_TAG}" --argjson required_assets "${required_assets_json}" '
        . as $release
        | ($release.tag_name == $tag)
          and ($release.draft == false)
          and ($release.assets | type == "array")
          and ($required_assets | all(. as $name |
            ([$release.assets[] | select(.name == $name and .state == "uploaded")] | length) == 1
            and ([$release.assets[] | select(.name == $name)] | length) == 1
          ))
      ' "${candidate}" >/dev/null; then
      mv "${candidate}" "${destination}"
      echo "generate-agent-manifest: found complete exact ${label} release ${RELEASE_TAG}" >&2
      return 0
    fi
    rm -f "${candidate}"
    if ((attempt < RELEASE_LOOKUP_ATTEMPTS)); then
      echo "generate-agent-manifest: waiting for complete exact ${label} release ${RELEASE_TAG} (${attempt}/${RELEASE_LOOKUP_ATTEMPTS})" >&2
      sleep "${RELEASE_LOOKUP_DELAY_SECONDS}"
    fi
  done

  echo "generate-agent-manifest: exact ${label} release ${RELEASE_TAG} is unavailable or incomplete; refusing to use latest/another tag" >&2
  return 1
}

load_release_assets() {
  local release_file="$1"
  shift
  local names_json
  names_json="$(printf '%s\n' "$@" | jq -Rsc 'split("\n")[:-1]')"
  jq -cer --argjson names "${names_json}" '
    .assets as $assets
    | $names[] as $name
    | ([$assets[] | select(.name == $name)] | length) as $total
    | ([$assets[] | select(.name == $name and .state == "uploaded")]) as $uploaded
    | if $total != 1 or ($uploaded | length) != 1 then
        error("release asset must occur exactly once and be uploaded: " + $name)
      else
        $uploaded[0]
        | [$name, .browser_download_url, (.size | tostring), .digest]
        | @tsv
      end
  ' "${release_file}"
}

lookup_asset_info() {
  local table="$1" repo="$2" asset_name="$3" max_bytes="$4"
  local name url size digest found=0
  while IFS=$'\t' read -r name url size digest; do
    if [[ "${name}" == "${asset_name}" ]]; then
      found=1
      break
    fi
  done <<<"${table}"
  if ((found != 1)); then
    echo "generate-agent-manifest: missing release asset record for ${asset_name}" >&2
    return 1
  fi
  if [[ "${url}" != "https://github.com/${repo}/releases/download/${RELEASE_TAG}/${asset_name}" ]]; then
    echo "generate-agent-manifest: unexpected download URL for ${asset_name}" >&2
    return 1
  fi
  if [[ ! "${size}" =~ ^[0-9]+$ ]] || ((size < 1 || size > max_bytes)); then
    echo "generate-agent-manifest: invalid or excessive release asset size for ${asset_name}" >&2
    return 1
  fi
  if [[ ! "${digest}" =~ ^sha256:[0-9a-f]{64}$ ]]; then
    echo "generate-agent-manifest: missing or invalid GitHub SHA-256 digest for ${asset_name}" >&2
    return 1
  fi
  printf '%s\t%s\t%s\n' "${url}" "${size}" "${digest}"
}

download_verified_api_asset() {
  local url="$1" expected_size="$2" expected_digest="$3" destination="$4" max_bytes="$5"
  download_url "${url}" "${destination}" "${max_bytes}"
  if [[ "$(file_size "${destination}")" != "${expected_size}" || "sha256:$(sha256_file "${destination}")" != "${expected_digest}" ]]; then
    echo "generate-agent-manifest: downloaded release asset does not match GitHub digest and size" >&2
    return 1
  fi
}

run_download_jobs() {
  local total="${#download_jobs[@]}" idx=0 failed=0 pid mode url size digest dest max_bytes batch_end
  while ((idx < total)); do
    active_pids=()
    batch_end=$((idx + MAX_PARALLEL_DOWNLOADS))
    ((batch_end > total)) && batch_end="${total}"
    while ((idx < batch_end)); do
      IFS=$'\t' read -r mode url size digest dest max_bytes <<<"${download_jobs[idx]}"
      if [[ "${mode}" == "raw" ]]; then
        download_url "${url}" "${dest}" "${max_bytes}" &
      else
        download_verified_api_asset "${url}" "${size}" "${digest}" "${dest}" "${max_bytes}" &
      fi
      active_pids+=("$!")
      idx=$((idx + 1))
    done
    for pid in "${active_pids[@]}"; do
      wait "${pid}" || failed=1
    done
    active_pids=()
    if ((failed != 0)); then
      echo "generate-agent-manifest: one or more release asset downloads failed" >&2
      return 1
    fi
  done
}

read_single_checksum() {
  local checksum_file="$1"
  local expected_name="$2"
  local nonempty_lines
  nonempty_lines="$(awk 'NF { count++ } END { print count + 0 }' "${checksum_file}")"
  if [[ "${nonempty_lines}" != "1" ]]; then
    echo "generate-agent-manifest: checksum file for ${expected_name} must contain exactly one entry" >&2
    return 1
  fi
  local digest filename extra
  read -r digest filename extra < <(awk 'NF { print; exit }' "${checksum_file}")
  filename="${filename#\*}"
  digest="$(printf '%s' "${digest}" | tr '[:upper:]' '[:lower:]')"
  if [[ -n "${extra:-}" || "${filename}" != "${expected_name}" || ! "${digest}" =~ ^[0-9a-f]{64}$ ]]; then
    echo "generate-agent-manifest: invalid checksum entry for ${expected_name}" >&2
    return 1
  fi
  printf '%s\n' "${digest}"
}

publish_file() {
  local source="$1"
  local name="$2"
  local mode="$3"
  local temporary
  local destination="${OUTPUT_DIR}/${name}"
  if [[ ( -e "$destination" || -L "$destination" ) && ( ! -f "$destination" || -L "$destination" ) ]]; then
    echo "generate-agent-manifest: refusing unsafe existing output destination: ${destination}" >&2
    return 1
  fi
  temporary=$(mktemp "${OUTPUT_DIR}/.${name}.tmp.XXXXXX")
  install -m "${mode}" "${source}" "${temporary}"
  mv -f "${temporary}" "${destination}"
}

GO_REPO="labtether/labtether-agent"
MAC_REPO="labtether/labtether-mac"
WIN_REPO="labtether/labtether-win"
GO_RELEASE_FILE="${STAGING_DIR}/go-release.json"
MAC_RELEASE_FILE="${STAGING_DIR}/mac-release.json"
WIN_RELEASE_FILE="${STAGING_DIR}/win-release.json"

GO_PLATFORM_SPECS=(
  "linux-amd64:labtether-agent-linux-amd64:linux:amd64"
  "linux-arm64:labtether-agent-linux-arm64:linux:arm64"
  "windows-amd64:labtether-agent-windows-amd64.exe:windows:amd64"
  "windows-arm64:labtether-agent-windows-arm64.exe:windows:arm64"
)
GO_REQUIRED_ASSETS=()
for spec in "${GO_PLATFORM_SPECS[@]}"; do
  IFS=: read -r _ binary_name _ _ <<<"${spec}"
  GO_REQUIRED_ASSETS+=(
    "${binary_name}"
    "${binary_name}.sha256"
    "${binary_name}-${RELEASE_TAG}.sig"
    "${binary_name}-${RELEASE_TAG}.metadata.json"
  )
done

MAC_BINARY="labtether-agent-macos-universal.tar.gz"
WIN_BINARY="labtether-agent-win-x64.zip"

echo "generate-agent-manifest: resolving coordinated release ${RELEASE_TAG}" >&2
fetch_exact_release "${GO_REPO}" "${GO_RELEASE_FILE}" "Go agent" "${GO_REQUIRED_ASSETS[@]}" &
go_fetch_pid=$!
active_pids+=("${go_fetch_pid}")
fetch_exact_release "${MAC_REPO}" "${MAC_RELEASE_FILE}" "macOS agent" "${MAC_BINARY}" "${MAC_BINARY}.sha256" &
mac_fetch_pid=$!
active_pids+=("${mac_fetch_pid}")
fetch_exact_release "${WIN_REPO}" "${WIN_RELEASE_FILE}" "Windows agent" "${WIN_BINARY}" "${WIN_BINARY}.sha256" &
win_fetch_pid=$!
active_pids+=("${win_fetch_pid}")

fetch_failed=0
wait "${go_fetch_pid}" || fetch_failed=1
wait "${mac_fetch_pid}" || fetch_failed=1
wait "${win_fetch_pid}" || fetch_failed=1
active_pids=()
if ((fetch_failed != 0)); then
  exit 1
fi

go_assets_table="$(load_release_assets "${GO_RELEASE_FILE}" "${GO_REQUIRED_ASSETS[@]}")"
mac_assets_table="$(load_release_assets "${MAC_RELEASE_FILE}" "${MAC_BINARY}" "${MAC_BINARY}.sha256")"
win_assets_table="$(load_release_assets "${WIN_RELEASE_FILE}" "${WIN_BINARY}" "${WIN_BINARY}.sha256")"

download_jobs=()
go_verify_records=()
for spec in "${GO_PLATFORM_SPECS[@]}"; do
  IFS=: read -r platform binary_name target_os target_arch <<<"${spec}"
  checksum_name="${binary_name}.sha256"
  signature_name="${binary_name}-${RELEASE_TAG}.sig"
  metadata_name="${binary_name}-${RELEASE_TAG}.metadata.json"

  IFS=$'\t' read -r binary_url binary_size binary_digest < <(lookup_asset_info "${go_assets_table}" "${GO_REPO}" "${binary_name}" "${MAX_AGENT_BINARY_BYTES}")
  IFS=$'\t' read -r checksum_url checksum_size checksum_digest < <(lookup_asset_info "${go_assets_table}" "${GO_REPO}" "${checksum_name}" "${MAX_SMALL_ASSET_BYTES}")
  IFS=$'\t' read -r signature_url signature_size signature_digest < <(lookup_asset_info "${go_assets_table}" "${GO_REPO}" "${signature_name}" "${MAX_SMALL_ASSET_BYTES}")
  IFS=$'\t' read -r metadata_url metadata_size metadata_digest < <(lookup_asset_info "${go_assets_table}" "${GO_REPO}" "${metadata_name}" "${MAX_SMALL_ASSET_BYTES}")

  # Queue small verified assets ahead of large binaries so all 4 Go binaries
  # share the final parallel batch; verify-agent-release checks binary SHA-256
  # and size against --api-digest, --api-size, checksum, and signed metadata.
  download_jobs+=(
    "verified	${checksum_url}	${checksum_size}	${checksum_digest}	${STAGING_DIR}/${checksum_name}	${MAX_SMALL_ASSET_BYTES}"
    "verified	${signature_url}	${signature_size}	${signature_digest}	${STAGING_DIR}/${signature_name}	${MAX_SMALL_ASSET_BYTES}"
    "verified	${metadata_url}	${metadata_size}	${metadata_digest}	${STAGING_DIR}/${metadata_name}	${MAX_SMALL_ASSET_BYTES}"
  )
  go_verify_records+=("${platform}	${binary_name}	${target_os}	${target_arch}	${binary_url}	${binary_size}	${binary_digest}")
done

IFS=$'\t' read -r mac_url mac_size mac_digest < <(lookup_asset_info "${mac_assets_table}" "${MAC_REPO}" "${MAC_BINARY}" "${MAX_AGENT_BINARY_BYTES}")
IFS=$'\t' read -r mac_sum_url mac_sum_size mac_sum_digest < <(lookup_asset_info "${mac_assets_table}" "${MAC_REPO}" "${MAC_BINARY}.sha256" "${MAX_SMALL_ASSET_BYTES}")
IFS=$'\t' read -r win_url win_size win_digest < <(lookup_asset_info "${win_assets_table}" "${WIN_REPO}" "${WIN_BINARY}" "${MAX_AGENT_BINARY_BYTES}")
IFS=$'\t' read -r win_sum_url win_sum_size win_sum_digest < <(lookup_asset_info "${win_assets_table}" "${WIN_REPO}" "${WIN_BINARY}.sha256" "${MAX_SMALL_ASSET_BYTES}")

MAC_CHECKSUM_PATH="${STAGING_DIR}/${MAC_REPO##*/}-${MAC_BINARY}.sha256"
WIN_CHECKSUM_PATH="${STAGING_DIR}/${WIN_REPO##*/}-${WIN_BINARY}.sha256"
download_jobs+=(
  "verified	${mac_sum_url}	${mac_sum_size}	${mac_sum_digest}	${MAC_CHECKSUM_PATH}	${MAX_SMALL_ASSET_BYTES}"
  "verified	${win_sum_url}	${win_sum_size}	${win_sum_digest}	${WIN_CHECKSUM_PATH}	${MAX_SMALL_ASSET_BYTES}"
)
for record in "${go_verify_records[@]}"; do
  IFS=$'\t' read -r _ binary_name _ _ binary_url binary_size binary_digest <<<"${record}"
  download_jobs+=("raw	${binary_url}	${binary_size}	${binary_digest}	${STAGING_DIR}/${binary_name}	${MAX_AGENT_BINARY_BYTES}")
done

run_download_jobs

go_verified_jsonl="${STAGING_DIR}/go-verified.jsonl"
: >"${go_verified_jsonl}"
for record in "${go_verify_records[@]}"; do
  IFS=$'\t' read -r platform binary_name target_os target_arch binary_url binary_size binary_digest <<<"${record}"
  verified_metadata="$("${VERIFIER}" \
    --public-key-file "${TRUSTED_PUBLIC_KEY_COPY}" --binary "${STAGING_DIR}/${binary_name}" \
    --checksum "${STAGING_DIR}/${binary_name}.sha256" --signature "${STAGING_DIR}/${binary_name}-${RELEASE_TAG}.sig" \
    --metadata "${STAGING_DIR}/${binary_name}-${RELEASE_TAG}.metadata.json" --version "${RELEASE_TAG}" \
    --os "${target_os}" --arch "${target_arch}" --api-digest "${binary_digest}" --api-size "${binary_size}")"
  printf '{"platform":"%s","name":"%s","url":"%s","meta":%s}\n' \
    "${platform}" "${binary_name}" "${binary_url}" "${verified_metadata}" >>"${go_verified_jsonl}"
  echo "generate-agent-manifest: verified ${binary_name} checksum, metadata, and Ed25519 signature" >&2
done

GO_BINARIES_JSON="$(jq -sc 'map({key:.platform,value:{name:.name,sha256:.meta.sha256,size_bytes:.meta.size_bytes,url:.url,signature:.meta.signature}}) | from_entries' "${go_verified_jsonl}")"

build_native_entry() {
  local binary_name="$1" binary_url="$2" binary_size="$3" binary_digest="$4" checksum_path="$5" published_checksum
  published_checksum="$(read_single_checksum "${checksum_path}" "${binary_name}")"
  if [[ "sha256:${published_checksum}" != "${binary_digest}" ]]; then
    echo "generate-agent-manifest: ${binary_name} checksum does not match the GitHub asset digest" >&2
    return 1
  fi
  jq -cn --arg name "${binary_name}" --arg sha256 "${published_checksum}" \
    --argjson size_bytes "${binary_size}" --arg url "${binary_url}" \
    '{name:$name,sha256:$sha256,size_bytes:$size_bytes,url:$url}'
}

MAC_ENTRY="$(build_native_entry "${MAC_BINARY}" "${mac_url}" "${mac_size}" "${mac_digest}" "${MAC_CHECKSUM_PATH}")"
WIN_ENTRY="$(build_native_entry "${WIN_BINARY}" "${win_url}" "${win_size}" "${win_digest}" "${WIN_CHECKSUM_PATH}")"

GENERATED_AT="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"
jq -n \
  --arg generated_at "${GENERATED_AT}" --arg hub_version "${RELEASE_TAG}" \
  --arg go_repo "${GO_REPO}" --arg mac_repo "${MAC_REPO}" --arg win_repo "${WIN_REPO}" \
  --argjson go_binaries "${GO_BINARIES_JSON}" --argjson mac_entry "${MAC_ENTRY}" --argjson win_entry "${WIN_ENTRY}" \
  '{
    schema_version: 1,
    generated_at: $generated_at,
    hub_version: $hub_version,
    agents: {
      "labtether-agent": {version: $hub_version, repo: $go_repo, binaries: $go_binaries},
      "labtether-mac": {version: $hub_version, repo: $mac_repo, type: "metadata-only", binaries: {"darwin-universal": $mac_entry}},
      "labtether-win": {version: $hub_version, repo: $win_repo, type: "metadata-only", binaries: {"windows-x64": $win_entry}}
    }
  }' >"${STAGING_DIR}/agent-manifest.json"

jq -e '
  .schema_version == 1
  and (.agents["labtether-agent"].binaries | length == 4)
  and ([.agents["labtether-agent"].binaries[] | has("signature") and (.sha256 | length == 64)] | all)
  and (.agents["labtether-mac"].binaries["darwin-universal"].sha256 | length == 64)
  and (.agents["labtether-win"].binaries["windows-x64"].sha256 | length == 64)
' "${STAGING_DIR}/agent-manifest.json" >/dev/null

for spec in "${GO_PLATFORM_SPECS[@]}"; do
  IFS=: read -r _ binary_name _ _ <<<"${spec}"
  publish_file "${STAGING_DIR}/${binary_name}" "${binary_name}" 0755
done
publish_file "${STAGING_DIR}/agent-manifest.json" "agent-manifest.json" 0644

echo "generate-agent-manifest: verified manifest written to ${OUTPUT_DIR}/agent-manifest.json" >&2
