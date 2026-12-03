#!/usr/bin/env bash
# Realistic PHP vs Rust benchmark with real Redis and Postgres (Doctrine).
#
#   S1   push a message to a Redis list      (Rust: redis crate, no PHP call)
#   S2   Doctrine insert + last 10 orders    (Rust: calls the PHP OrderService)
#   S2b  the same SQL natively               (Rust: sqlx, no PHP call)
#   S3   dispatch a Messenger message        (Rust: calls the PHP OrderDispatcher; Redis transport)
#
# Mode A: nginx + php-fpm + opcache (prod) with the extension, port 58089.
# Mode B: oxidize-demo-server in front of the same php-fpm, port 58090.
# Everything runs with --network host on non-default ports (Docker cannot create
# networks on the dev machine): Postgres 55432, Redis 56379, php-fpm 59000.
# With Docker Desktop the "host" is the Docker VM, so curl and wrk run in
# containers too (wrk is in the realistic image).
#
# Needs the release builds (`make oxidize-ext oxidize-server`).
# Usage: bench/realistic.sh [duration-per-endpoint]
#   ROUNDS=3       interleaved rounds (medians are reported)
#   ONLY=S2        time only the endpoints whose scenario starts with this
#   PG_PERSISTENT=1  persistent PDO connections for Doctrine (php-fpm reconnects per request otherwise)
set -euo pipefail
cd "$(dirname "$0")"
DURATION=${1:-10s}
ROUNDS=${ROUNDS:-3}
ROOT="$(cd .. && pwd)"
PG_PORT=55432 REDIS_PORT=56379 A=http://127.0.0.1:58089 B=http://127.0.0.1:58090
PG=oxidize-bench-pg RD=oxidize-bench-redis APP=oxidize-bench-realistic
# CPU sets: the app (fpm + nginx + mode B server), Postgres, Redis and wrk do not share cores.
APP_CPUS=${APP_CPUS:-0-3} PG_CPUS=${PG_CPUS:-4-5} RD_CPUS=${RD_CPUS:-6} WRK_CPUS=${WRK_CPUS:-8-11}
SECRET=bench-secret
# A cache and log dir of its own (E2E scripts wipe var/cache/prod), written only by
# the host user: the warm-up runs with -u, the php-fpm workers with FPM_UID/FPM_GID.
CACHE=/work/examples/demo-app/var/bench-realistic
ENV=(-e FPM_UID="$(id -u)" -e FPM_GID="$(id -g)" -e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=bench-not-secret -e APP_CACHE_DIR="$CACHE/cache" -e APP_LOG_DIR="$CACHE/log"
     -e OXIDIZE_SERVICE_SECRET="$SECRET"
     -e OXIDIZE_BENCH_REDIS="redis://127.0.0.1:$REDIS_PORT"
     -e OXIDIZE_BENCH_PG="postgres://app:app@127.0.0.1:$PG_PORT/app" -e OXIDIZE_BENCH_PG_POOL=8
     -e OXIDIZE_FRONT_CONTROLLER=/work/examples/demo-app/public/index.php
     -e OXIDIZE_LISTEN=127.0.0.1:58090 -e OXIDIZE_FPM=127.0.0.1:59000
     -e DATABASE_URL="postgresql://app:app@127.0.0.1:$PG_PORT/app?serverVersion=16&charset=utf8${PG_PERSISTENT:+&persistent=1}")

for f in "$ROOT/target-docker/release/liboxidize_demo.so" "$ROOT/target-docker/release/oxidize-demo-server"; do
  [ -f "$f" ] || { echo "missing $f: run make oxidize-ext oxidize-server" >&2; exit 1; }
done
docker build -q -t oxidize-bench . >/dev/null
docker build -q -t oxidize-bench-realistic -f realistic.Dockerfile . >/dev/null

# Only our own, named containers are ever removed.
cleanup() { docker rm -f "$APP" "$PG" "$RD" >/dev/null 2>&1 || true; }
cleanup
[ -n "${KEEP:-}" ] || trap cleanup EXIT   # KEEP=1 leaves the containers running for debugging
docker run -d --name "$PG" --network host --cpuset-cpus "$PG_CPUS" -e POSTGRES_USER=app -e POSTGRES_PASSWORD=app \
  -e POSTGRES_DB=app postgres:16 -c port=$PG_PORT -c listen_addresses=127.0.0.1 >/dev/null
