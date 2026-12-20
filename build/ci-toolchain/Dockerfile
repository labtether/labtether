# syntax=docker/dockerfile:1.7
# Multi-arch (linux/amd64, linux/arm64) Go and Rust CI toolchain image.
# Keep signing credentials, deploy secrets, and browser runtimes out of this image.

FROM ubuntu:24.04@sha256:b70dd3c4c01054b2d52f59986b17a9b070612a0a8eee1bc8a8dde885bd120e18 AS base
SHELL ["/bin/bash", "-euo", "pipefail", "-c"]

ARG TARGETARCH
ARG GO_VERSION=1.27.5
ARG GO_AMD64_SHA256=174b28eaedab04ef98bf14ee72d24122d14f66fcde618c76028b61d9f88fff91
ARG GO_ARM64_SHA256=6646f0fca41f88090aef3ebbfc2b93a80b33c329f16f8a140302809eea0ebbdb

ENV DEBIAN_FRONTEND=noninteractive

RUN apt-get update && \
    apt-get install -y --no-install-recommends \
      ca-certificates \
      curl \
      gcc \
      git \
      iputils-ping \
      jq \
      libc6-dev \
      make \
      perl \
      python3 \
      shellcheck \
      tmux \
      zstd && \
    rm -rf /var/lib/apt/lists/*

RUN case "${TARGETARCH}" in \
      amd64) GO_SHA256="${GO_AMD64_SHA256}" ;; \
      arm64) GO_SHA256="${GO_ARM64_SHA256}" ;; \
      *) echo "Unsupported TARGETARCH: ${TARGETARCH}" >&2; exit 1 ;; \
    esac && \
    curl -fsSL "https://go.dev/dl/go${GO_VERSION}.linux-${TARGETARCH}.tar.gz" -o /tmp/go.tar.gz && \
    echo "${GO_SHA256}  /tmp/go.tar.gz" | sha256sum -c - && \
    tar -C /usr/local -xzf /tmp/go.tar.gz && \
    rm /tmp/go.tar.gz

ENV PATH="/usr/local/go/bin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
    GOTOOLCHAIN=local

# Build Go security tools in a separate stage so module/build caches stay out of the final image.
FROM base AS go-tools

ARG GOSEC_VERSION=v2.30.1-0.20261026094559-359a2c3f87db
ARG GOVULNCHECK_VERSION=v1.9.0

RUN mkdir -p /out && \
    CGO_ENABLED=0 GOBIN=/out go install "github.com/securego/gosec/v2/cmd/gosec@${GOSEC_VERSION}" && \
    CGO_ENABLED=0 GOBIN=/out go install "golang.org/x/vuln/cmd/govulncheck@${GOVULNCHECK_VERSION}"

FROM base AS toolchain

ARG TARGETARCH
ARG ACTIONLINT_VERSION=1.7.12
ARG ACTIONLINT_AMD64_SHA256=8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8
ARG ACTIONLINT_ARM64_SHA256=325e971b6ba9bfa504672e29be93c24981eeb1c07576d730e9f7c8805afff0c6
ARG GITLEAKS_VERSION=8.30.1
ARG GITLEAKS_AMD64_SHA256=551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb
ARG GITLEAKS_ARM64_SHA256=e4a487ee7ccd7d3a7f7ec08657610aa3606637dab924210b3aee62570fb4b080
ARG CLOC_COMMIT=eb5cef64db2b2d4380f501568cc584b7cab4ba50
ARG CLOC_SHA256=bf59272455172108072a0a106379f7509fd4349bdcfd85203bac038ccd286d83
ARG RUSTUP_VERSION=1.29.0
ARG RUSTUP_AMD64_SHA256=4acc9acc76d5079515b46346a485974457b5a79893cfb01112423c89aeb5aa10
ARG RUSTUP_ARM64_SHA256=9732d6c5e2a098d3521fca8145d826ae0aaa067ef2385ead08e6feac88fa5792
ARG RUST_STABLE_VERSION=""
ARG MOLD_VERSION=3.0.0
ARG MOLD_AMD64_SHA256=6c90d4a474c7c0409dfb575be03a5345878ac14fdba18de8b40fa58c60121189
ARG MOLD_ARM64_SHA256=52c759d3689babaea4c42af2f31062a74ab83e17ffb5a8090232534c67b70577
ARG SCCACHE_VERSION=v0.21.0
ARG SCCACHE_AMD64_SHA256=178e37c0b0d48f8f95f72b6ea9e1f2c1327be93822dc98de36d25c851dc65c80
ARG SCCACHE_ARM64_SHA256=3665b29aa28a6bf40eb13cbc559a0597822d3cf6c868015de1dacd8372266918
ARG NEXTEST_VERSION=0.9.154
ARG NEXTEST_AMD64_SHA256=4168dffaa1d41dd9490c7027e4f59fe654d0a139cebcc96bf418d42c7c4b0e31
ARG NEXTEST_ARM64_SHA256=991bd6d0abb41769429936b95e3ae3f925e61a6098cc205d73aca3b1bffabe80

ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH="/usr/local/cargo/bin:/usr/local/go/bin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin" \
    RUSTC_WRAPPER="" \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold" \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS="-C link-arg=-fuse-ld=mold"

COPY --from=go-tools /out/gosec /usr/local/bin/gosec
COPY --from=go-tools /out/govulncheck /usr/local/bin/govulncheck

RUN case "${TARGETARCH}" in \
      amd64) \
        ACTIONLINT_SHA="${ACTIONLINT_AMD64_SHA256}"; \
        GITLEAKS_ARCH="x64"; GITLEAKS_SHA="${GITLEAKS_AMD64_SHA256}"; \
        MOLD_ARCH="x86_64"; MOLD_SHA="${MOLD_AMD64_SHA256}"; \
        SCCACHE_TRIPLE="x86_64-unknown-linux-musl"; SCCACHE_SHA="${SCCACHE_AMD64_SHA256}"; \
        NEXTEST_TRIPLE="x86_64-unknown-linux-gnu"; NEXTEST_SHA="${NEXTEST_AMD64_SHA256}" ;; \
      arm64) \
        ACTIONLINT_SHA="${ACTIONLINT_ARM64_SHA256}"; \
        GITLEAKS_ARCH="arm64"; GITLEAKS_SHA="${GITLEAKS_ARM64_SHA256}"; \
        MOLD_ARCH="aarch64"; MOLD_SHA="${MOLD_ARM64_SHA256}"; \
        SCCACHE_TRIPLE="aarch64-unknown-linux-musl"; SCCACHE_SHA="${SCCACHE_ARM64_SHA256}"; \
        NEXTEST_TRIPLE="aarch64-unknown-linux-gnu"; NEXTEST_SHA="${NEXTEST_ARM64_SHA256}" ;; \
      *) echo "Unsupported TARGETARCH: ${TARGETARCH}" >&2; exit 1 ;; \
    esac && \
    curl -fsSL "https://github.com/rhysd/actionlint/releases/download/v${ACTIONLINT_VERSION}/actionlint_${ACTIONLINT_VERSION}_linux_${TARGETARCH}.tar.gz" -o /tmp/actionlint.tar.gz && \
    echo "${ACTIONLINT_SHA}  /tmp/actionlint.tar.gz" | sha256sum -c - && \
    tar -C /usr/local/bin -xzf /tmp/actionlint.tar.gz actionlint && \
    chmod 0755 /usr/local/bin/actionlint && \
    rm /tmp/actionlint.tar.gz && \
    curl -fsSL "https://github.com/gitleaks/gitleaks/releases/download/v${GITLEAKS_VERSION}/gitleaks_${GITLEAKS_VERSION}_linux_${GITLEAKS_ARCH}.tar.gz" -o /tmp/gitleaks.tar.gz && \
    echo "${GITLEAKS_SHA}  /tmp/gitleaks.tar.gz" | sha256sum -c - && \
    tar -C /usr/local/bin -xzf /tmp/gitleaks.tar.gz gitleaks && \
    chmod 0755 /usr/local/bin/gitleaks && \
    rm /tmp/gitleaks.tar.gz && \
    curl -fsSL "https://raw.githubusercontent.com/AlDanial/cloc/${CLOC_COMMIT}/cloc" -o /usr/local/bin/cloc && \
    echo "${CLOC_SHA256}  /usr/local/bin/cloc" | sha256sum -c - && \
    chmod 0755 /usr/local/bin/cloc && \
    mkdir -p /opt/mold && \
    curl -fsSL "https://github.com/rui314/mold/releases/download/v${MOLD_VERSION}/mold-${MOLD_VERSION}-${MOLD_ARCH}-linux.tar.gz" -o /tmp/mold.tar.gz && \
    echo "${MOLD_SHA}  /tmp/mold.tar.gz" | sha256sum -c - && \
    tar -C /opt/mold --strip-components=1 -xzf /tmp/mold.tar.gz && \
    ln -sf /opt/mold/bin/mold /usr/local/bin/mold && \
    ln -sf /opt/mold/bin/ld.mold /usr/local/bin/ld.mold && \
    rm /tmp/mold.tar.gz && \
    curl -fsSL "https://github.com/mozilla/sccache/releases/download/${SCCACHE_VERSION}/sccache-${SCCACHE_VERSION}-${SCCACHE_TRIPLE}.tar.gz" -o /tmp/sccache.tar.gz && \
    echo "${SCCACHE_SHA}  /tmp/sccache.tar.gz" | sha256sum -c - && \
    tar -C /usr/local/bin --strip-components=1 -xzf /tmp/sccache.tar.gz "sccache-${SCCACHE_VERSION}-${SCCACHE_TRIPLE}/sccache" && \
    chmod 0755 /usr/local/bin/sccache && \
    rm /tmp/sccache.tar.gz && \
    curl -fsSL "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-${NEXTEST_VERSION}/cargo-nextest-${NEXTEST_VERSION}-${NEXTEST_TRIPLE}.tar.gz" -o /tmp/nextest.tar.gz && \
    echo "${NEXTEST_SHA}  /tmp/nextest.tar.gz" | sha256sum -c - && \
    tar -C /usr/local/bin -xzf /tmp/nextest.tar.gz cargo-nextest && \
    chmod 0755 /usr/local/bin/cargo-nextest && \
    rm /tmp/nextest.tar.gz

RUN case "${TARGETARCH}" in \
      amd64) RUSTUP_TRIPLE="x86_64-unknown-linux-gnu"; RUSTUP_SHA="${RUSTUP_AMD64_SHA256}" ;; \
      arm64) RUSTUP_TRIPLE="aarch64-unknown-linux-gnu"; RUSTUP_SHA="${RUSTUP_ARM64_SHA256}" ;; \
      *) echo "Unsupported TARGETARCH: ${TARGETARCH}" >&2; exit 1 ;; \
    esac && \
    curl -fsSL "https://static.rust-lang.org/rustup/archive/${RUSTUP_VERSION}/${RUSTUP_TRIPLE}/rustup-init" -o /tmp/rustup-init && \
    echo "${RUSTUP_SHA}  /tmp/rustup-init" | sha256sum -c - && \
    chmod 0755 /tmp/rustup-init && \
    /tmp/rustup-init -y --no-modify-path --profile minimal --default-toolchain stable \
      -c clippy,rustfmt -t x86_64-pc-windows-gnu && \
    rm /tmp/rustup-init && \
    if [[ -n "${RUST_STABLE_VERSION}" ]]; then \
      rustc --version | grep -Fq "rustc ${RUST_STABLE_VERSION} "; \
    fi && \
    chmod -R a+rX /usr/local/go /usr/local/rustup /usr/local/cargo /opt/mold && \
    git config --system --add safe.directory '*'

RUN go version && \
    gosec -version && \
    govulncheck -version && \
    actionlint -version && \
    gitleaks version && \
    cloc --version && \
    rustc --version && \
    cargo clippy --version && \
    cargo fmt --version && \
    rustup target list --installed | grep -Fx 'x86_64-pc-windows-gnu' && \
    mold --version && \
    sccache --version && \
    cargo nextest --version && \
    shellcheck --version && \
    tmux -V && \
    jq --version && \
    make --version && \
    ping -V && \
    python3 --version && \
    perl -v | head -n 2 && \
    zstd --version && \
    printf 'int main(void) { return 0; }\n' | gcc -x c - -fuse-ld=mold -o /tmp/mold-check && \
    /tmp/mold-check && \
    rm /tmp/mold-check
