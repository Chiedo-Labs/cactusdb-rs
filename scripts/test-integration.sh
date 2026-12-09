#!/usr/bin/env bash
# Runs tests/server.rs against the real server images: the dev image (plain text, no password) and
# the production image (TLS and a password). Needs Docker. IMAGE_TAG pins the tag (default: latest).
set -euo pipefail
cd "$(dirname "$0")/.."
TAG="${IMAGE_TAG:-latest}"
IMAGE="${IMAGE:-cactuzdb/cactusdb}"
FEATURES="${FEATURES:-tokio}"

cleanup() { docker rm -f cactusdb-it-dev cactusdb-it-prod >/dev/null 2>&1 || true; }
trap cleanup EXIT
cleanup

wait_ready() { # name, log text
  for _ in $(seq 1 60); do
    docker logs "$1" 2>&1 | grep -q "$2" && return 0
    sleep 1
  done
  echo "$1 did not become ready" >&2
  docker logs "$1" >&2
  return 1
}

echo "== dev image (plain text, no authentication)"
docker run -d --name cactusdb-it-dev -p 17687:7687 "$IMAGE:dev" >/dev/null
wait_ready cactusdb-it-dev "ready to accept connections"
CACTUSDB_TEST_URI="cactus://127.0.0.1:17687" cargo test --features "$FEATURES" --test server

echo "== production image (TLS, authentication): accept-any and pinned fingerprint"
PASSWORD="it-$(date +%s)-Pw"
docker run -d --name cactusdb-it-prod -p 17688:7687 \
  -e CACTUSDB_INITIAL_ADMIN_PASSWORD="$PASSWORD" "$IMAGE:$TAG" >/dev/null
wait_ready cactusdb-it-prod "ready to accept connections"
FP="$(docker logs cactusdb-it-prod 2>&1 | grep -oE '([0-9A-F]{2}:){31}[0-9A-F]{2}' | head -n1)"
export CACTUSDB_TEST_USER=admin CACTUSDB_TEST_PASSWORD="$PASSWORD"
CACTUSDB_TEST_URI="cactus+ssc://127.0.0.1:17688" cargo test --features "$FEATURES" --test server
CACTUSDB_TEST_URI="cactus+s://127.0.0.1:17688?fingerprint=$FP" cargo test --features "$FEATURES" --test server
echo "all integration runs passed"
