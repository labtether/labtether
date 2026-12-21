#!/usr/bin/env bash
set -euo pipefail

# Installs only Debian/Ubuntu packages that are not already installed, avoiding
# redundant apt-get update/install calls and /usr/lib mtime churn.
if [[ $# -eq 0 ]]; then
  exit 0
fi

missing=()
for pkg in "$@"; do
  status_line="$(dpkg-query -W -f='${Status}' "${pkg}" 2>/dev/null || true)"
  if [[ "${status_line}" != "install ok installed" ]]; then
    missing+=("${pkg}")
  fi
done

if [[ ${#missing[@]} -eq 0 ]]; then
  echo "All requested packages are already installed."
  exit 0
fi

echo "Installing missing packages: ${missing[*]}"
sudo -n env DEBIAN_FRONTEND=noninteractive apt-get update -qq -o Acquire::Languages=none
sudo -n env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends "${missing[@]}"
