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
apt() {
  sudo -n env DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1 \
    timeout "${LIMIT:-600}" apt-get -qq \
    -o Acquire::Languages=none -o Acquire::Retries=3 \
    -o Acquire::http::Timeout=10 -o Acquire::https::Timeout=10 "$@"
}

# Fetching the lists once held a release for two minutes. Everything here comes from Ubuntu, so
# leave out the servers of other companies and give up early. Ask all when that is not enough.
ubuntu_list=/etc/apt/sources.list.d/ubuntu.sources
if [[ -f "${ubuntu_list}" ]] &&
  LIMIT=45 apt update -o "Dir::Etc::sourcelist=${ubuntu_list}" -o Dir::Etc::sourceparts=- &&
  apt install -y --no-install-recommends "${missing[@]}"; then
  exit 0
fi
echo "Ubuntu's own package list was not enough; asking every server."
apt update
apt install -y --no-install-recommends "${missing[@]}"
