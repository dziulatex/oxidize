#!/usr/bin/env bash
# Mode B end-to-end: the native Rust server in front, PHP behind it, in one container.
#   PHP_MODE=fpm (default): php-fpm with the Oxidize extension; needs `make oxidize-ext oxidize-server`.
#   PHP_MODE=embed: PHP embedded in the server process, no php-fpm, no .so; needs `make oxidize-server-embed`.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT="$PWD"
NAME=oxidize-mode-b
SECRET=mode-b-test-secret
PHP_MODE=${PHP_MODE:-fpm}
ENV=(-e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=t -e OXIDIZE_SERVICE_SECRET="$SECRET"
     -e OXIDIZE_FRONT_CONTROLLER=/work/examples/demo-app/public/index.php -e DEMO_DB_PATH=/tmp/oxidize-demo.sqlite)
docker rm -f "$NAME" >/dev/null 2>&1 || true
if [ "$PHP_MODE" = embed ]; then
  # The kernel is booted (and the prod cache built) inside the embedded engine,
  # where the Oxidize module is registered in-process.
  rm -rf examples/demo-app/var/cache/prod
  docker run -d --name "$NAME" -u "$(id -u):$(id -g)" -p "127.0.0.1::8080" "${ENV[@]}" -e OXIDIZE_PHP=embed \
    -v "$ROOT:/work" oxidize-embed-dev /work/target-docker/embed/release/oxidize-demo-server >/dev/null
else
  docker build -q -t oxidize-bench bench >/dev/null
  docker run --rm -u "$(id -u):$(id -g)" "${ENV[@]}" -v "$ROOT:/work" oxidize-bench \
    sh -c 'cd /work/examples/demo-app && rm -rf var/cache/prod && php bin/console cache:warmup -q'
  docker run -d --name "$NAME" -p "127.0.0.1::8080" "${ENV[@]}" -e OXIDIZE_FPM=127.0.0.1:9000 \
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
if [ "$PHP_MODE" = embed ]; then
  # Embedded PHP: the whole Rust request is one Symfony request, so a DBAL
  # transaction spans the Rust calls: commit on Ok, rollback on Err.
  check "DBAL: transaction commits"    '"result":{"Ok":1},"rows":1'         -X POST "$B/rust/notes-tx/$KEY-ok"
  check "DBAL: transaction rolls back" '"rows":0'                           -X POST "$B/rust/notes-tx/$KEY-no?fail=1"
else
  check "DBAL: no transaction in mode B" 'DBAL transactions are not available in mode B' -X POST "$B/rust/notes-tx/$KEY"
fi
check "unknown path is Symfony 404"  'HTTP/1.1 404'                       "$B/nope"
if curl -s -i "$B/php/hello/Ann" | grep -qi 'x-oxidize-mode'; then echo "FAIL PHP route marked native"; FAIL=1; else echo "ok   PHP route not marked native"; fi
exit $FAIL
