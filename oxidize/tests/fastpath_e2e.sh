#!/usr/bin/env bash
# Mode A fast path through nginx + php-fpm (prod): `#[route(.., fast)]` routes
# are served before Symfony boots. Needs `make oxidize-ext`.
set -euo pipefail
cd "$(dirname "$0")/.."
NAME=oxidize-fastpath-e2e-$$
ENV=(-e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=t)
docker build -q -t oxidize-bench bench >/dev/null
docker rm -f "$NAME" >/dev/null 2>&1 || true
docker run --rm -u "$(id -u):$(id -g)" "${ENV[@]}" -v "$PWD:/work" oxidize-bench php /work/examples/demo-app/bin/console cache:clear -q
docker run -d --name "$NAME" -p "127.0.0.1::80" "${ENV[@]}" -v "$PWD:/work" oxidize-bench >/dev/null
trap 'docker rm -f "$NAME" >/dev/null' EXIT
PORT=$(docker port "$NAME" 80/tcp | head -1 | sed 's/.*://')
B="http://127.0.0.1:$PORT"
up=0; for _ in $(seq 300); do curl -s -o /dev/null "$B/fast/hello/x" && { up=1; break; }; sleep 0.2; done
[ "$up" = 1 ] || { echo "FAIL the server did not answer within 60 s"; docker logs "$NAME" 2>&1 | tail -20; exit 1; }
FAIL=0
check() {
  local name=$1 want=$2; shift 2
  local got; got=$(curl -s -i "$@" | tr -d '\r' || true)
  if grep -qiF -- "$want" <<<"$got"; then echo "ok   $name"; else echo "FAIL $name: expected '$want' in:"; echo "$got" | head -12; FAIL=1; fi
}
check "fast route, no PHP"          '{"from":"rust (fast)","hello":"Ann"}' "$B/fast/hello/Ann"
check "Rust listener on fast route" 'x-powered-by: oxidize'                "$B/fast/hello/Ann"
check "lazy Symfony for a service"  'Hello, Ann! (greeted by PHP)'         "$B/fast/greet/Ann"
check "guarded: 401 by Symfony"     'HTTP/1.1 401'                         "$B/fast/admin"
check "guarded: 403 by Symfony"     'HTTP/1.1 403'                         -u user:user "$B/fast/admin"
check "guarded: granted"            'Fast welcome, admin'                  -u admin:admin "$B/fast/admin"
check "user on demand"              '{"user":"user"}'                      -u user:user "$B/fast/whoami"
check "anonymous on demand"         '{"user":null}'                        "$B/fast/whoami"
check "wrong method -> Symfony 405" 'HTTP/1.1 405'                         -X POST "$B/fast/hello/Ann"
check "non-fast routes unchanged"   '{"from":"php","hello":"Ann"}'         "$B/php/hello/Ann"
JAR=$(mktemp)
curl -s -c "$JAR" -b "$JAR" -X POST "$B/fast/cart/add/apple" >/dev/null
check "fast path writes session"    '["apple","pear"]'                     -c "$JAR" -b "$JAR" -X POST "$B/fast/cart/add/pear"
check "PHP reads the same session"  '{"cart":["apple","pear"]}'            -b "$JAR" "$B/php/cart"
rm -f "$JAR"
check "fast path is marked"         'x-oxidize-fast: 1'                    "$B/fast/hello/Ann"
check "replace: PHP route -> Rust"  '{"text":"Hello, Ann! (greeted by PHP)"}' "$B/legacy/greet/Ann"
check "replace: on the fast path"   'x-oxidize-fast: 1'                    "$B/legacy/greet/Ann"
check "glob in fast_routes"         'x-oxidize-fast: 1'                    "$B/rust/stats/10"
# Mode A baseline of the mode B access_control checks (security review HIGH 2).
check "access_control on a Rust route" 'HTTP/1.1 401'                      "$B/rust/reports/summary"
check "access_control: granted"     'Reports for admin'                    -u admin:admin "$B/rust/reports/summary"
# Security review HIGH 4: Symfony's router matches fast_sec_item_show (open) for
# this URL; the fast handler (ROLE_ADMIN) must not run on that authorization.
check "fast: shadowed guarded route 401" 'HTTP/1.1 401'                      "$B/fast/sec/items/admin"
if curl -s "$B/fast/sec/items/admin" | grep -q 'Fast items admin'; then echo "FAIL fast: shadowed guarded route ran"; FAIL=1; else echo "ok   fast: shadowed guarded route never runs"; fi
if curl -s -i "$B/rust/hello/Ann" | grep -qi 'x-oxidize-fast'; then echo "FAIL non-fast Rust route on fast path"; FAIL=1; else echo "ok   non-fast Rust route stays on Symfony"; fi
if [ "${BENCH:-0}" = 1 ]; then
  for path in /php/hello/x /rust/hello/x /fast/hello/x /fast/greet/x; do
    wrk -t2 -c8 -d2s "$B$path" >/dev/null
    printf '%-18s ' "$path"; wrk -t4 -c8 -d6s --latency "$B$path" | awk '/Requests\/sec/ {r=$2} / 50%/ {p=$2} END {printf "%8.0f req/s  p50 %s\n", r, p}'
  done
fi
exit $FAIL
