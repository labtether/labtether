#!/usr/bin/env bash
set -euo pipefail

# Evaluates policy invariants and emits affected Rust crate outputs for GITHUB_OUTPUT.
if [[ "${RUST_CHANGED:-false}" != "true" ]]; then
  cat >> "${GITHUB_OUTPUT}" <<'EOF'
run_headless=false
run_gpui=false
run_postgres=false
run_mobile_bindings=false
run_macos=false
run_windows=false
headless_packages=
gpui_packages=
EOF
  exit 0
fi

cargo xtask check-policy
out_tmp="${RUNNER_TEMP}/affected.out"
: > "${out_tmp}"
if [[ "${FULL_MODE:-false}" == "true" || "${CACHE_REFRESH:-false}" == "true" || -z "${BASE_SHA:-}" || "${BASE_SHA}" =~ ^0+$ ]]; then
  cargo xtask affected --all --github-output "${out_tmp}"
else
  cargo xtask affected --base "${BASE_SHA}" --head "${GITHUB_SHA}" --github-output "${out_tmp}"
fi

if [[ "${CACHE_REFRESH:-false}" == "true" ]]; then
  sed -E -i \
    -e 's/^run_macos=.*/run_macos=false/' \
    -e 's/^run_windows=.*/run_windows=false/' \
    -e 's/^run_postgres=.*/run_postgres=false/' \
    "${out_tmp}"
fi
cat "${out_tmp}" >> "${GITHUB_OUTPUT}"
