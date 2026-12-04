#!/usr/bin/env bash
# Sets up the Symfony Demo case study (docs/case-study-symfony-demo.md):
# clones the pinned Symfony Demo release into ./app (ignored), applies this
# directory's changes and follows "Getting started" (docs/oxidize/getting-started.md) with
# this checkout standing in for GitHub:
#
#   1. the Rust crate        ./rust (started from oxidize/templates/app-crate)
#   2. build the extension   in the oxidize-dev image (PHP 8.4 NTS headers + Rust)
#   3. load it               docker/php.ini (extension=/ext/libsymfony_demo_rust.so)
#   4. the bundle            composer `path` repository on oxidize/bundle
#   5. routes + config       overlay/ (+ the patches in patches/)
#   6. check                 debug:router lists the Rust routes
#
# Then: prod assets, the prod cache warmed with the extension loaded, and the
# benchmark database (data/bench.sqlite, BENCH_POSTS posts).
# Needs Docker, network (GitHub, Packagist, crates.io, jsDelivr for importmap)
# and the oxidize-dev image (`make image`). Idempotent; FRESH=1 starts over.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../../.." && pwd)
APP=$HERE/app
TAG=v2.9.0                                         # last release on Symfony 7.4 (v3.x is Symfony 8)
COMMIT=8095ee63132d06faf494026ccd51e5c539da03d7
IMAGE=oxidize-sdemo-runtime
TARGET=$ROOT/oxidize/target-docker/symfony-demo
BENCH_POSTS=${BENCH_POSTS:-10000}
U="$(id -u):$(id -g)"
T0=$SECONDS
step() { echo "== [$((SECONDS - T0))s] $*"; }
# PHP in the runtime image, as the host user, with the app at /app, the build
# output at /ext and the bundle at /oxidize/bundle (Composer path repository).
php_run() {
  docker run --rm -u "$U" -e HOME=/tmp --network host -v "$APP:/app" -v "$TARGET/release:/ext:ro" \
    -v "$ROOT/oxidize/bundle:/oxidize/bundle:ro" -v "$HERE/tests:/tests:ro" -w /app "${PHP_ENV[@]}" "$IMAGE" "$@"
}
PHP_ENV=()

docker image inspect oxidize-dev >/dev/null 2>&1 || { echo "missing image oxidize-dev: run make image" >&2; exit 1; }
step "runtime image ($IMAGE)"
docker build -q -t "$IMAGE" "$HERE/docker" >/dev/null

step "Symfony Demo $TAG"
[ -n "${FRESH:-}" ] && rm -rf "$APP"
if [ ! -d "$APP/.git" ]; then
  git clone -q -c advice.detachedHead=false --depth 1 -b "$TAG" https://github.com/symfony/demo "$APP"
fi
got=$(git -C "$APP" rev-parse HEAD)
[ "$got" = "$COMMIT" ] || { echo "app/ is at $got, expected $TAG = $COMMIT (FRESH=1 to re-clone)" >&2; exit 1; }

step "patches and overlay"
for p in "$HERE"/patches/*.patch; do
  if patch -d "$APP" -p1 -R --dry-run -s -f < "$p" >/dev/null 2>&1; then
    echo "   already applied: $(basename "$p")"
  else
    patch -d "$APP" -p1 -s -f < "$p"
    echo "   applied: $(basename "$p")"
  fi
done
cp -r "$HERE/overlay/." "$APP/"
# Guide step 5 (the service secret, real value in the environment) and the
# overlay's SQLite tuning switch (App\Doctrine\SqliteMmapMiddleware, 0 = off).
grep -q '^OXIDIZE_SERVICE_SECRET=' "$APP/.env" || printf '\nOXIDIZE_SERVICE_SECRET=\n' >> "$APP/.env"
grep -q '^SQLITE_MMAP_SIZE=' "$APP/.env" || printf 'SQLITE_MMAP_SIZE=0\n' >> "$APP/.env"

step "2. build the extension and the mode B server (oxidize-dev)"
mkdir -p "$TARGET" "$ROOT/oxidize/.cargo-docker"
docker run --rm -u "$U" -e CARGO_HOME=/repo/oxidize/.cargo-docker -e CARGO_TARGET_DIR=/repo/oxidize/target-docker/symfony-demo \
  -v "$ROOT:/repo" -w /repo/oxidize/examples/symfony-demo/rust oxidize-dev cargo build -q --release
ls -l "$TARGET/release/libsymfony_demo_rust.so" "$TARGET/release/symfony-demo-server" | awk '{print "   " $5, $9}'

step "3. the extension loads"
php_run php -m | grep -x symfony-demo-rust

step "4. the bundle (Composer path repository) + the demo's own install scripts"
if ! grep -q 'oxidize/oxidize-bundle' "$APP/composer.json"; then
  php_run composer config repositories.oxidize path /oxidize/bundle
  php_run composer require -q --no-interaction 'oxidize/oxidize-bundle:@dev'
else
  php_run composer install -q --no-interaction
fi
grep -q 'Oxidize\\Bundle\\OxidizeBundle::class' "$APP/config/bundles.php"

step "prod assets (asset mapper)"
PHP_ENV=(-e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=case-study-not-secret)
php_run php bin/console asset-map:compile -q

step "databases: data/parity.sqlite (fixtures, reset by the tests), data/bench.sqlite ($BENCH_POSTS posts)"
cp "$APP/data/database.sqlite" "$APP/data/parity.sqlite"
if [ ! -f "$APP/data/bench.sqlite" ] || [ "$(cat "$APP/data/bench.posts" 2>/dev/null)" != "$BENCH_POSTS" ]; then
  php_run php /tests/scale-db.php data/database.sqlite data/bench.sqlite "$BENCH_POSTS"
  echo "$BENCH_POSTS" > "$APP/data/bench.posts"
fi

step "prod cache, warmed with the extension loaded"
rm -rf "$APP/var/cache/prod"
php_run php bin/console cache:warmup -q

step "6. check: debug:router lists the Rust routes"
ROUTES=$(php_run php bin/console debug:router)
echo "$ROUTES" | grep -E ' rust_' | sed 's/^/   /'
[ "$(grep -cE ' rust_' <<<"$ROUTES")" = 5 ] || { echo "expected 5 rust_ routes" >&2; exit 1; }
step "done"