docker run -d --name "$RD" --network host --cpuset-cpus "$RD_CPUS" redis:7-alpine \
  redis-server --port $REDIS_PORT --bind 127.0.0.1 --save '' --appendonly no >/dev/null
for _ in $(seq 60); do docker exec "$PG" pg_isready -q -h 127.0.0.1 -p $PG_PORT -U app && break; sleep 0.5; done
psql() { docker exec "$PG" psql -q -At -h 127.0.0.1 -p $PG_PORT -U app app -c "$1"; }
rcli() { docker exec "$RD" redis-cli -p $REDIS_PORT "$@"; }

docker run --rm --network host -u "$(id -u):$(id -g)" "${ENV[@]}" -v "$ROOT:/work" oxidize-bench-realistic sh -c \
  'cd /work/examples/demo-app && rm -rf "$APP_CACHE_DIR" && php bin/console cache:warmup -q \
   && php bin/console doctrine:schema:update --force -q'
docker run -d --name "$APP" --network host --cpuset-cpus "$APP_CPUS" "${ENV[@]}" -v "$ROOT:/work" oxidize-bench-realistic \
  sh -c 'php-fpm -D && nginx && exec /work/target-docker/release/oxidize-demo-server' >/dev/null
curl() { docker exec "$APP" curl "$@"; }
for _ in $(seq 100); do curl -sf "$B/rust/hello/x" >/dev/null && curl -sf "$A/php/hello/x" >/dev/null && break; sleep 0.2; done

post() { curl -sS -X POST "$1"; }

# ---- Correctness: each twin produces the same responses and the same Redis/DB state.
FAIL=0
same() { # name, expected, got
  if [ -n "$2" ] && [ "$2" = "$3" ]; then echo "same $1"; else echo "DIFF $1"; diff <(echo "$2") <(echo "$3") | head -10; FAIL=1; fi
}
s1() { # base, prefix -> responses + list content
  rcli DEL oxidize:bench:queue >/dev/null
  echo "$(post "$1$2/queue/ann") $(post "$1$2/queue/bob")"
  rcli LRANGE oxidize:bench:queue 0 -1
}
s2() { # base, route -> responses + table content
  psql 'TRUNCATE bench_orders RESTART IDENTITY'
  local out=""
  for p in c1/book/1299 c1/pen/250 c2/cup/500 c1/ink/75; do out="$out$(post "$1$2/$p")"$'\n'; done
  echo "$out"; psql 'SELECT id, customer, item, amount FROM bench_orders ORDER BY id'
}
s3() { # base, prefix -> responses + stream bodies (entry ids differ by time)
  rcli DEL oxidize_messages >/dev/null
  echo "$(post "$1$2/dispatch/c1/book/1299") $(post "$1$2/dispatch/c2/pen/250")"
  rcli --raw XRANGE oxidize_messages - + | grep -v '^[0-9]*-[0-9]*$'
}
want=$(s1 "$A" /php)
same "S1 A rust" "$want" "$(s1 "$A" /rust)"; same "S1 B php" "$want" "$(s1 "$B" /php)"; same "S1 B rust" "$want" "$(s1 "$B" /rust)"
want=$(s2 "$A" /php/orders)
for t in "A /rust/orders" "A /rust/orders-native" "B /php/orders" "B /rust/orders" "B /rust/orders-native"; do
  set -- $t; base=$A; [ "$1" = B ] && base=$B
  same "S2 $1 $2" "$want" "$(s2 "$base" "$2")"
done
want=$(s3 "$A" /php)
[ -n "$want" ] && grep -q OrderPlaced <<<"$want" || { echo "S3: no message in the stream: $want"; FAIL=1; }
same "S3 A rust" "$want" "$(s3 "$A" /rust)"; same "S3 B php" "$want" "$(s3 "$B" /php)"; same "S3 B rust" "$want" "$(s3 "$B" /rust)"
[ "$FAIL" = 0 ] || { echo "correctness check failed; not timing" >&2; docker logs "$APP" 2>&1 | tail -20 >&2; exit 1; }
psql 'TRUNCATE bench_orders RESTART IDENTITY'; rcli DEL oxidize:bench:queue oxidize_messages >/dev/null

