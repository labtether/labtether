#!/usr/bin/env bash
set -euo pipefail

# Packs the app of the agent for its first start on a computer: the app, and the folder `setup`
# with the installer, the agent and the screen helper that the app installs. The same commands
# run for an unsigned release and, in the signing jobs, with the signed programs.
#
#   pack-linux <programs> <out>     .deb and .rpm. ARCH is amd64 or arm64
#   pack-macos <programs> <out>     .dmg, and the .tar.gz that updates download. IDENTITY signs
#                                   it, and LT_NOTARY_KEY lets Apple check it
#   pack-windows <programs> <out>   the installer
#   smoke <dist>                    looks at all packages of a release

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
FILES="${ROOT}/rust/apps/labtether-agent-app/packaging"
POLICY="${ROOT}/rust/apps/labtether-agent-app/linux/com.labtether.agent.policy"
MAC_APP="LabTether Agent.app"
: "${VERSION:?the version of the release}"
PLAIN="${VERSION#v}"

fail() {
  echo "::error::$1" >&2
  exit 1
}

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$@"; else /usr/bin/shasum -a 256 "$@"; fi
}

make_stage() {
  STAGE="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/agent-app.XXXXXX")"
  trap 'rm -rf "${STAGE}"' EXIT
}

# make_setup <programs> <folder> <installer> <program>...
# The installer takes the programs from this folder and checks them against the sums.
make_setup() {
  local from="$1" to="$2" installer="$3" program
  shift 3
  mkdir -p "${to}"
  cp "${ROOT}/rust/deploy/${installer}" "${to}/"
  for program in "$@"; do
    [[ -f "${from}/${program}" && ! -L "${from}/${program}" ]] || fail "${from} has no ${program}."
    cp "${from}/${program}" "${to}/"
  done
  chmod 0755 "${to}"/*
  (cd "${to}" && sha256 "$@" > SHA256SUMS && chmod 0644 SHA256SUMS)
}

cmd_pack_linux() {
  local bin out tree lib rpm_arch rpm_top package
  bin="$(cd "$1" && pwd)"
  mkdir -p "$2"
  out="$(cd "$2" && pwd)"
  case "${ARCH:?amd64 or arm64}" in
    amd64) rpm_arch=x86_64 ;;
    arm64) rpm_arch=aarch64 ;;
    *) fail "There is no Linux package for ${ARCH}." ;;
  esac
  make_stage
  tree="${STAGE}/tree" lib="${STAGE}/tree/usr/lib/labtether-agent" rpm_top="${STAGE}/rpm"
  umask 022
  make_setup "${bin}" "${lib}/setup" install-agent.sh labtether-agent-rs labtether-screen-helper
  install -m 0755 "${bin}/labtether-agent-app" "${lib}/labtether-agent-app"
  # The installer puts a copy beside the agent, and updates replace that copy.
  ln -s ../labtether-agent-app "${lib}/setup/labtether-agent-app"
  (cd "${lib}/setup" && sha256 labtether-agent-app >> SHA256SUMS)
  install -D -m 0755 "${FILES}/linux/labtether-agent-app.sh" "${tree}/usr/bin/labtether-agent-app"
  install -D -m 0644 "${FILES}/linux/com.labtether.agent.app.desktop" \
    "${tree}/usr/share/applications/com.labtether.agent.app.desktop"
  install -D -m 0644 "${FILES}/linux/autostart.desktop" \
    "${tree}/etc/xdg/autostart/com.labtether.agent.app.desktop"
  install -D -m 0644 "${ROOT}/.github/logo.svg" \
    "${tree}/usr/share/icons/hicolor/scalable/apps/com.labtether.agent.app.svg"
  install -D -m 0644 "${POLICY}" "${tree}/usr/share/polkit-1/actions/com.labtether.agent.policy"

  # With `~` a release candidate is older than the release, for both package managers.
  sed -e "s|@VERSION@|${PLAIN/-/\~}|; s|@TREE@|${tree}|" \
    -e "/@BEFORE_REMOVAL@/{r ${FILES}/linux/before-removal.sh" -e 'd;}' \
    "${FILES}/linux/package.spec" > "${STAGE}/package.spec"
  rpmbuild --define "_topdir ${rpm_top}" --target "${rpm_arch}" --quiet -bb "${STAGE}/package.spec"
  package="$(find "${rpm_top}/RPMS" -name '*.rpm')"
  cp "${package}" "${out}/labtether-agent-app-${PLAIN}-1.${rpm_arch}.rpm"

  mkdir "${tree}/DEBIAN"
  sed "s|@VERSION@|${PLAIN/-/\~}|; s|@ARCH@|${ARCH}|; s|@KB@|$(du -sk "${tree}" | cut -f1)|" \
    "${FILES}/linux/control" > "${tree}/DEBIAN/control"
  echo /etc/xdg/autostart/com.labtether.agent.app.desktop > "${tree}/DEBIAN/conffiles"
  install -m 0755 "${FILES}/linux/before-removal.sh" "${tree}/DEBIAN/prerm"
  dpkg-deb -Z zstd -z 19 --root-owner-group --build \
    "${tree}" "${out}/labtether-agent-app_${PLAIN}_${ARCH}.deb"
}

mac_sign() {
  # Without an identity the signature names nobody, and Apple's clock is not asked.
  local clock=--timestamp
  [[ -n "${IDENTITY:-}" ]] || clock=--timestamp=none
  codesign --force "${clock}" --sign "${IDENTITY:--}" "$@"
}

mac_notarize() {
  xcrun notarytool submit "$1" --key "${LT_NOTARY_KEY}" --key-id "${APPLE_API_KEY}" \
    --issuer "${APPLE_API_ISSUER}" --wait
}

cmd_pack_macos() {
  local bin out app dmg
  bin="$(cd "$1" && pwd)"
  mkdir -p "$2"
  out="$(cd "$2" && pwd)"
  make_stage
  umask 022
  app="${STAGE}/dmg/${MAC_APP}" dmg="${out}/LabTether-Agent-${PLAIN}-darwin-universal.dmg"
  mkdir -p "${app}/Contents/MacOS" "${app}/Contents/Resources"
  sed "s|@VERSION@|${PLAIN}|" "${FILES}/macos/Info.plist" > "${app}/Contents/Info.plist"
  cp "${FILES}/macos/LabTetherAgent.icns" "${app}/Contents/Resources/"
  make_setup "${bin}" "${app}/Contents/Resources/setup" install-agent.sh \
    labtether-agent-rs labtether-screen-helper
  install -m 0755 "${bin}/labtether-agent-app" "${app}/Contents/MacOS/labtether-agent-app"
  # The two programs in `setup` have their signatures. This one goes over the whole folder.
  mac_sign --options runtime --entitlements "${FILES}/macos/entitlements.plist" "${app}"
  codesign --verify --deep --strict "${app}"
  if [[ -n "${LT_NOTARY_KEY:-}" ]]; then
    ditto -c -k --keepParent "${app}" "${STAGE}/app.zip"
    mac_notarize "${STAGE}/app.zip"
    xcrun stapler staple "${app}"
    xcrun stapler validate "${app}"
  fi
  # The agent unpacks this itself: plain entries, and nothing that only a Mac can read.
  COPYFILE_DISABLE=1 tar -C "${STAGE}/dmg" --format ustar --no-xattrs --uid 0 --gid 0 \
    -czf "${out}/labtether-agent-app.tar.gz" "${MAC_APP}"
  ln -s /Applications "${STAGE}/dmg/Applications"
  hdiutil create -volname "LabTether Agent" -srcfolder "${STAGE}/dmg" -ov -format UDZO "${dmg}"
  mac_sign "${dmg}"
  if [[ -n "${LT_NOTARY_KEY:-}" ]]; then
    mac_notarize "${dmg}"
    xcrun stapler staple "${dmg}"
    xcrun stapler validate "${dmg}"
  fi
}

ensure_makensis() {
  command -v makensis >/dev/null 2>&1 && return
  if [[ "$(uname -s)" == Linux ]]; then
    "${ROOT}/scripts/ci/apt-install-missing.sh" nsis
  else
    [[ -x '/c/Program Files (x86)/NSIS/makensis.exe' ]] || choco install -y --no-progress nsis
    export PATH="/c/Program Files (x86)/NSIS:${PATH}"
  fi
}

cmd_pack_windows() {
  local bin out icon script
  bin="$(cd "$1" && pwd)"
  mkdir -p "$2"
  out="$(cd "$2" && pwd)"
  ensure_makensis
  make_stage
  make_setup "${bin}" "${STAGE}/setup" install-agent.ps1 \
    labtether-agent-rs.exe labtether-screen-helper.exe
  cp "${bin}/labtether-agent-app.exe" "${STAGE}/"
  icon="${ROOT}/rust/apps/labtether-desktop/windows/labtether.ico"
  script="${FILES}/windows/installer.nsi"
  if command -v cygpath >/dev/null 2>&1; then
    icon="$(cygpath -w "${icon}")" script="$(cygpath -w "${script}")"
  fi
  (cd "${STAGE}" && makensis -V2 -WX -NOCD "-DVERSION=${PLAIN}" "-DICON=${icon}" "${script}")
  cp "${STAGE}/LabTether-Agent-${PLAIN}-windows-x64-setup.exe" "${out}/"
}

# check_setup <folder> <programs>
# What the installer would check, and the same programs as in the release.
check_setup() {
  local folder="$1" from="$2" program
  (cd "${folder}" && sha256sum --check --strict --quiet SHA256SUMS)
  for program in labtether-agent-rs labtether-screen-helper; do
    cmp "${folder}/${program}" "${from}/${program}" || fail "${folder} has another ${program}."
  done
  [[ -x "${folder}/install-agent.sh" ]] || fail "${folder} has no installer."
}

cmd_smoke() {
  local dist="$1" arch dir mac win app
  make_stage
  for arch in amd64 arm64; do
    dir="${dist}/rust-linux-${arch}"
    compgen -G "${dir}/labtether-agent-app-${PLAIN}-1.*.rpm" >/dev/null || fail "No .rpm for ${arch}."
    dpkg-deb -x "${dir}/labtether-agent-app_${PLAIN}_${arch}.deb" "${STAGE}/${arch}"
    check_setup "${STAGE}/${arch}/usr/lib/labtether-agent/setup" "${dir}"
    chmod +x "${dir}/labtether-agent-app"
    xtask smoke-desktop --binary "${dir}/labtether-agent-app" --bundle-dir "${dir}" --platform linux
  done
  app="${STAGE}/amd64/usr/lib/labtether-agent/labtether-agent-app"
  [[ "$("${app}" --version)" == *"${PLAIN}" ]] \
    || fail "The Linux app does not say that it is ${PLAIN}."
  mac="${dist}/rust-darwin-universal"
  [[ -d "${mac}-signed" ]] && mac="${mac}-signed"
  test -f "${mac}/LabTether-Agent-${PLAIN}-darwin-universal.dmg"
  tar -C "${STAGE}" -xzf "${mac}/labtether-agent-app.tar.gz"
  app="${STAGE}/${MAC_APP}/Contents"
  check_setup "${app}/Resources/setup" "${mac}"
  grep -qF "<string>${PLAIN}</string>" "${app}/Info.plist" || fail "The Mac app has another version."
  xtask smoke-desktop --binary "${app}/MacOS/labtether-agent-app" --bundle-dir "${app}" --platform macos
  win="${dist}/rust-windows-desktop"
  [[ -d "${dist}/rust-windows-signed" ]] && win="${dist}/rust-windows-signed"
  xtask smoke-desktop --binary "${win}/labtether-agent-app.exe" --bundle-dir "${win}" --platform windows
  compgen -G "${dist}/rust-windows-*/LabTether-Agent-${PLAIN}-windows-x64-setup.exe" >/dev/null \
    || fail "There is no Windows installer for the app of the agent."
  echo "PASS  the packages of the agent app"
}

case "${1:-}" in
  pack-linux) cmd_pack_linux "$2" "$3" ;;
  pack-macos) cmd_pack_macos "$2" "$3" ;;
  pack-windows) cmd_pack_windows "$2" "$3" ;;
  smoke) cmd_smoke "$2" ;;
  *)
    echo "usage: $0 {pack-linux|pack-macos|pack-windows} <programs> <out> | smoke <dist>" >&2
    exit 2
    ;;
esac
