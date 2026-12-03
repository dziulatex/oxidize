#!/usr/bin/env bash
# weld-orm <-> Doctrine interop E2E, on PostgreSQL and SQLite.
#
#   1. Doctrine creates the schema and seeds entities with associations (app:orm-e2e seed);
#   2. schema_check: Rust entities vs Doctrine's metadata and vs the live schema;
#   3. PHP and Rust each dump every row (with associations) to canonical JSON: must be equal;
#   4. Rust persists/updates/removes (orm-e2e mutate); dumps compared again;
#   5. Doctrine updates rows Rust created (app:orm-e2e php-mutate); dumps compared again.
#
# PHP runs in the weld-orm-php image (docker/orm-php.Dockerfile, pdo_pgsql), PostgreSQL in
# postgres:17-alpine published on 127.0.0.1:$PG_PORT; both as the host user.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$HERE/../../.." && pwd)"
APP="$ROOT/oxidize/examples/demo-app"
WELD="$ROOT/weld"
PG_PORT="${PG_PORT:-}"   # empty = let Docker pick a free port (fixed ports fail on some Docker Desktop setups)
PG_NAME="weld-orm-e2e-pg"
OUT="$(mktemp -d)"
DBS="${E2E_DATABASES:-sqlite postgres}"

cleanup() { docker rm -f "$PG_NAME" >/dev/null 2>&1 || true; rm -rf "$OUT"; }
trap cleanup EXIT

docker build --network host -q -t weld-orm-php -f "$ROOT/docker/orm-php.Dockerfile" "$ROOT/docker" >/dev/null
(cd "$APP" && { test -f vendor/autoload.php || composer install -q; })
(cd "$WELD" && PATH="$HOME/.cargo/bin:$PATH" cargo build -q -p orm-demo --bin orm-e2e)
BIN="$WELD/target/debug/orm-e2e"

php() {
    # PHP reaches Postgres by container IP on the default bridge (PHP_DATABASE_URL);
    # Rust on the host uses the published port (DATABASE_URL).
    docker run --rm -u "$(id -u):$(id -g)" -e DATABASE_URL="${PHP_DATABASE_URL:-$DATABASE_URL}" -e APP_ENV=dev \
        -v "$ROOT:$ROOT" -v "$OUT:$OUT" -w "$APP" weld-orm-php php bin/console "$@"
}

compare() {
    php app:orm-e2e dump "$OUT/php.json" >/dev/null
    "$BIN" dump "$OUT/rust.json"
    python3 "$HERE/compare.py" "$OUT/php.json" "$OUT/rust.json" "$1 / $DB"
}

for DB in $DBS; do
    echo "=== $DB"
    case "$DB" in
        sqlite)
            rm -f "$APP/var/orm_e2e.db"
            export DATABASE_URL="sqlite:///$APP/var/orm_e2e.db"
            unset PHP_DATABASE_URL
            ;;
        postgres)
            docker rm -f "$PG_NAME" >/dev/null 2>&1 || true
            # Published port: reachable from the host (Rust) and from --network host (PHP).
            docker run -d --rm --name "$PG_NAME" -p "127.0.0.1:${PG_PORT}:5432" -u "$(id -u):$(id -g)" \
                -v /etc/passwd:/etc/passwd:ro -e PGDATA=/tmp/pgdata -e POSTGRES_PASSWORD=app \
                -e POSTGRES_USER=app -e POSTGRES_DB=app postgres:17-alpine >/dev/null
            for _ in $(seq 60); do
                docker exec "$PG_NAME" pg_isready -q -h 127.0.0.1 -p 5432 -U app && break
                sleep 0.5
            done
            sleep 1
            PG_PORT=$(docker port "$PG_NAME" 5432/tcp | head -1 | sed 's/.*://')
            PG_IP=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' "$PG_NAME")
            export DATABASE_URL="postgresql://app:app@127.0.0.1:$PG_PORT/app?serverVersion=17&charset=utf8"
            export PHP_DATABASE_URL="postgresql://app:app@$PG_IP:5432/app?serverVersion=17&charset=utf8"
            ;;
    esac
    php doctrine:schema:create -q
    # The committed metadata (codegen input) must match what Doctrine exports now.
    php oxidize:orm:export-metadata -o "$OUT/metadata.json" >/dev/null
    python3 -c 'import json,sys; a,b=(json.load(open(p)) for p in sys.argv[1:]); [d.pop("platform") for d in (a,b)]; sys.exit(a!=b and "doctrine-metadata.json is stale: re-export it and re-run codegen")' "$OUT/metadata.json" "$HERE/doctrine-metadata.json"
    php app:orm-e2e seed
    (cd "$HERE" && "$BIN" check doctrine-metadata.json)
    compare "seeded by Doctrine"
    "$BIN" mutate
    compare "after Rust persist/update/remove"
    php app:orm-e2e php-mutate
    compare "after Doctrine update of Rust rows"
    [ "$DB" = postgres ] && docker rm -f "$PG_NAME" >/dev/null
done
echo "weld-orm interop E2E passed ($DBS)"
