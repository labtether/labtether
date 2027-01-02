#!/usr/bin/env bash
set -euo pipefail

# Helper subcommands for .github/workflows/rc.yml so the workflow stays under
# the 500-code-line limit and shares prebuilt binaries across Docker, smoke,
# and seal jobs with real Linux/macOS packaging.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

assert_sha256_digest() {
  local value="$1" label="$2"
  if [[ ! "${value}" =~ ^sha256:[0-9a-f]{64}$ ]]; then
    echo "::error::Invalid ${label} digest: '${value}'" >&2
    exit 1
  fi
}

cmd_install_linux_release_deps() {
  local url expected_sha tool curl_pid
  mkdir -p "${RUNNER_TEMP}/tools"
  case "${ARCH}" in
    amd64)
      url="https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage"
      expected_sha="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
      ;;
    arm64)
      url="https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-aarch64.AppImage"
      expected_sha="f0837e7448a0c1e4e650a93bb3e85802546e60654ef287576f46c71c126a9158"
      ;;
    *)
      echo "::error::Unsupported Linux arch: ${ARCH}" >&2
      exit 1
      ;;
  esac
  tool="${RUNNER_TEMP}/tools/appimagetool"
  curl -fsSL "${url}" -o "${tool}" &
  curl_pid=$!
  "${SCRIPT_DIR}/apt-install-missing.sh" \
    mold pkg-config zstd rpm cpio file \
    libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libxcb1-dev \
    libfontconfig1-dev libvulkan-dev
  wait "${curl_pid}"
  echo "${expected_sha}  ${tool}" | sha256sum -c -
  chmod 0755 "${tool}"
  echo "APPIMAGETOOL=${tool}" >> "${GITHUB_ENV}"
}

# Runs twice in a release: `compile-linux` without the pages for the browser, which another job
# builds at the same time, then `build-linux` with them. Only the small crate of the Hub program
# holds the pages, so the second run compiles that one alone.
cmd_compile_linux() {
  export "${RUSTFLAGS_VAR}=-C link-arg=-fuse-ld=mold"
  export LABTETHER_AGENT_VERSION="${VERSION}" LABTETHER_DESKTOP_VERSION="${VERSION}" \
    LABTETHER_HUB_VERSION="${VERSION}" LABTETHER_CLI_VERSION="${VERSION}"
  (
    unset GITHUB_ENV GITHUB_PATH GITHUB_OUTPUT GITHUB_STATE GITHUB_STEP_SUMMARY \
      GITHUB_ARTIFACTS GITHUB_ARTIFACTS_LIST
    cargo build --locked --release \
      -p labtether-hub-rs -p labtether-agent-rs -p labtether-agent-screen \
      -p labtether-cli-rs -p labtether-desktop -p labtether-agent-app
  )
}

