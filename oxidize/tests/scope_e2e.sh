#!/usr/bin/env bash
# Mode B with the embedded PHP thread pool (ZTS libphp): request scopes, the
# PHP control API and multipart uploads, end to end through oxidize-demo-server.
# Needs the oxidize-embed-zts image (docker/embed-zts.Dockerfile) and the server
# built in it:
#   docker run --rm -u $(id -u):$(id -g) -e CARGO_HOME=/repo/oxidize/.cargo-docker \
#     -e CARGO_TARGET_DIR=/repo/oxidize/target-docker/embed-zts -v $PWD:/repo \
#     -w /repo/oxidize/examples/demo-app/rust oxidize-embed-zts \
#     cargo build -q --release --features embed --bin oxidize-demo-server
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"
NAME=oxidize-scope-e2e
ADMIN=scope-admin-secret
THREADS=4
BIN=/work/target-docker/embed-zts/release/oxidize-demo-server
[ -x "$ROOT/target-docker/embed-zts/release/oxidize-demo-server" ] || { echo "build the ZTS server first (see the header)" >&2; exit 1; }
docker rm -f "$NAME" >/dev/null 2>&1 || true
# Its own cache dir: other E2E scripts wipe var/cache/prod.
docker run -d --name "$NAME" -u "$(id -u):$(id -g)" -p "127.0.0.1::8080" \
  -e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=t -e APP_CACHE_DIR=/tmp/scope-e2e-cache -e APP_LOG_DIR=/tmp/scope-e2e-log \
  -e OXIDIZE_PHP=embed -e OXIDIZE_PHP_THREADS=$THREADS -e OXIDIZE_SAPI_NAME=fpm-fcgi -e OXIDIZE_ADMIN_SECRET=$ADMIN \
  -e OXIDIZE_FRONT_CONTROLLER=/work/examples/demo-app/public/index.php \
  -v "$ROOT:/work" oxidize-embed-zts "$BIN" >/dev/null
trap 'docker rm -f "$NAME" >/dev/null' EXIT
PORT=$(docker port "$NAME" 8080/tcp | head -1 | sed 's/.*://')
B="http://127.0.0.1:$PORT"
for _ in $(seq 300); do curl -sf "$B/rust/hello/x" >/dev/null && break; sleep 0.2; done

FAIL=0
check() { # name, expected substring, curl args...
  local name=$1 want=$2; shift 2
  local got
  got=$(curl -s -i "$@" | tr -d '\r')
  if grep -qF -- "$want" <<<"$got"; then echo "ok   $name"; else echo "FAIL $name: expected '$want' in:"; echo "$got" | head -15; FAIL=1; fi
}
check "counter: 5 calls, 1..5"          "\"counts\":[1,2,3,4,5]"           "$B/rust/scope/count"
check "5 calls, one PHP request"         '"same_request":true'              "$B/rust/scope/count"
check "5 calls, no extra main request"   '"main_requests":0'                "$B/rust/scope/count"
check "next request starts at 1 again"   "\"counts\":[1,2,3,4,5]"           "$B/rust/scope/count"
check "transaction open across calls"    '"inside":1,"open_between_calls":true' -X POST "$B/rust/scope/tx/e2e-$$-a"
check "rollback persisted nothing"       '"after_rollback":0'               -X POST "$B/rust/scope/tx/e2e-$$-b"
check "guarded: 401 from Symfony"        'HTTP/1.1 401'                     "$B/rust/scope/whoami"
check "guarded: 403 for a wrong role"    'HTTP/1.1 403'                     "$B/rust/admin" -u user:user
check "guarded: user from the scope"     '{"user":"user","request_user":"user"' -u user:user "$B/rust/scope/whoami"
check "guarded: authorized once"         '"checks":[true,true,true],"main_requests":0' -u user:user "$B/rust/scope/whoami"
check "PHP fallback still works"         '{"from":"php","hello":"Ann"}'     "$B/php/hello/Ann"

