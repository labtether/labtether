#!/usr/bin/env bash
set -euo pipefail

# Writes sealed-candidate/docker-compose.v3.yml with digest-pinned default
# images so labtether.com/install.sh can verify every release compose file.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TEMPLATE="${COMPOSE_TEMPLATE:-${SCRIPT_DIR}/../../rust/deploy/docker-compose.v3.yml}"
OUT_FILE="${COMPOSE_OUT:-sealed-candidate/docker-compose.v3.yml}"

: "${VERSION:?VERSION is required}"
: "${REPO_LOWER:?REPO_LOWER is required}"
: "${IMAGE_DIGEST:?IMAGE_DIGEST is required}"

[[ "${VERSION}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] \
  || { echo "::error::Invalid VERSION: '${VERSION}'" >&2; exit 1; }
[[ "${IMAGE_DIGEST}" =~ ^sha256:[0-9a-f]{64}$ ]] \
  || { echo "::error::Invalid IMAGE_DIGEST: '${IMAGE_DIGEST}'" >&2; exit 1; }

repo="$(printf '%s' "${REPO_LOWER}" | tr '[:upper:]' '[:lower:]')"
pg_digest="${POSTGRES_IMAGE_DIGEST:-}"
if [[ -z "${pg_digest}" ]]; then
  pg_digest="$(docker buildx imagetools inspect postgres:19-alpine \
    --format '{{json .Manifest.Digest}}' | tr -d '"')"
fi
[[ "${pg_digest}" =~ ^sha256:[0-9a-f]{64}$ ]] \
  || { echo "::error::Invalid POSTGRES_IMAGE_DIGEST: '${pg_digest}'" >&2; exit 1; }

mkdir -p "$(dirname "${OUT_FILE}")"
python3 - "${TEMPLATE}" "${OUT_FILE}" "${repo}" "${VERSION}" "${IMAGE_DIGEST}" "${pg_digest}" <<'PY'
import re
import sys
from pathlib import Path

template, out_file, repo, version, hub_digest, pg_digest = sys.argv[1:7]
text = Path(template).read_text(encoding="utf-8")

pg_pat = re.compile(r"^(\s*image:\s*\$\{POSTGRES_IMAGE:-)postgres:19-alpine(\})\s*$", re.M)
text, pg_count = pg_pat.subn(rf"\1postgres:19-alpine@{pg_digest}\2", text)
if pg_count != 1:
    raise SystemExit(f"Expected 1 postgres:19-alpine default in {template}, replaced {pg_count}")

hub_pat = re.compile(
    r"^(\s*image:\s*\$\{LABTETHER_HUB_IMAGE:-)ghcr\.io/labtether/labtether:[^}\s]+(\})\s*$",
    re.M,
)
text, hub_count = hub_pat.subn(rf"\1ghcr.io/{repo}:{version}@{hub_digest}\2", text)
if hub_count != 1:
    raise SystemExit(f"Expected 1 LABTETHER_HUB_IMAGE default in {template}, replaced {hub_count}")

Path(out_file).write_text(text, encoding="utf-8")
PY
