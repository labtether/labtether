#!/usr/bin/env bash
set -euo pipefail

# Cross-compile Windows x86_64 agent and CLI binaries on Linux using clang-cl,
# lld-link, and SHA-256-verified pinned xwin.
XWIN_VERSION="${XWIN_VERSION:-0.10.0}"
XWIN_SHA256="${XWIN_SHA256:-d870eb4b2f390878af6da1ccd3cf321d22fcb72720984853b4be732ae597fc88}"
XWIN_DIR="${RUNNER_TEMP}/xwin"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

case "${1:-}" in
  setup)
    "${SCRIPT_DIR}/apt-install-missing.sh" clang lld llvm cmake ninja-build
    "${SCRIPT_DIR}/ensure-stable-rust.sh"
    rustup target add x86_64-pc-windows-msvc
    mkdir -p "${RUNNER_TEMP}/xwin-bin"
    curl -fsSL "https://github.com/Jake-Shadle/xwin/releases/download/${XWIN_VERSION}/xwin-${XWIN_VERSION}-x86_64-unknown-linux-musl.tar.gz" \
      -o "${RUNNER_TEMP}/xwin.tar.gz"
    echo "${XWIN_SHA256}  ${RUNNER_TEMP}/xwin.tar.gz" | sha256sum -c -
    tar -xzf "${RUNNER_TEMP}/xwin.tar.gz" -C "${RUNNER_TEMP}/xwin-bin" --strip-components=1
    rm -f "${RUNNER_TEMP}/xwin.tar.gz"
    ;;
  splat)
    "${RUNNER_TEMP}/xwin-bin/xwin" --accept-license splat --output "${XWIN_DIR}"
    ;;
  build)
    # Ubuntu's clang/lld/llvm packages keep clang-cl/lld-link/llvm-lib in /usr/lib/llvm-*/bin.
    llvm_bin="$(dirname "$(readlink -f "$(command -v clang)")")"
    if [[ -d "${llvm_bin}" ]]; then
      export PATH="${llvm_bin}:${PATH}"
    fi
    mkdir -p "${RUNNER_TEMP}/xwin-bin"
    if ! command -v clang-cl >/dev/null 2>&1; then
      ln -sf "$(command -v clang)" "${RUNNER_TEMP}/xwin-bin/clang-cl"
      export PATH="${RUNNER_TEMP}/xwin-bin:${PATH}"
    fi
    if ! command -v lld-link >/dev/null 2>&1; then
      ln -sf "$(command -v lld)" "${RUNNER_TEMP}/xwin-bin/lld-link"
      export PATH="${RUNNER_TEMP}/xwin-bin:${PATH}"
    fi
    if ! command -v llvm-lib >/dev/null 2>&1; then
      ln -sf "$(command -v llvm-ar)" "${RUNNER_TEMP}/xwin-bin/llvm-lib"
      export PATH="${RUNNER_TEMP}/xwin-bin:${PATH}"
    fi
    command -v clang-cl lld-link llvm-lib
    export CC_x86_64_pc_windows_msvc=clang-cl
    export CXX_x86_64_pc_windows_msvc=clang-cl
    export AR_x86_64_pc_windows_msvc=llvm-lib
    export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=lld-link
    cl_flags="-Wno-unused-command-line-argument -fuse-ld=lld-link"
    cl_flags="${cl_flags} /imsvc${XWIN_DIR}/crt/include /imsvc${XWIN_DIR}/sdk/include/ucrt"
    cl_flags="${cl_flags} /imsvc${XWIN_DIR}/sdk/include/um /imsvc${XWIN_DIR}/sdk/include/shared"
    export CFLAGS_x86_64_pc_windows_msvc="${cl_flags}"
    export CXXFLAGS_x86_64_pc_windows_msvc="${cl_flags}"
    export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-Lnative=${XWIN_DIR}/crt/lib/x86_64 -Lnative=${XWIN_DIR}/sdk/lib/um/x86_64 -Lnative=${XWIN_DIR}/sdk/lib/ucrt/x86_64 -C linker=lld-link"
    (
      unset GITHUB_ENV GITHUB_PATH GITHUB_OUTPUT GITHUB_STATE GITHUB_STEP_SUMMARY \
        GITHUB_ARTIFACTS GITHUB_ARTIFACTS_LIST
      cargo build --locked --release --target x86_64-pc-windows-msvc \
        -p labtether-agent-rs -p labtether-agent-screen -p labtether-cli-rs
    )
    if [[ -n "${RUSTC_WRAPPER:-}" ]]; then
      "${RUSTC_WRAPPER}" --show-stats || true
    fi
    for program in labtether-agent-rs labtether-screen-helper labtether-cli-rs; do
      if grep -qai 'vcruntime140' "target/x86_64-pc-windows-msvc/release/${program}.exe"; then
        echo "${program}.exe needs VCRUNTIME140.dll, which a new Windows does not have" >&2
        exit 1
      fi
    done
    out="../dist/windows-xwin-amd64"
    mkdir -p "${out}"
    cp target/x86_64-pc-windows-msvc/release/labtether-agent-rs.exe \
       target/x86_64-pc-windows-msvc/release/labtether-screen-helper.exe \
       target/x86_64-pc-windows-msvc/release/labtether-cli-rs.exe "${out}/"
    agent_sha="$(sha256sum "${out}/labtether-agent-rs.exe" | awk '{print $1}')"
    screen_helper_sha="$(sha256sum "${out}/labtether-screen-helper.exe" | awk '{print $1}')"
    cli_sha="$(sha256sum "${out}/labtether-cli-rs.exe" | awk '{print $1}')"
    printf 'agent_sha256=%s\nscreen_helper_sha256=%s\ncli_sha256=%s\n' \
      "${agent_sha}" "${screen_helper_sha}" "${cli_sha}" > ../dist/windows-xwin-amd64.sha256
    if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
      cat ../dist/windows-xwin-amd64.sha256 >> "${GITHUB_OUTPUT}"
    fi
    ;;
  *)
    echo "usage: $0 <setup|splat|build>" >&2
    exit 2
    ;;
esac
