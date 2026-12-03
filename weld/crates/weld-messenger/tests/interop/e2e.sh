#!/usr/bin/env bash
# weld-messenger ↔ Symfony Messenger interop E2E, on Doctrine (SQLite and PostgreSQL) and Redis.
#
#   weld/crates/weld-messenger/tests/interop/e2e.sh [doctrine] [postgres] [redis]
#
# PHP (the demo app, oxidize/examples/demo-app) runs in the weld-messenger-php image
# (docker/messenger.Dockerfile); the Rust worker is weld/examples/messenger-interop on the
# host. Both share one database (Doctrine transport + interop_log table): the SQLite file
# var/interop.db, or a postgres:16 container published on 127.0.0.1:$PG_PORT; the Redis run
# uses a redis:7 container published on 127.0.0.1:$REDIS_PORT (results still go to SQLite).
# Containers use published ports on the default bridge: with Docker Desktop, --network host
# containers are not reachable from the WSL host where the Rust worker runs.
#
# Scenarios per backend:
#   a) PHP dispatches OrderPlaced        → Rust worker handles it (row in interop_log)
#   b) Rust dispatches InvoiceRequested  → PHP messenger:consume handles it
#   c) delayed messages, both directions (DelayStamp 2 s)
#   d) a failing handler on each side: retries (2, 200 ms ×2), then the failure transport,
#      read back by the other language
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../../../../.." && pwd)
APP=$ROOT/oxidize/examples/demo-app
BIN=$ROOT/weld/target/debug/messenger-interop
REDIS_PORT=${REDIS_PORT:-56391}
REDIS_NAME=weld-messenger-e2e-redis
PG_PORT=${PG_PORT:-56432}
PG_NAME=weld-messenger-e2e-pg
CARGO=${CARGO:-$HOME/.cargo/bin/cargo}
BACKENDS=("$@")
[ ${#BACKENDS[@]} -eq 0 ] && BACKENDS=(doctrine postgres redis)

PASS=0
FAIL=0
RESULTS=()

cleanup() { docker rm -f "$REDIS_NAME" "$PG_NAME" >/dev/null 2>&1 || true; }
trap cleanup EXIT

php() {
    docker run --rm --network host -u "$(id -u):$(id -g)" -v "$ROOT:$ROOT" -w "$APP" \
        -e DATABASE_URL -e INTEROP_RUST_DSN -e INTEROP_PHP_DSN -e INTEROP_FAILED_DSN \
        weld-messenger-php php -d memory_limit=512M bin/console "$@"
}

rust() { "$BIN" "$@"; }

# sql QUERY: first column of the first row, from the backend's database.
sql() {
    if [ "$BACKEND" = postgres ]; then
        docker exec "$PG_NAME" psql -U app -d app -tAc "$1"
    else
        python3 -c "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); print(c.execute(sys.argv[2]).fetchone()[0])" "$APP/var/interop.db" "$1"
    fi
}
# j PATH...: SQL extracting a JSON value of interop_log.payload (`j orderId`, `j items 2`).
j() {
    if [ "$BACKEND" = postgres ]; then
        local e="payload::json"; local k
        for k in "${@:1:$#-1}"; do e="$e->'$k'"; done
        local last=${*: -1}
        if [[ $last =~ ^[0-9]+$ ]]; then echo "($e->>$last)"; else echo "($e->>'$last')"; fi
    else
        local p='$'; local k
        for k in "$@"; do if [[ $k =~ ^[0-9]+$ ]]; then p="$p[$k]"; else p="$p.$k"; fi; done
        echo "json_extract(payload, '$p')"
    fi
}

check() {
    local name=$1 ok=$2 detail=${3:-}
    if [ "$ok" = 1 ]; then PASS=$((PASS + 1)); RESULTS+=("PASS  $BACKEND  $name"); echo "  PASS $name $detail"
    else FAIL=$((FAIL + 1)); RESULTS+=("FAIL  $BACKEND  $name  $detail"); echo "  FAIL $name $detail"; fi
}

now_ms() { date +%s%3N; }

echo "== build"
docker image inspect weld-messenger-php >/dev/null 2>&1 || docker build -q -t weld-messenger-php -f "$ROOT/docker/messenger.Dockerfile" "$ROOT/docker"
(cd "$APP" && { test -f vendor/autoload.php || composer install -q --no-scripts; })
(cd "$ROOT/weld" && "$CARGO" build -q -p messenger-interop)

for BACKEND in "${BACKENDS[@]}"; do
    echo "== $BACKEND"
    export DATABASE_URL="sqlite:///$APP/var/interop.db"
    rm -f "$APP/var/interop.db"
    if [ "$BACKEND" = postgres ]; then
        cleanup
        docker run -d --name "$PG_NAME" -p "127.0.0.1:$PG_PORT:5432" -u "$(id -u):$(id -g)" -e PGDATA=/tmp/pgdata \
            -e POSTGRES_USER=app -e POSTGRES_PASSWORD=app -e POSTGRES_DB=app postgres:16-alpine >/dev/null
        for _ in $(seq 100); do
            docker exec "$PG_NAME" psql -U app -d app -c 'select 1' >/dev/null 2>&1 && break; sleep 0.3
        done
        export DATABASE_URL="postgresql://app:app@127.0.0.1:$PG_PORT/app?serverVersion=16&charset=utf8"
        # PHP's PostgreSqlConnection LISTENs; without notifications it only re-checks for
        # delayed messages every check_delayed_interval (default 60 s)
        export INTEROP_RUST_DSN="doctrine://default?queue_name=interop_rust&check_delayed_interval=500"
        export INTEROP_PHP_DSN="doctrine://default?queue_name=interop_php&check_delayed_interval=500"
        export INTEROP_FAILED_DSN="doctrine://default?queue_name=failed"
    elif [ "$BACKEND" = redis ]; then
        cleanup
        docker run -d --name "$REDIS_NAME" -p "127.0.0.1:$REDIS_PORT:6379" -u "$(id -u):$(id -g)" redis:7-alpine \
            redis-server --save '' --appendonly no >/dev/null
        for _ in $(seq 50); do docker exec "$REDIS_NAME" redis-cli ping >/dev/null 2>&1 && break; sleep 0.2; done
        R=redis://127.0.0.1:$REDIS_PORT
        # distinct consumer names per language, one stream per transport
        export INTEROP_RUST_DSN="$R/interop_rust/symfony/rust-worker"
        export INTEROP_PHP_DSN="$R/interop_php/symfony/php-worker"
        export INTEROP_FAILED_DSN="$R/failed/symfony/failed-reader"
    else
        export INTEROP_RUST_DSN="doctrine://default?queue_name=interop_rust"
        export INTEROP_PHP_DSN="doctrine://default?queue_name=interop_php"
        export INTEROP_FAILED_DSN="doctrine://default?queue_name=failed"
    fi
    php app:interop:setup
    # Only the interop transports: the demo app also defines others (benchmark,
    # runtime tests) whose Redis is not running here.
    for t in interop_rust interop_php failed; do php messenger:setup-transports -q "$t"; done

    echo "-- a) PHP dispatches, Rust handles"
    php app:interop:dispatch order a-1
    rust consume interop_rust --limit 1 --time-limit 20
    n=$(sql "select count(*) from interop_log where handled_by='rust' and message='OrderPlaced' and $(j orderId) = 'a-1' and $(j items 2) = 'zażółć' and $(j note) = 'gift \"wrap\"'")
    check "a PHP->Rust OrderPlaced handled by Rust" "$([ "$n" = 1 ] && echo 1 || echo 0)" "(rows=$n)"

    echo "-- b) Rust dispatches, PHP handles"
    rust dispatch invoice b-1
    php messenger:consume interop_php --limit=1 --time-limit=20 -q
    n=$(sql "select count(*) from interop_log where handled_by='php' and message='InvoiceRequested' and $(j orderId) = 'b-1' and $(j currency) = 'EUR'")
    check "b Rust->PHP InvoiceRequested handled by PHP" "$([ "$n" = 1 ] && echo 1 || echo 0)" "(rows=$n)"

    echo "-- c) delayed messages"
    t0=$(now_ms)
    php app:interop:dispatch order c-1 --delay=2000
    rust consume interop_rust --limit 1 --time-limit 20 --sleep-ms 100
    at=$(sql "select created_at from interop_log where $(j orderId) = 'c-1'")
    waited=$(( $(date -d "$at UTC" +%s%3N) - t0 ))
    check "c PHP->Rust DelayStamp 2000 ms honoured" "$([ "$waited" -ge 1500 ] && echo 1 || echo 0)" "(handled after ${waited} ms)"
    t0=$(now_ms)
    rust dispatch invoice c-2 --delay 2000
    php messenger:consume interop_php --limit=1 --time-limit=20 --sleep=0.1 -q
    at=$(sql "select created_at from interop_log where $(j orderId) = 'c-2'")
    waited=$(( $(date -d "$at UTC" +%s%3N) - t0 ))
    check "c Rust->PHP DelayStamp 2000 ms honoured" "$([ "$waited" -ge 1500 ] && echo 1 || echo 0)" "(handled after ${waited} ms)"

    echo "-- d) retries, then the failure transport"
    php app:interop:dispatch failing d-1
    out=$(rust consume interop_rust --limit 3 --time-limit 30 --sleep-ms 50)
    echo "$out"
    tries=$(sql "select string_agg(retry_count::text, ',' order by id) from interop_log where handled_by='rust' and $(j id) = 'd-1'" 2>/dev/null || true)
    [ "$BACKEND" = postgres ] || tries=$(sql "select group_concat(retry_count) from interop_log where handled_by='rust' and $(j id) = 'd-1'")
    check "d Rust worker retries a PHP message (retry_count 0,1,2)" "$([ "$tries" = "0,1,2" ] && echo 1 || echo 0)" "($tries; $out)"
    if [ "$BACKEND" != redis ]; then
        shown=$(php messenger:failed:show --max=5 2>&1 || true)
        check "d PHP messenger:failed:show lists the Rust failure" \
            "$(grep -q 'rust handler failed for task "d-1"' <<<"$shown" && echo 1 || echo 0)"
    fi
    peek=$(php app:interop:failed-peek --limit=5)
    echo "$peek"
    check "d PHP decodes the failure envelope written by Rust" \
        "$(grep -q 'class=App\\Message\\Interop\\FailingTask from=interop_rust retries=3 error_class=weld_messenger::HandlerError error="rust handler failed for task "d-1""' <<<"$peek" && echo 1 || echo 0)"

    rust dispatch failing d-2 --transport interop_php
    php messenger:consume interop_php --limit=3 --time-limit=30 --sleep=0.05 -q || true
    n=$(sql "select count(*) from interop_log where handled_by='php' and $(j id) = 'd-2'")
    check "d PHP worker retries a Rust message (3 attempts)" "$([ "$n" = 3 ] && echo 1 || echo 0)" "(attempts=$n)"
    shown=$(rust failed:show --limit 5)
    echo "$shown"
    check "d Rust decodes the failure envelope written by PHP (with FlattenException)" \
        "$(grep -q 'class=App\\Message\\Interop\\FailingTask from=interop_php retries=3 error_class=RuntimeException error="php handler failed for task "d-2"" php_trace=true' <<<"$shown" && echo 1 || echo 0)"

    if [ "$BACKEND" = doctrine ]; then
        echo "-- graceful stop on SIGTERM"
        t0=$(now_ms)
        "$BIN" consume interop_rust --time-limit 60 --sleep-ms 1000 & pid=$!
        sleep 1
        kill -TERM "$pid"
        status=0; wait "$pid" || status=$?
        took=$(( $(now_ms) - t0 ))
        check "Rust worker stops cleanly on SIGTERM" "$([ "$status" = 0 ] && [ "$took" -lt 5000 ] && echo 1 || echo 0)" "(exit=$status after ${took} ms)"
    fi

    left=$(sql "select count(*) from messenger_messages" 2>/dev/null || echo 0)
    if [ "$BACKEND" != redis ]; then
        check "queues drained (messenger_messages empty)" "$([ "$left" = 0 ] && echo 1 || echo 0)" "(rows=$left)"
    else
        len=$(docker exec "$REDIS_NAME" redis-cli eval "return redis.call('XLEN','interop_rust')+redis.call('XLEN','interop_php')+redis.call('XLEN','failed')+redis.call('ZCARD','interop_rust__queue')+redis.call('ZCARD','interop_php__queue')" 0)
        check "queues drained (streams and delay sets empty)" "$([ "$len" = 0 ] && echo 1 || echo 0)" "(entries=$len)"
    fi
done

echo
echo "== results"
printf '%s\n' "${RESULTS[@]}"
echo "passed=$PASS failed=$FAIL"
[ "$FAIL" = 0 ]
