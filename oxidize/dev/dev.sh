#!/usr/bin/env bash
# Dev loop for mode A: runs the demo app (nginx + php-fpm, APP_ENV=dev) on
# http://127.0.0.1:${PORT:-8000} and, on every change to Rust sources, rebuilds
# the extension, clears the Symfony cache (routes/services come from the
# extension) and gracefully reloads php-fpm (USR2 re-executes it, so the new
# .so is loaded). PHP and Twig changes need nothing: opcache revalidates.
# Usage: make dev    (Ctrl-C stops the container)
set -euo pipefail
cd "$(dirname "$0")/.."
OXI="$PWD"
REPO="$(cd .. && pwd)"
PORT=${PORT:-8000}
NAME=oxidize-dev-app
APP=/work/examples/demo-app

build() {
  docker run --rm -u "$(id -u):$(id -g)" -e CARGO_HOME=/repo/oxidize/.cargo-docker \
    -e CARGO_TARGET_DIR=/repo/oxidize/target-docker -v "$REPO:/repo" \
    -w /repo/oxidize/examples/demo-app/rust oxidize-dev cargo build -q --release --lib
}

reload() {
  docker exec -u "$(id -u):$(id -g)" "$NAME" php "$APP/bin/console" cache:clear -q
  docker exec "$NAME" sh -c 'kill -USR2 1'
}

# Newest mtime among the Rust sources the extension is built from.
stamp() {
  find "$OXI/crates" "$OXI/examples/demo-app/rust/src" "$OXI/examples/demo-app/rust/Cargo.toml" "$REPO/weld/crates" \
    -path '*/target*' -prune -o \( -name '*.rs' -o -name 'Cargo.toml' \) -type f -printf '%T@\n' 2>/dev/null | sort -n | tail -1
}

echo "building the extension..."
build
docker build -q -t oxidize-bench "$OXI/bench" >/dev/null
docker rm -f "$NAME" >/dev/null 2>&1 || true
# php-fpm (root master) creates the shared store; bin/console runs as the host user.
docker run -d --name "$NAME" -p "127.0.0.1:$PORT:80" -e APP_ENV=dev -e APP_DEBUG=1 -e OXIDIZE_SHARED_MODE=0666 \
  -v "$OXI:/work" -v "$OXI/dev/dev.ini:/usr/local/etc/php/conf.d/zzz-dev.ini:ro" \
  oxidize-bench sh -c 'nginx && exec php-fpm -F' >/dev/null
trap 'echo; docker rm -f "$NAME" >/dev/null; echo stopped' EXIT
reload
echo "ready: http://127.0.0.1:$PORT/rust/hello/you  (watching Rust sources, Ctrl-C to stop)"

last=$(stamp)
while sleep 1; do
  now=$(stamp)
  [ "$now" = "$last" ] && continue
  last=$now
  start=$(date +%s.%N)
  printf '%s change detected, rebuilding... ' "$(date +%T)"
  if build; then
    reload
    awk -v s="$start" -v e="$(date +%s.%N)" 'BEGIN {printf "reloaded in %.1f s\n", e - s}'
  else
    echo "build failed (the previous extension keeps running)"
  fi
done
