#!/usr/bin/env bash
# Mode B end-to-end: the native Rust server in front, PHP behind it, in one container.
#   PHP_MODE=fpm (default): php-fpm with the Oxidize extension; needs `make oxidize-ext oxidize-server`.
#     Native routes run in request scopes over FastCGI (at most $SCOPES at once,
#     open timeout 1 s, cut after 3 s); the per-call fallback is checked too.
#   PHP_MODE=embed: PHP embedded in the server process, no php-fpm, no .so; needs `make oxidize-server-embed`.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"
NAME=oxidize-mode-b-$$
SECRET=mode-b-test-secret
PHP_MODE=${PHP_MODE:-fpm}
SCOPES=3
ENV=(-e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=t -e OXIDIZE_SERVICE_SECRET="$SECRET" -e OXIDIZE_ADMIN_LISTEN=0.0.0.0:9100
     -e OXIDIZE_FRONT_CONTROLLER=/work/examples/demo-app/public/index.php -e DEMO_DB_PATH=/tmp/oxidize-demo.sqlite)
docker rm -f "$NAME" >/dev/null 2>&1 || true
if [ "$PHP_MODE" = embed ]; then
  # The kernel is booted (and the prod cache built) inside the embedded engine,
  # where the Oxidize module is registered in-process.
  rm -rf examples/demo-app/var/cache/prod
  docker run -d --name "$NAME" -u "$(id -u):$(id -g)" -p "127.0.0.1::8080" -p "127.0.0.1::9100" "${ENV[@]}" -e OXIDIZE_PHP=embed \
    -v "$ROOT:/work" oxidize-embed-dev /work/target-docker/embed/release/oxidize-demo-server >/dev/null
else
  docker build -q -t oxidize-bench bench >/dev/null
  docker run --rm -u "$(id -u):$(id -g)" "${ENV[@]}" -v "$ROOT:/work" oxidize-bench \
    sh -c 'cd /work/examples/demo-app && rm -rf var/cache/prod && php bin/console cache:warmup -q'
  docker run -d --name "$NAME" -p "127.0.0.1::8080" -p "127.0.0.1::8081" -p "127.0.0.1::9100" "${ENV[@]}" -e OXIDIZE_FPM=127.0.0.1:9000 \
    -e OXIDIZE_FPM_SCOPES=$SCOPES -e OXIDIZE_SCOPE_OPEN_TIMEOUT_MS=1000 -e OXIDIZE_SCOPE_MAX_MS=3000 \
    -e FPM_UID="$(id -u)" -e FPM_GID="$(id -g)" -v "$ROOT/bench/fpm-hostuser.conf:/usr/local/etc/php-fpm.d/zzz-hostuser.conf:ro" \
    -v "$ROOT:/work" oxidize-bench sh -c 'php-fpm -D && exec /work/target-docker/release/oxidize-demo-server' >/dev/null
fi
echo "PHP_MODE=$PHP_MODE"
trap 'docker rm -f "$NAME" >/dev/null' EXIT
PORT=$(docker port "$NAME" 8080/tcp | head -1 | sed 's/.*://')
for _ in $(seq 150); do curl -s "http://127.0.0.1:$PORT/rust/hello/x" >/dev/null && break; sleep 0.2; done

