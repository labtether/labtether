#!/usr/bin/env bash
set -euo pipefail

# PostgreSQL for the Hub tests, in memory. Returns when it answers over the network; the first
# start of the image answers only on its own socket while it sets itself up.
docker run --detach --name labtether-test-postgres \
  --env POSTGRES_USER=labtether \
  --env POSTGRES_PASSWORD=labtether_ci_password \
  --env POSTGRES_DB=labtether_test \
  --publish 127.0.0.1:5432:5432 \
  --mount type=tmpfs,destination=/var/lib/postgresql \
  postgres:19-alpine
for _ in $(seq 240); do
  if docker exec labtether-test-postgres \
    pg_isready --quiet --host 127.0.0.1 --username labtether --dbname labtether_test; then
    exit 0
  fi
  sleep 0.25
done
docker logs labtether-test-postgres
exit 1
