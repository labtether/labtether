#!/usr/bin/env bash
set -euo pipefail

# Helper subcommands for .github/workflows/rc.yml so the workflow stays under
# the 500-code-line limit and handles native multi-arch Docker manifests,
# GHCR smoke pulls, candidate archive sealing, and draft-release upserts.

assert_sha256_digest() {
  local value="$1" label="$2"
  if [[ ! "${value}" =~ ^sha256:[0-9a-f]{64}$ ]]; then
    echo "::error::Invalid ${label} digest: '${value}'" >&2
    exit 1
  fi
}

cmd_docker_build() {
  local repo image digest
  repo="$(echo "${REPO_LOWER}" | tr '[:upper:]' '[:lower:]')"
  image="ghcr.io/${repo}"
  mkdir -p "dist/docker-digest-${ARCH}"

  if [[ "${PUSH_DOCKER}" == "true" ]]; then
    echo "${GH_TOKEN}" | docker login ghcr.io -u "${GITHUB_ACTOR}" --password-stdin
    docker buildx create --name lt-builder --driver docker-container --use
    docker buildx build -f rust/deploy/Dockerfile.hub \
      --provenance=false --sbom=false \
      -t "${image}:rc-${VERSION}-${ARCH}" \
      --metadata-file "${RUNNER_TEMP}/docker-meta.json" \
      --push rust
    digest="$(jq -r '."containerimage.digest"' "${RUNNER_TEMP}/docker-meta.json")"
    assert_sha256_digest "${digest}" "docker-${ARCH}"
    printf '%s\n' "${digest}" > "dist/docker-digest-${ARCH}/digest.txt"
  elif [[ "${ARCH}" == "amd64" ]]; then
    DOCKER_BUILDKIT=1 docker build -f rust/deploy/Dockerfile.hub \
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
    docker load -i ../dist/docker/hub-amd64.tar
  fi
}

cmd_seal_archives() {
  local repo dir
  mkdir -p sealed-candidate
  for dir in dist/rust-*; do
    tar -C "${dir}" -czf "sealed-candidate/$(basename "${dir}")-${VERSION}.tar.gz" .
  done
  repo="$(echo "${REPO_LOWER}" | tr '[:upper:]' '[:lower:]')"
  (
    cd rust
    ../scripts/ci/ensure-stable-rust.sh
    cargo xtask seal-candidate \
      --artifacts-dir ../sealed-candidate \
      --version "${VERSION}" \
      --git-sha "${GIT_SHA}" \
      --docker-image "ghcr.io/${repo}@${IMAGE_DIGEST}"
  )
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

cmd_smoke_desktop() {
  ../scripts/ci/ensure-stable-rust.sh
  chmod +x ../dist/rust-linux-amd64/labtether-desktop
  cargo xtask smoke-desktop --binary ../dist/rust-linux-amd64/labtether-desktop \
    --bundle-dir ../dist/rust-linux-amd64 --platform linux --expected-version "${VERSION}" --exec-version
  cargo xtask smoke-desktop --binary ../dist/rust-darwin-universal/labtether-desktop \
    --bundle-dir ../dist/rust-darwin-universal --platform macos
  cargo xtask smoke-desktop --binary ../dist/rust-windows-desktop/labtether-desktop.exe \
    --bundle-dir ../dist/rust-windows-desktop --platform windows
}

cmd_build_linux() {
  local out
  export "${RUSTFLAGS_VAR}=-C link-arg=-fuse-ld=mold"
  cargo build --locked --release \
    -p labtether-hub-rs -p labtether-agent-rs -p labtether-cli-rs -p labtether-desktop
  out="../dist/linux-${ARCH}"
  mkdir -p "${out}"
  cp target/release/labtether-hub-rs target/release/labtether-agent-rs \
     target/release/labtether-cli-rs target/release/labtether-desktop "${out}/"
  cargo xtask pack-linux --version "${VERSION}" --arch "${ARCH}" \
    --binary "${out}/labtether-desktop" --out-dir "../dist/linux-${ARCH}-pkg"
}

cmd_build_macos() {
  local target out bin
  for target in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --locked --release --target "${target}" \
      -p labtether-agent-rs -p labtether-cli-rs -p labtether-desktop
  done
  out="../dist/darwin-universal"
  mkdir -p "${out}"
  for bin in labtether-agent-rs labtether-cli-rs labtether-desktop; do
    lipo -create "target/aarch64-apple-darwin/release/${bin}" \
      "target/x86_64-apple-darwin/release/${bin}" -output "${out}/${bin}"
  done
  cargo xtask pack-macos --version "${VERSION}" \
    --binary "${out}/labtether-desktop" --out-dir "${out}/bundle"
  if [[ "${SIGN}" == "true" ]]; then
    test -n "${APPLE_SIGNING_IDENTITY}"
  fi
  cargo xtask build-ios-xcframework --out-dir ../dist/ios-xcframework
}

subcommand="${1:-}"
case "${subcommand}" in
  build-linux) cmd_build_linux ;;
  build-macos) cmd_build_macos ;;
  docker-build) cmd_docker_build ;;
  docker-manifest) cmd_docker_manifest ;;
  smoke-desktop) cmd_smoke_desktop ;;
  smoke-docker-prep) cmd_smoke_docker_prep ;;
  seal-archives) cmd_seal_archives ;;
  upsert-draft-release) cmd_upsert_draft_release ;;
  *)
    echo "usage: $0 {build-linux|build-macos|docker-build|docker-manifest|smoke-desktop|smoke-docker-prep|seal-archives|upsert-draft-release}" >&2
    exit 2
    ;;
esac
