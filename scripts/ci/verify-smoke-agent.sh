#!/usr/bin/env bash
set -Eeuo pipefail

trap 'COMPOSE_PROFILES=ci-agent docker compose ps -a qa-agent || true; COMPOSE_PROFILES=ci-agent docker compose logs --no-color qa-agent || true' ERR

COMPOSE_PROFILES=ci-agent docker compose up -d --no-deps qa-agent
go run ./scripts/ci/assert-connected-agent \
  --base-url https://localhost:8443 \
  --ca-file "${RUNNER_TEMP}/labtether-ca/ca.crt" \
  --asset-id labtether-ci-agent \
  --timeout 60s
COMPOSE_PROFILES=ci-agent docker compose exec -T qa-agent /bin/sh -eu -c '
  test -z "${LABTETHER_API_TOKEN:-}"
  test -s /tmp/labtether/agent-token
  test ! -e /run/labtether-enrollment/enrollment-token
'
