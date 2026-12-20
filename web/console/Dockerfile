# Build on $BUILDPLATFORM: the console does not import next/image or sharp.
# If sharp is ever used at runtime on a non-BUILDPLATFORM arch, move deps back.
FROM --platform=$BUILDPLATFORM node:26.12.1-alpine3.24@sha256:40cd011b55415bc894e45b02fdd5a5dfde056921b7d23a64c74f80497af48797 AS node-toolchain
RUN --mount=type=cache,id=labtether-npm,target=/root/.npm,sharing=locked \
    npm install --global npm@12.2.1

FROM node-toolchain AS deps
WORKDIR /app
COPY package.json package-lock.json .npmrc ./
COPY scripts/patch-novnc.sh ./scripts/patch-novnc.sh
RUN --mount=type=cache,id=labtether-npm,target=/root/.npm,sharing=locked \
    npm ci

FROM deps AS builder
WORKDIR /app
COPY app ./app
COPY i18n ./i18n
COPY lib ./lib
COPY messages ./messages
COPY types ./types
COPY next-env.d.ts next.config.ts postcss.config.mjs proxy.ts tsconfig.json ./
ENV NEXT_TELEMETRY_DISABLED=1
RUN --mount=type=cache,id=labtether-next-cache,target=/app/.next/cache,sharing=locked \
    npm run build
COPY scripts ./scripts

FROM node:26.12.1-alpine3.24@sha256:40cd011b55415bc894e45b02fdd5a5dfde056921b7d23a64c74f80497af48797 AS runner
WORKDIR /app
ENV NODE_ENV=production
ENV PORT=3000
ENV HOSTNAME=0.0.0.0
# The standalone server only needs the Node runtime. Do not retain package-manager
# toolchains (or their dependency graphs) in the production image.
RUN rm -rf /usr/local/lib/node_modules/npm /opt/yarn-v* \
    && rm -f /usr/local/bin/npm /usr/local/bin/npx /usr/local/bin/yarn /usr/local/bin/yarnpkg
COPY --from=builder --chown=node:node /app/.next/standalone ./
COPY --from=builder --chown=node:node /app/.next/static ./.next/static
COPY --chown=node:node public ./public
COPY --from=builder --chown=node:node /app/scripts/console-runtime.mjs /app/scripts/runtime-proxy.mjs ./scripts/
USER node
EXPOSE 3000
CMD ["node", "scripts/console-runtime.mjs", "server.js"]