# Concurrency: THREADS slow requests run side by side; one more waits, then succeeds.
parallel() { local n=$1 i; for i in $(seq "$n"); do curl -s -o /dev/null -w '%{http_code}\n' "$B/rust/scope/slow/800" & done; wait; }
CODES=$(mktemp)
ms=$( { t0=$(date +%s%N); parallel $THREADS >"$CODES"; t1=$(date +%s%N); echo $(( (t1 - t0) / 1000000 )); } )
if [ "$(grep -c '^200$' "$CODES")" = $THREADS ] && [ "$ms" -lt 1500 ]; then echo "ok   $THREADS slow scopes in parallel (${ms} ms)"; else echo "FAIL $THREADS slow scopes: ${ms} ms, codes $(tr '\n' ' ' <"$CODES")"; FAIL=1; fi
ms=$( { t0=$(date +%s%N); parallel $((THREADS + 1)) >"$CODES"; t1=$(date +%s%N); echo $(( (t1 - t0) / 1000000 )); } )
if [ "$(grep -c '^200$' "$CODES")" = $((THREADS + 1)) ] && [ "$ms" -ge 1550 ]; then echo "ok   scope $((THREADS + 1)) waited and succeeded (${ms} ms)"; else echo "FAIL $((THREADS + 1)) slow scopes: ${ms} ms, codes $(tr '\n' ' ' <"$CODES")"; FAIL=1; fi

check "fatal error in a scope is a 500"  'HTTP/1.1 500'                     "$B/rust/scope/fatal"
for i in $(seq $((THREADS * 2))); do
  check "after the fatal, run $i is clean" "\"counts\":[1,2,3,4,5]"         "$B/rust/scope/count"
done
# No leak: an admin's session and credentials never reach an anonymous request.
JAR=$(mktemp)
curl -s -c "$JAR" -b "$JAR" -X POST "$B/rust/cart/add/secret" >/dev/null
for i in $(seq $((THREADS * 2))); do
  check "anonymous sees no cart ($i)"    '{"cart":[]}'                      "$B/php/cart"
  check "anonymous is not the user ($i)" 'HTTP/1.1 401'                     "$B/rust/scope/whoami"
done
check "the session owner still has it"   '{"cart":["secret"]}'              -b "$JAR" "$B/php/cart"
rm -f "$JAR"

UP=$(mktemp); head -c 5000 /dev/urandom >"$UP"
check "multipart upload"                 '"size":5000'                      -F "title=hi" -F "doc=@$UP;type=application/x-test" "$B/php/upload"
rm -f "$UP"

check "admin: missing secret"            'HTTP/1.1 401'                     -X POST "$B/_oxidize/admin/php/reset_services"
check "admin: wrong secret"              'HTTP/1.1 403'                     -X POST -H "x-oxidize-admin: nope" "$B/_oxidize/admin/php/reset_services"
check "admin: unknown op"                'HTTP/1.1 400'                     -X POST -H "x-oxidize-admin: $ADMIN" "$B/_oxidize/admin/php/format_disk"
check "admin: GET is not allowed"        'HTTP/1.1 405'                     -H "x-oxidize-admin: $ADMIN" "$B/_oxidize/admin/php/reset_services"
# Every operation under load: no request may fail.
LOAD=$(mktemp)
( end=$((SECONDS + 600)); while [ $SECONDS -lt $end ] && [ ! -f "$LOAD.stop" ]; do
    curl -s -o /dev/null -w '%{http_code}\n' "$B/rust/scope/count"; curl -s -o /dev/null -w '%{http_code}\n' "$B/php/hello/x"
  done >>"$LOAD" ) &
LOADER=$!
sleep 0.5
for op in reset_services reboot_kernel clear_cache opcache_reset restart_engine; do
  check "admin: $op"                     '"ok":true'                        -X POST -H "x-oxidize-admin: $ADMIN" "$B/_oxidize/admin/php/$op"
done
sleep 0.5; touch "$LOAD.stop"; wait "$LOADER"
total=$(wc -l <"$LOAD"); bad=$(grep -vc '^200$' "$LOAD" || true)
if [ "$bad" = 0 ] && [ "$total" -gt 20 ]; then echo "ok   $total requests during the control operations, 0 failed"; else echo "FAIL $bad of $total requests failed during the control operations"; FAIL=1; fi
rm -f "$LOAD" "$LOAD.stop" "$CODES"
exit $FAIL
