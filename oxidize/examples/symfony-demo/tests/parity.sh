#!/usr/bin/env bash
# Starts the case study (docker/compose.yaml: php-fpm, nginx = mode A, two mode B
# servers) on a fresh copy of the fixtures database and runs tests/parity.php.
# Run ../setup.sh first. KEEP=1 leaves the containers running.
set -euo pipefail
HERE=$(cd "$(dirname "$0")/.." && pwd)
PROJECT=sdemo-parity
export SDEMO_UID=$(id -u) SDEMO_GID=$(id -g) SDEMO_DB=parity.sqlite
COMPOSE=(docker compose -f "$HERE/docker/compose.yaml" -p "$PROJECT")
[ -f "$HERE/app/var/cache/prod/App_KernelProdContainer.php" ] || { echo "run setup.sh first" >&2; exit 1; }

cp "$HERE/app/data/database.sqlite" "$HERE/app/data/parity.sqlite"
"${COMPOSE[@]}" down -t 2 >/dev/null 2>&1 || true
[ -n "${KEEP:-}" ] || trap '"${COMPOSE[@]}" down -t 2 >/dev/null 2>&1' EXIT
"${COMPOSE[@]}" up -d --quiet-pull 2>&1 | grep -v -e Creat -e Start -e Running || true

# The client runs in the runtime image too (with host networking, Docker Desktop's
# "host" is its VM); /ext is mounted only because the image's php.ini loads the extension.
EXT=$(cd "$HERE/../../target-docker/symfony-demo/release" && pwd)
client() { docker run --rm --network host -u "$SDEMO_UID:$SDEMO_GID" -v "$HERE/tests:/tests:ro" -v "$EXT:/ext:ro" oxidize-sdemo-runtime "$@"; }
client sh -c 'for i in $(seq 100); do
  curl -sf -o /dev/null http://127.0.0.1:58189/en/blog/ && curl -sf -o /dev/null http://127.0.0.1:58190/en/rust/blog/rss.xml \
    && curl -sf -o /dev/null http://127.0.0.1:58191/en/rust/blog/rss.xml && exit 0; sleep 0.2; done; exit 1' \
  || { echo "the case study did not come up" >&2; "${COMPOSE[@]}" logs --tail 30 >&2; exit 1; }
client php /tests/parity.php
