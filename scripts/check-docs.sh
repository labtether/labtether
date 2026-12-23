#!/usr/bin/env bash
set -euo pipefail

ROOT="$(git rev-parse --show-toplevel)"
cd "$ROOT"

MARKDOWNLINT_VERSION="0.14.0"
MARKDOWNLINT_CACHE="${XDG_CACHE_HOME:-${HOME}/.cache}/labtether/markdownlint-cli2-${MARKDOWNLINT_VERSION}"
MARKDOWNLINT_BIN="${MARKDOWNLINT_CACHE}/node_modules/.bin/markdownlint-cli2"

echo "Running markdown lint..."
if command -v markdownlint-cli2 >/dev/null 2>&1; then
  markdownlint_cmd=(markdownlint-cli2)
elif [[ -x "${MARKDOWNLINT_BIN}" ]]; then
  markdownlint_cmd=("${MARKDOWNLINT_BIN}")
else
  mkdir -p "${MARKDOWNLINT_CACHE}"
  npm --prefix "${MARKDOWNLINT_CACHE}" install --no-save --no-audit --no-fund \
    "markdownlint-cli2@${MARKDOWNLINT_VERSION}"
  markdownlint_cmd=("${MARKDOWNLINT_BIN}")
fi
"${markdownlint_cmd[@]}" \
  "README.md" \
  "AGENTS.md" \
  "CONTRIBUTING.md" \
  "docs/SECURITY.md" \
  "docs/agent-release-signing.md" \
  "docs/README.md" \
  "docs/design.md" \
  "rust/README.md" \
  "rust/docs/**/*.md"

echo "Running docs link checks..."
"$ROOT/scripts/check-doc-links.sh"

echo "Docs checks passed."