cmd_build_linux() {
  local out pkg_stage deb_stage appdir rpm_topdir appimage_arch clean_ver
  clean_ver="${VERSION#v}"
  : "${LABTETHER_WEB_DIR:?the folder with the pages for the browser}"
  cmd_compile_linux
  if [[ -n "${RUSTC_WRAPPER:-}" ]]; then
    "${RUSTC_WRAPPER}" --show-stats || true
  fi
  out="../dist/linux-${ARCH}"
  pkg_stage="${RUNNER_TEMP}/linux-pkg-stage-${ARCH}"
  rm -rf "${out}" "${pkg_stage}"
  mkdir -p "${out}" "${pkg_stage}"
  cp target/release/labtether-hub-rs target/release/labtether-agent-rs \
     target/release/labtether-screen-helper target/release/labtether-cli-rs \
     target/release/labtether-desktop target/release/labtether-agent-app "${out}/"
  cargo xtask pack-linux --version "${VERSION}" --arch "${ARCH}" \
    --binary "${out}/labtether-desktop" --icon ../.github/logo.svg --out-dir "${pkg_stage}"

  deb_stage="${pkg_stage}/deb-${clean_ver}-${ARCH}"
  dpkg-deb -Z zstd -z 19 --root-owner-group --build \
    "${deb_stage}" "${out}/labtether-desktop_${clean_ver}_${ARCH}.deb"

  appdir="${pkg_stage}/LabTether-${clean_ver}-${ARCH}.AppDir"
  appimage_arch="x86_64"
  [[ "${ARCH}" == "arm64" ]] && appimage_arch="aarch64"
  APPIMAGE_EXTRACT_AND_RUN=1 ARCH="${appimage_arch}" "${APPIMAGETOOL}" \
    "${appdir}" "${out}/LabTether-${clean_ver}-linux-${ARCH}.AppImage"

  rpm_topdir="${RUNNER_TEMP}/rpmbuild-${ARCH}"
  rm -rf "${rpm_topdir}"
  mkdir -p "${rpm_topdir}"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
  cp "${out}/labtether-desktop" "${rpm_topdir}/SOURCES/labtether-desktop"
  cp "${deb_stage}/usr/share/applications/labtether.desktop" "${rpm_topdir}/SOURCES/labtether.desktop"
  rpmbuild --define "_topdir ${rpm_topdir}" --define "_build_id_links none" \
    -bb "${pkg_stage}/labtether-desktop.spec"
  cp "${rpm_topdir}"/RPMS/*/*.rpm "${out}/"

  cargo xtask smoke-desktop --binary "${out}/labtether-desktop" \
    --bundle-dir "${out}" --platform linux --expected-version "${VERSION}" --exec-version
  rm -rf "${pkg_stage}" "${rpm_topdir}"
  "${SCRIPT_DIR}/agent-app-release.sh" pack-linux "${out}" "${out}"
}

MAC_PROGRAMS=(labtether-agent-rs labtether-screen-helper labtether-cli-rs labtether-desktop labtether-agent-app)

# Builds the programs for one processor type. TARGET names it.
cmd_build_macos_arch() {
  local bin out
  (
    unset GITHUB_ENV GITHUB_PATH GITHUB_OUTPUT GITHUB_STATE GITHUB_STEP_SUMMARY \
      GITHUB_ARTIFACTS GITHUB_ARTIFACTS_LIST
    cargo build --locked --release --target "${TARGET}" \
      -p labtether-agent-rs -p labtether-agent-screen -p labtether-cli-rs -p labtether-desktop \
      -p labtether-agent-app
  )
  if [[ -n "${RUSTC_WRAPPER:-}" ]]; then
    "${RUSTC_WRAPPER}" --show-stats || true
  fi
  out="../dist/macos-${TARGET}"
  rm -rf "${out}"
  mkdir -p "${out}"
  for bin in "${MAC_PROGRAMS[@]}"; do
    cp "target/${TARGET}/release/${bin}" "${out}/"
  done
}

# Joins the programs of both processor types and packs the app.
cmd_pack_macos() {
  local out bin stage clean_ver tar_tmp agent_sha screen_helper_sha cli_sha desktop_sha agent_app_sha
  clean_ver="${VERSION#v}"
  if ! command -v zstd >/dev/null 2>&1; then
    brew install zstd
  fi
  out="../dist/darwin-universal"
  stage="${RUNNER_TEMP}/mac-stage"
  rm -rf "${out}" "${stage}"
  mkdir -p "${out}" "${stage}"
  for bin in "${MAC_PROGRAMS[@]}"; do
    lipo -create "../dist/macos-aarch64-apple-darwin/${bin}" \
      "../dist/macos-x86_64-apple-darwin/${bin}" -output "${out}/${bin}"
    lipo "${out}/${bin}" -verify_arch arm64 x86_64
    chmod 0755 "${out}/${bin}"
  done
  cargo xtask pack-macos --version "${VERSION}" \
    --binary "${out}/labtether-desktop" --out-dir "${stage}"
  hdiutil create -volname "LabTether ${VERSION}" -srcfolder "${stage}/LabTether.app" \
    -ov -format UDZO "${out}/LabTether-${clean_ver}-darwin-universal.dmg"
  tar_tmp="${RUNNER_TEMP}/LabTether-${clean_ver}-darwin-universal.app.tar"
  COPYFILE_DISABLE=1 tar -C "${stage}" -cf "${tar_tmp}" LabTether.app
  zstd -19 --long=26 -T0 --check -f "${tar_tmp}" \
    -o "${out}/LabTether-${clean_ver}-darwin-universal.app.tar.zst"
  rm -f "${tar_tmp}"
  cp "${stage}/entitlements.plist" "${out}/entitlements.plist"
  agent_sha="$(shasum -a 256 "${out}/labtether-agent-rs" | awk '{print $1}')"
  screen_helper_sha="$(shasum -a 256 "${out}/labtether-screen-helper" | awk '{print $1}')"
  cli_sha="$(shasum -a 256 "${out}/labtether-cli-rs" | awk '{print $1}')"
  desktop_sha="$(shasum -a 256 "${out}/labtether-desktop" | awk '{print $1}')"
  agent_app_sha="$(shasum -a 256 "${out}/labtether-agent-app" | awk '{print $1}')"
  rm -rf "${stage}"
  # The signing job packs it once more, with the signed programs.
  "${SCRIPT_DIR}/agent-app-release.sh" pack-macos "${out}" "${out}"
  if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    {
      echo "agent_app_sha256=${agent_app_sha}"
      echo "agent_sha256=${agent_sha}"
      echo "screen_helper_sha256=${screen_helper_sha}"
      echo "cli_sha256=${cli_sha}"
      echo "desktop_sha256=${desktop_sha}"
    } >> "${GITHUB_OUTPUT}"
  fi
}

cmd_build_ios_xcframework() {
  (
    unset GITHUB_ENV GITHUB_PATH GITHUB_OUTPUT GITHUB_STATE GITHUB_STEP_SUMMARY \
      GITHUB_ARTIFACTS GITHUB_ARTIFACTS_LIST
    cargo xtask build-ios-xcframework --out-dir ../dist/ios-xcframework
  )
  if [[ -n "${RUSTC_WRAPPER:-}" ]]; then
    "${RUSTC_WRAPPER}" --show-stats || true
  fi
}

cmd_build_windows_desktop() {
  local sysroot host_triple rust_lld out setup
  sysroot="$(rustc --print sysroot | tr -d '\r')"
  host_triple="$(rustc -vV | sed -n 's/^host: //p' | tr -d '\r')"
  rust_lld="${sysroot}/lib/rustlib/${host_triple}/bin/rust-lld.exe"
  if [[ -f "${rust_lld}" ]]; then
    command -v cygpath >/dev/null 2>&1 && rust_lld="$(cygpath -w "${rust_lld}")"
    export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="${rust_lld}"
  fi
  (
    unset GITHUB_ENV GITHUB_PATH GITHUB_OUTPUT GITHUB_STATE GITHUB_STEP_SUMMARY \
      GITHUB_ARTIFACTS GITHUB_ARTIFACTS_LIST
    cargo build --locked --release -p labtether-desktop -p labtether-agent-app
  )
  [[ -n "${RUSTC_WRAPPER:-}" ]] && "${RUSTC_WRAPPER}" --show-stats || true
  out="../dist/windows-desktop"
  rm -rf "${out}"
  mkdir -p "${out}"
  cp target/release/labtether-desktop.exe target/release/labtether-agent-app.exe "${out}/"
  cargo xtask pack-windows --version "${VERSION}" --bin-dir "${out}" --out-dir "${out}"
  if ! command -v makensis >/dev/null 2>&1; then
    [[ -x '/c/Program Files (x86)/NSIS/makensis.exe' ]] || choco install -y --no-progress nsis
    export PATH="/c/Program Files (x86)/NSIS:${PATH}"
  fi
  (cd "${out}" && makensis labtether-desktop.nsi)
  setup="$(find "${out}" -maxdepth 1 -name '*-setup.exe' -print -quit)"
  test -n "${setup}"
  if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    {
      echo "desktop_sha256=$(sha256sum "${out}/labtether-desktop.exe" | awk '{print $1}')"
      echo "agent_app_sha256=$(sha256sum "${out}/labtether-agent-app.exe" | awk '{print $1}')"
      echo "installer_sha256=$(sha256sum "${setup}" | awk '{print $1}')"
    } >> "${GITHUB_OUTPUT}"
  fi
}

cmd_clone_ssign() {
  local root
  root="${RUNNER_TEMP}/ssign"
  mkdir -p "${root}/no-hooks" "${root}/bin"
  git -c core.hooksPath="${root}/no-hooks" clone --quiet --no-checkout \
    https://github.com/Le-Syl21/ssign.git "${root}/src"
  git -C "${root}/src" -c core.hooksPath="${root}/no-hooks" checkout --quiet "${SSIGN_COMMIT}"
  [[ "$(git -C "${root}/src" rev-parse HEAD)" == "${SSIGN_COMMIT}" ]]
}

cmd_build_ssign() {
  local root win_target ver
  rustup update stable --no-self-update
  root="${RUNNER_TEMP}/ssign"
  win_target="${root}/target"
  command -v cygpath >/dev/null 2>&1 && win_target="$(cygpath -w "${win_target}")"
  (
    unset GITHUB_ENV GITHUB_PATH GITHUB_OUTPUT GITHUB_STATE GITHUB_STEP_SUMMARY \
      GITHUB_ARTIFACTS GITHUB_ARTIFACTS_LIST
    cd "${root}/src"
    CARGO_TARGET_DIR="${win_target}" cargo build --locked --release -p ssign --bin ssign
  )
  cp "${root}/target/release/ssign.exe" "${root}/bin/ssign.exe"
  ver="$("${root}/bin/ssign.exe" --version | tr -d '\r')"
  [[ "${ver}" == "ssign ${SSIGN_VERSION}" ]]
  echo "ssign_sha256=$(sha256sum "${root}/bin/ssign.exe" | awk '{print $1}')" >> "${GITHUB_OUTPUT}"
}

cmd_docker_build() {
  local repo image digest
  repo="$(echo "${REPO_LOWER}" | tr '[:upper:]' '[:lower:]')"
  image="ghcr.io/${repo}"
  mkdir -p "dist/docker-digest-${ARCH}"
  test -f prebuilt-bin/labtether-hub-rs
  chmod 0755 prebuilt-bin/labtether-hub-rs

  if [[ "${PUSH_DOCKER}" == "true" ]]; then
    echo "${GH_TOKEN}" | docker login ghcr.io -u "${GITHUB_ACTOR}" --password-stdin
    docker buildx create --name lt-builder --driver docker-container --use
    docker buildx build -f rust/deploy/Dockerfile.hub \
      --build-arg HUB_BINARY_STAGE=prebuilt \
      --build-arg LABTETHER_VERSION="${VERSION}" \
      --build-arg LABTETHER_REVISION="${GIT_SHA}" \
      --build-context hub-binary-files=prebuilt-bin \
      --cache-from "type=registry,ref=${image}:buildcache-${ARCH}" \
      --cache-to "type=registry,ref=${image}:buildcache-${ARCH},mode=max,ignore-error=true" \
      --provenance=false --sbom=false \
      -t "${image}:rc-${VERSION}-${ARCH}" \
      --metadata-file "${RUNNER_TEMP}/docker-meta.json" \
      --push rust
    digest="$(jq -r '."containerimage.digest"' "${RUNNER_TEMP}/docker-meta.json")"
    assert_sha256_digest "${digest}" "docker-${ARCH}"
    printf '%s\n' "${digest}" > "dist/docker-digest-${ARCH}/digest.txt"
  elif [[ "${ARCH}" == "amd64" ]]; then
    docker buildx build --load -f rust/deploy/Dockerfile.hub \
      --build-arg HUB_BINARY_STAGE=prebuilt \
      --build-arg LABTETHER_VERSION="${VERSION}" \
      --build-arg LABTETHER_REVISION="${GIT_SHA}" \
      --build-context hub-binary-files=prebuilt-bin \
      -t "labtether-hub-rs:rc-${VERSION}" rust
    mkdir -p dist/docker
    docker save "labtether-hub-rs:rc-${VERSION}" -o dist/docker/hub-amd64.tar
    digest="sha256:$(sha256sum dist/docker/hub-amd64.tar | awk '{print $1}')"
    assert_sha256_digest "${digest}" "docker-local-amd64"
    printf '%s\n' "${digest}" > dist/docker-digest-amd64/digest.txt
  fi
}

cmd_docker_manifest() {
  local repo image amd64_digest arm64_digest digest
  repo="$(echo "${REPO_LOWER}" | tr '[:upper:]' '[:lower:]')"
  image="ghcr.io/${repo}"

  if [[ "${PUSH_DOCKER}" == "true" ]]; then
    amd64_digest="$(tr -d '[:space:]' < dist/docker-digest-amd64/digest.txt)"
    arm64_digest="$(tr -d '[:space:]' < dist/docker-digest-arm64/digest.txt)"
    assert_sha256_digest "${amd64_digest}" "docker-amd64"
    assert_sha256_digest "${arm64_digest}" "docker-arm64"
    echo "${GH_TOKEN}" | docker login ghcr.io -u "${GITHUB_ACTOR}" --password-stdin
    docker buildx imagetools create -t "${image}:rc-${VERSION}" \
      "${image}@${amd64_digest}" "${image}@${arm64_digest}"
    digest="$(docker buildx imagetools inspect "${image}:rc-${VERSION}" \
      --format '{{json .Manifest.Digest}}' | tr -d '"')"
    assert_sha256_digest "${digest}" "docker-manifest"
    echo "image_ref=${image}@${digest}" >> "${GITHUB_OUTPUT}"
    echo "image_digest=${digest}" >> "${GITHUB_OUTPUT}"
  else
    digest="$(tr -d '[:space:]' < dist/docker-digest-amd64/digest.txt)"
    assert_sha256_digest "${digest}" "docker-local-amd64"
    echo "image_ref=labtether-hub-rs:rc-${VERSION}" >> "${GITHUB_OUTPUT}"
    echo "image_digest=${digest}" >> "${GITHUB_OUTPUT}"
  fi
}

cmd_smoke_docker_prep() {
  if [[ "${PUSH_DOCKER}" == "true" ]]; then
    echo "${GH_TOKEN}" | docker login ghcr.io -u "${GITHUB_ACTOR}" --password-stdin
    docker pull "${IMAGE_REF}"
  else
    docker load -i dist/docker/hub-amd64.tar
  fi
}

cmd_smoke_desktop() {
  local clean_ver mac_dir win_dir
  clean_ver="${VERSION#v}"
  "${SCRIPT_DIR}/apt-install-missing.sh" libxkbcommon0 libxkbcommon-x11-0
  chmod +x dist/rust-linux-amd64/labtether-desktop dist/rust-linux-arm64/labtether-desktop
  xtask smoke-desktop --binary dist/rust-linux-amd64/labtether-desktop \
    --bundle-dir dist/rust-linux-amd64 --platform linux --expected-version "${VERSION}" --exec-version
  xtask smoke-desktop --binary dist/rust-linux-arm64/labtether-desktop \
    --bundle-dir dist/rust-linux-arm64 --platform linux
  for arch in amd64 arm64; do
    test -f "dist/rust-linux-${arch}/labtether-desktop_${clean_ver}_${arch}.deb"
    test -f "dist/rust-linux-${arch}/LabTether-${clean_ver}-linux-${arch}.AppImage"
    compgen -G "dist/rust-linux-${arch}/labtether-desktop-*.rpm" >/dev/null
  done
  mac_dir="dist/rust-darwin-universal"
  [[ -d dist/rust-darwin-universal-signed ]] && mac_dir="dist/rust-darwin-universal-signed"
  xtask smoke-desktop --binary "${mac_dir}/labtether-desktop" \
    --bundle-dir "${mac_dir}" --platform macos
  test -f "${mac_dir}/LabTether-${clean_ver}-darwin-universal.dmg"
  test -f "${mac_dir}/LabTether-${clean_ver}-darwin-universal.app.tar.zst"
  win_dir="dist/rust-windows-desktop"
  [[ -d dist/rust-windows-signed ]] && win_dir="dist/rust-windows-signed"
  xtask smoke-desktop --binary "${win_dir}/labtether-desktop.exe" \
    --bundle-dir "${win_dir}" --platform windows
  compgen -G "${win_dir}/*-setup.exe" >/dev/null
  xtask smoke-desktop --binary dist/rust-windows-xwin-amd64/labtether-agent-rs.exe \
    --bundle-dir dist/rust-windows-xwin-amd64 --platform windows
  xtask smoke-desktop --binary dist/rust-windows-xwin-amd64/labtether-screen-helper.exe \
    --bundle-dir dist/rust-windows-xwin-amd64 --platform windows
  xtask smoke-desktop --binary dist/rust-windows-xwin-amd64/labtether-cli-rs.exe \
    --bundle-dir dist/rust-windows-xwin-amd64 --platform windows
  "${SCRIPT_DIR}/agent-app-release.sh" smoke dist
  test -d dist/rust-ios-xcframework/LabTetherCore.xcframework
  test -f dist/rust-ios-xcframework/swift/labtether_mobile_ffi.swift
  echo "PASS  all desktop, Windows agent/CLI, and iOS XCFramework artifact checks succeeded"
}

cmd_seal_archives() {
  local repo dir name
  mkdir -p sealed-candidate
  # The packages of the agent app are for people, so each can be downloaded alone.
  cp dist/rust-linux-*/labtether-agent-app[_-]*.{deb,rpm} sealed-candidate/
  # A signed release has the same file names as an unsigned one, with the signed programs inside.
  if [[ "${SIGN:-false}" == "true" ]]; then
    rm -rf dist/rust-darwin-universal dist/rust-windows-xwin-amd64 dist/rust-windows-desktop
    mv dist/rust-darwin-universal-signed dist/rust-darwin-universal
    mv dist/rust-windows-signed dist/rust-windows-amd64
  else
    mv dist/rust-windows-desktop dist/rust-windows-amd64
    mv dist/rust-windows-xwin-amd64/* dist/rust-windows-agent-app/* dist/rust-windows-amd64/
    rmdir dist/rust-windows-xwin-amd64 dist/rust-windows-agent-app
  fi
  cp dist/rust-darwin-universal/LabTether-Agent-*.dmg \
    dist/rust-windows-amd64/LabTether-Agent-*-setup.exe sealed-candidate/
  for dir in dist/rust-*; do
    name="$(basename "${dir}")"
    tar -C "${dir}" -czf "sealed-candidate/${name}-${VERSION}.tar.gz" .
  done
  # What agents download when they update themselves, with its signature. The installers take
  # the same files.
  cp dist/agent/labtether-agent-rs-* dist/agent/labtether-screen-helper-* dist/agent/labtether-agent-app-* \
    dist/agent/agent-manifest.json sealed-candidate/
  if [[ "${SIGN:-false}" == "true" ]]; then
    cp dist/agent/agent-manifest.json.sig sealed-candidate/
  fi
  "${SCRIPT_DIR}/seal-v3-compose.sh"
  repo="$(echo "${REPO_LOWER}" | tr '[:upper:]' '[:lower:]')"
  LABTETHER_RUST_ROOT="${PWD}/rust" xtask seal-candidate \
    --artifacts-dir sealed-candidate \
    --version "${VERSION}" \
    --git-sha "${GIT_SHA}" \
    --signed "${SIGN:-false}" \
    --docker-image "ghcr.io/${repo}@${IMAGE_DIGEST}"
  cat sealed-candidate/SHA256SUMS
}

cmd_upsert_draft_release() {
  local is_draft
  if is_draft="$(gh release view "${VERSION}" --repo "${GITHUB_REPOSITORY}" --json isDraft -q .isDraft 2>/dev/null)"; then
    if [[ "${is_draft}" != "true" ]]; then
      echo "::error::Release ${VERSION} already exists and is published; refusing to overwrite" >&2
      exit 1
    fi
    gh release delete "${VERSION}" --repo "${GITHUB_REPOSITORY}" --yes
  fi
  local -a extra=()
  [[ "${VERSION}" == *-* ]] && extra+=(--prerelease)
  gh release create "${VERSION}" sealed-candidate/* \
    --repo "${GITHUB_REPOSITORY}" \
    --target "${GIT_SHA}" --draft "${extra[@]}" \
    --title "LabTether ${VERSION}" \
    --notes "Sealed release candidate verified by rc.yml; promote via promote.yml."
}

subcommand="${1:-}"
case "${subcommand}" in
  install-linux-release-deps) cmd_install_linux_release_deps ;;
  compile-linux) cmd_compile_linux ;;
  build-linux) cmd_build_linux ;;
  build-macos-arch) cmd_build_macos_arch ;;
  pack-macos) cmd_pack_macos ;;
  build-ios-xcframework) cmd_build_ios_xcframework ;;
  build-windows-desktop) cmd_build_windows_desktop ;;
  clone-ssign) cmd_clone_ssign ;;
  build-ssign) cmd_build_ssign ;;
  docker-build) cmd_docker_build ;;
  docker-manifest) cmd_docker_manifest ;;
  smoke-desktop) cmd_smoke_desktop ;;
  smoke-docker-prep) cmd_smoke_docker_prep ;;
  seal-archives) cmd_seal_archives ;;
  upsert-draft-release) cmd_upsert_draft_release ;;
  *)
    echo "usage: $0 {install-linux-release-deps|compile-linux|build-linux|build-macos-arch|pack-macos|build-ios-xcframework|build-windows-desktop|clone-ssign|build-ssign|docker-build|docker-manifest|smoke-desktop|smoke-docker-prep|seal-archives|upsert-draft-release}" >&2
    exit 2
    ;;
esac
