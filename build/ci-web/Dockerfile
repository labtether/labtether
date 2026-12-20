# syntax=docker/dockerfile:1.7
# Multi-arch (linux/amd64, linux/arm64) Node, Playwright Chromium, and docs CI image.
# Uses Debian Bookworm (glibc) because Playwright Chromium does not support Alpine/musl.
# Keep signing credentials and deploy secrets out of this image.

FROM node:26.12.1-bookworm-slim@sha256:88e480776c6149ff1d098cd304f44bf18057fb5d284a3329b78162d29821e28c AS base
SHELL ["/bin/bash", "-euo", "pipefail", "-c"]

ARG NODE_VERSION=26.12.1
ARG NPM_VERSION=12.2.1
ARG PLAYWRIGHT_VERSION=1.64.1
ARG MARKDOWNLINT_VERSION=0.14.0
ARG CLOC_COMMIT=eb5cef64db2b2d4380f501568cc584b7cab4ba50
ARG CLOC_SHA256=bf59272455172108072a0a106379f7509fd4349bdcfd85203bac038ccd286d83

ENV DEBIAN_FRONTEND=noninteractive \
    PLAYWRIGHT_BROWSERS_PATH=/ms-playwright

# fontconfig provides fc-list for font checks; openssl is used by start-playwright-https.mjs.
RUN apt-get update && \
    apt-get install -y --no-install-recommends \
      ca-certificates \
      curl \
      fontconfig \
      git \
      jq \
      openssl \
      perl \
      python3 && \
    rm -rf /var/lib/apt/lists/*

RUN curl -fsSL "https://raw.githubusercontent.com/AlDanial/cloc/${CLOC_COMMIT}/cloc" -o /usr/local/bin/cloc && \
    echo "${CLOC_SHA256}  /usr/local/bin/cloc" | sha256sum -c - && \
    chmod 0755 /usr/local/bin/cloc

RUN npm install --global --no-audit --no-fund \
      "npm@${NPM_VERSION}" \
      "markdownlint-cli2@${MARKDOWNLINT_VERSION}" && \
    npm cache clean --force && \
    rm -rf /root/.npm /root/.cache

# Install Chromium and Chromium Headless Shell only (no Firefox/WebKit).
# playwright-core@1.64.1 matches web/console/package-lock.json and shares the
# browser build and Debian/Ubuntu font package list with CI's visual baselines.
RUN npm install --global --no-audit --no-fund "playwright-core@${PLAYWRIGHT_VERSION}" && \
    mkdir -p "${PLAYWRIGHT_BROWSERS_PATH}" && \
    playwright-core install --with-deps chromium && \
    npm cache clean --force && \
    rm -rf /var/lib/apt/lists/* /tmp/playwright* /root/.npm /root/.cache && \
    chmod -R a+rX "${PLAYWRIGHT_BROWSERS_PATH}" /usr/local/lib/node_modules && \
    git config --system --add safe.directory '*'

RUN node -e "if (process.versions.node !== process.argv[1]) process.exit(1)" "${NODE_VERSION}" && \
    test "$(npm --version)" = "${NPM_VERSION}" && \
    ml_out="$(markdownlint-cli2 --version)" && grep -Fq "${MARKDOWNLINT_VERSION}" <<<"${ml_out}" && \
    pw_out="$(playwright-core --version)" && grep -Fq "${PLAYWRIGHT_VERSION}" <<<"${pw_out}" && \
    cloc --version && \
    openssl version && \
    jq --version && \
    python3 --version && \
    perl_out="$(perl -v)" && printf '%s\n' "${perl_out}" | sed -n '1,2p' && \
    safe_dirs="$(git config --system --get-all safe.directory)" && grep -Fx '*' <<<"${safe_dirs}" && \
    browsers="$(find "${PLAYWRIGHT_BROWSERS_PATH}" -maxdepth 3 -type f \( -name chrome -o -name chrome-headless-shell \))" && test -n "${browsers}" && \
    fonts="$(fc-list : family)" && \
    grep -Fq 'Liberation Sans' <<<"${fonts}" && \
    grep -Fq 'FreeSans' <<<"${fonts}" && \
    grep -Fq 'Noto Color Emoji' <<<"${fonts}" && \
    grep -Fq 'Unifont' <<<"${fonts}" && \
    grep -Fq 'DejaVu Sans' <<<"${fonts}"