# ---- Timing: interleaved rounds (load spikes on a shared machine hit every endpoint), medians.
ENDPOINTS=( # label base template
  "S1|A|PHP $A /php/queue/{c}"                     "S1|A|Rust $A /rust/queue/{c}"
  "S1|B|PHP $B /php/queue/{c}"                     "S1|B|Rust $B /rust/queue/{c}"
  "S2|A|PHP $A /php/orders/{c}/book/1299"          "S2|A|Rust->PHP $A /rust/orders/{c}/book/1299"
  "S2b|A|Rust(sqlx) $A /rust/orders-native/{c}/book/1299"
  "S2|B|PHP $B /php/orders/{c}/book/1299"          "S2|B|Rust->PHP $B /rust/orders/{c}/book/1299"
  "S2b|B|Rust(sqlx) $B /rust/orders-native/{c}/book/1299"
  "S3|A|PHP $A /php/dispatch/{c}/book/1299"        "S3|A|Rust->PHP $A /rust/dispatch/{c}/book/1299"
  "S3|B|PHP $B /php/dispatch/{c}/book/1299"        "S3|B|Rust->PHP $B /rust/dispatch/{c}/book/1299"
)
if [ -n "${ONLY:-}" ]; then
  kept=(); for e in "${ENDPOINTS[@]}"; do [[ $e == "$ONLY"* ]] && kept+=("$e"); done; ENDPOINTS=("${kept[@]}")
fi
WRK=(docker run --rm --network host --cpuset-cpus "$WRK_CPUS" -v "$PWD:/bench:ro" oxidize-bench-realistic
     wrk -t4 -c8 --latency -s /bench/realistic-post.lua)
for e in "${ENDPOINTS[@]}"; do set -- $e; "${WRK[@]}" -d2s "$2" -- "$3" >/dev/null; done   # warm-up
OUT=$(mktemp)
for round in $(seq "$ROUNDS"); do
  for e in "${ENDPOINTS[@]}"; do
    set -- $e
    "${WRK[@]}" -d"$DURATION" "$2" -- "$3" | L="$1" python3 -c '
import os, re, sys
t = sys.stdin.read()
def ms(v, u): return float(v) * {"us": 0.001, "ms": 1, "s": 1000}[u]
rps = float(re.search(r"Requests/sec:\s+([\d.]+)", t).group(1))
p50 = re.search(r"50%\s+([\d.]+)(us|ms|s)", t).groups()
p99 = re.search(r"99%\s+([\d.]+)(us|ms|s)", t).groups()
m = re.search(r"Non-2xx or 3xx responses:\s+(\d+)", t)
print(os.environ["L"], rps, ms(*p50), ms(*p99), m.group(1) if m else 0)' >> "$OUT"
  done
  echo "round $round done" >&2
done
printf '| scenario | mode | impl | req/s (median of %s) | p50 ms | p99 ms |\n|---|---|---|---:|---:|---:|\n' "$ROUNDS"
python3 - "$OUT" "${ENDPOINTS[@]}" <<'PY'
import statistics, sys
rows = [l.split() for l in open(sys.argv[1])]
for e in sys.argv[2:]:
    label = e.split()[0]
    r = [list(map(float, x[1:])) for x in rows if x[0] == label]
    med = lambda i: statistics.median(v[i] for v in r)
    errors = sum(v[3] for v in r)
    s, mode, impl = label.split("|")
    note = f" ({errors:.0f} errors)" if errors else ""
    print(f"| {s} | {mode} | {impl}{note} | {med(0):.0f} | {med(1):.2f} | {med(2):.2f} |")
PY
echo "orders rows: $(psql 'SELECT count(*) FROM bench_orders'), stream entries: $(rcli XLEN oxidize_messages)" >&2
rm -f "$OUT"