FAIL=0
check() { # name, expected substring, curl args...
  local name=$1 want=$2; shift 2
  local got
  got=$(curl -s -i "$@" | tr -d '\r')
  if grep -qF -- "$want" <<<"$got"; then echo "ok   $name"; else echo "FAIL $name: expected '$want' in:"; echo "$got" | head -15; FAIL=1; fi
}
B="http://127.0.0.1:$PORT"
check "native route"                 'x-oxidize-mode: native'             "$B/rust/hello/Ann"
check "native route body"            '{"from":"rust","hello":"Ann"}'      "$B/rust/hello/Ann"
check "Rust listener on native"      'x-powered-by: oxidize'              "$B/rust/hello/Ann"
check "native 405"                   'HTTP/1.1 405'                       -X POST "$B/rust/hello/Ann"
check "Weld service wins over PHP"   'Hello, Ann! (greeted by Rust)'      "$B/rust/greet/Ann"
check "PHP route via fpm"            '{"from":"php","hello":"Ann"}'       "$B/php/hello/Ann"
check "Rust listener on PHP routes"  'x-powered-by: oxidize'              "$B/php/hello/Ann"
check "guarded: 401 from Symfony"    'HTTP/1.1 401'                       "$B/rust/admin"
check "guarded: 403 from Symfony"    'HTTP/1.1 403'                       -u user:user "$B/rust/admin"
check "guarded: served natively"     'x-oxidize-mode: native'             -u admin:admin "$B/rust/admin"
check "guarded: user passed to Rust" 'Welcome, admin'                     -u admin:admin "$B/rust/admin"
check "Rust sees user and roles"     '{"user":"user","request_user":"user","is_admin":false}' -u user:user "$B/rust/whoami"
check "parallel stats"               '"n":99991'                          "$B/rust/stats-parallel/99991"
JAR=$(mktemp)
curl -s -c "$JAR" -b "$JAR" -X POST "$B/rust/cart/add/apple" >/dev/null
check "native writes PHP session"    '["apple","pear"]'                   -c "$JAR" -b "$JAR" -X POST "$B/rust/cart/add/pear"
check "PHP reads the same session"   '{"cart":["apple","pear"]}'          -b "$JAR" "$B/php/cart"
rm -f "$JAR"
check "spoofed internal header"      'HTTP/1.1 401'                       -H "x-oxidize-authorize: $SECRET" "$B/rust/admin"
check "PHP uses Rust service"        '"engine":"rust"'                    "$B/php/quote/DE"
check "internal endpoint hidden"     'HTTP/1.1 404'                       -X POST "$B/_oxidize/services"
# Symfony bridges used natively, through the internal service endpoint.
check "Twig render (native)"         '<h1>Bridges</h1>'                   "$B/rust/page/Bridges"
check "Twig render uses rust_fn"     '<li>hello-world</li>'               "$B/rust/page/Bridges"
check "Validator: valid (native)"    'HTTP/1.1 201'                       -X POST -d '{"email":"a@example.com","age":30}' "$B/rust/signup"
check "Validator: violations"        '"path":"age"'                       -X POST -d '{"email":"a@example.com","age":12}' "$B/rust/signup"
check "Serializer: groups (native)"  '{"id":7,"product_name":"Lamp"}'     "$B/rust/product/public"
check "Deserializer: XML to Rust"    '{"id":9,"product_name":"Desk"}'     -X POST -d '<response><id>9</id><product_name>Desk</product_name></response>' "$B/rust/product-from-xml"
KEY="k$RANDOM$RANDOM"
curl -s "$B/rust/cached/$KEY" >/dev/null
check "Cache: second read is a hit"  '"computed":false'                   "$B/rust/cached/$KEY"
check "Cache: tags invalidated"      '[true,false]'                       -X POST "$B/rust/cache-tags/$KEY"
check "Events: Rust dispatches"      '"R-1 flagged by Rust","audited by PHP (status review)"' -X POST "$B/rust/order/500"
check "Events: Rust listener on PHP" '"P-1 flagged by Rust"'              -X POST "$B/php/order/250"
check "DBAL: insert and read"        '"text":"'"$KEY"'"'                   -X POST "$B/rust/notes/$KEY"
# The whole Rust request is one Symfony request (embedded engine, or a request
# scope over php-fpm), so a DBAL transaction spans the Rust calls: commit on
# Ok, rollback on Err.
check "DBAL: transaction commits"    '"result":{"Ok":1},"rows":1'         -X POST "$B/rust/notes-tx/$KEY-ok"
check "DBAL: transaction rolls back" '"rows":0'                           -X POST "$B/rust/notes-tx/$KEY-no?fail=1"
if [ "$PHP_MODE" = fpm ]; then
  . tests/lib/scope_checks.sh
  run_scope_checks 4
  run_scope_limit_checks $SCOPES
  check "scope: superglobals updated"  '"server_uri":"/rust/scope/request?q=1"' -X PUT "$B/rust/scope/request?q=1"
  check "scope: path refused outside"  'HTTP/1.1 404' -X PUT -H "x-oxidize-scope: $SECRET" -H 'content-type: application/x-oxidize-scope' "$B/_oxidize/scope"
  # PHP code reading php://input gets the body; it must not wait on the scope's channel.
  check "scope: php://input is the body" '{"input":"{\"a\":1}"}' -m 5 -H 'content-type: application/json' -d '{"a":1}' "$B/rust/scope/input"
  check "scope: php://input, multipart"  '{"input":""}' -m 5 -F 'a=1' "$B/rust/scope/input"
  # Beyond OXIDIZE_FPM_SCOPES a native request waits for the open timeout, then
  # runs on per-call requests (each call is a fresh PHP request: counts 1, 1).
  OUT=$(mktemp -d)
  for i in $(seq $((SCOPES + 1))); do curl -s "$B/rust/scope/slow/2000" >"$OUT/$i" & done; wait
  scoped=$(cat "$OUT"/* | grep -o '"counts":\[1,2\]' | wc -l)
  fallback=$(cat "$OUT"/* | grep -o '"counts":\[1,1\]' | wc -l)
  if [ "$scoped" = $SCOPES ] && [ "$fallback" = 1 ]; then echo "ok   $SCOPES scopes held, one more fell back to per-call requests"
  else echo "FAIL scope limit: $scoped scoped, $fallback per-call: $(cat "$OUT"/*)"; FAIL=1; fi
  rm -rf "$OUT"
  # A scope is cut after OXIDIZE_SCOPE_MAX_MS: its worker is freed, later calls fail.
  check "scope: cut at its time limit" 'OXIDIZE_SCOPE_MAX_MS'             "$B/rust/scope/slow/4000"
  check "scope: next request is fine"  '"counts":[1,2,3,4,5]'             "$B/rust/scope/count"
fi
# Attacks that must fail (security review findings).
. tests/lib/security_checks.sh
security_forged_frame_checks
security_access_control_checks
security_line_break_checks
security_method_override_checks
security_route_mismatch_checks scope strict
security_internal_path_checks "$SECRET"
if [ "$PHP_MODE" = fpm ]; then
  # A second server in the same container without request scopes: every
  # guarded route is authorized by the replay.
  docker exec -d -e OXIDIZE_FPM_SCOPES=0 -e OXIDIZE_LISTEN=0.0.0.0:8081 -e OXIDIZE_ADMIN_LISTEN= "$NAME" /work/target-docker/release/oxidize-demo-server
  B_SCOPED=$B; B="http://127.0.0.1:$(docker port "$NAME" 8081/tcp | head -1 | sed 's/.*://')"
  for _ in $(seq 50); do curl -s -o /dev/null "$B/rust/hello/x" && break; sleep 0.2; done
  security_route_mismatch_checks replay strict
  security_access_control_checks
  security_line_break_checks
  security_method_override_checks replay
  B=$B_SCOPED
fi
security_client_ip_checks "$NAME"
check "unknown path is Symfony 404"  'HTTP/1.1 404'                       "$B/nope"
if curl -s -i "$B/php/hello/Ann" | grep -qi 'x-oxidize-mode'; then echo "FAIL PHP route marked native"; FAIL=1; else echo "ok   PHP route not marked native"; fi
# Observability: the admin listener, request ids, the protocol handshake, the graceful shutdown.
. tests/lib/observability_checks.sh
A="http://127.0.0.1:$(docker port "$NAME" 9100/tcp | head -1 | sed 's/.*://')"
observability_checks "$A" "$PHP_MODE"
scope_symfony_checks
LOGS=$(docker logs "$NAME" 2>&1)
if grep -q 'access_control rules loaded' <<<"$LOGS"; then echo "ok   access map loaded (log)"; else echo "FAIL no 'access_control rules loaded' in the log"; FAIL=1; fi
# Symfony 7.4.25's PathRequestMatcher has the `s` flag; the bundle probes and exports it.
if grep -q 'rules (dotall: true)' <<<"$LOGS"; then echo "ok   access map regex dialect probed (dotall)"; else echo "FAIL access map without 'dotall: true' in the log"; FAIL=1; fi
if [ "$PHP_MODE" = fpm ]; then
  # Response::send() after the scope's headers went out: a deprecation on Symfony 7.4, a warning on 8.
  if grep -Eqi 'headers already sent|sendHeaders' <<<"$LOGS"; then
    echo "FAIL scope responses re-send headers:"; grep -Ei 'headers already sent|sendHeaders' <<<"$LOGS" | head -3; FAIL=1
  else echo "ok   scopes never re-send headers"; fi
fi
# A bundle deployed apart from the server (protocol 999): the server refuses to start.
OTHER=$(other_protocol_file)
code=0
if [ "$PHP_MODE" = embed ]; then
  out=$(timeout 120 docker run --rm -u "$(id -u):$(id -g)" "${ENV[@]}" -e OXIDIZE_PHP=embed -e OXIDIZE_ADMIN_LISTEN= \
    -v "$ROOT:/work" -v "$OTHER:/work/bundle/src/Protocol.php:ro" oxidize-embed-dev /work/target-docker/embed/release/oxidize-demo-server 2>&1) || code=$?
else
  out=$(timeout 60 docker run --rm "${ENV[@]}" -e OXIDIZE_FPM=127.0.0.1:9000 -e OXIDIZE_ADMIN_LISTEN= -e FPM_UID="$(id -u)" -e FPM_GID="$(id -g)" \
    -v "$ROOT/bench/fpm-hostuser.conf:/usr/local/etc/php-fpm.d/zzz-hostuser.conf:ro" -v "$ROOT:/work" -v "$OTHER:/work/bundle/src/Protocol.php:ro" \
    oxidize-bench sh -c 'php-fpm -D && sleep 1 && exec /work/target-docker/release/oxidize-demo-server' 2>&1) || code=$?
fi
rm -f "$OTHER"
protocol_mismatch_check "$out" "$code"
# Last: SIGTERM with requests in flight (stops the container).
if [ "$PHP_MODE" = embed ]; then graceful_shutdown_checks "$NAME" "$A" 1; else graceful_shutdown_checks "$NAME" "$A" $SCOPES; fi
exit $FAIL
