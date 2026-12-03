#!/usr/bin/env bash
# The Oxidize extension on FrankenPHP: thread-safe (ZTS) PHP 8.4, many PHP
# threads in one process. MODE=classic (default) or MODE=worker (the kernel
# stays booted between requests). Needs the ZTS extension:
#   make oxidize-ext-zts
set -euo pipefail
cd "$(dirname "$0")/.."
MODE=${MODE:-classic}
NAME=oxidize-frankenphp-e2e
EXT=/work/target-docker/zts/release/liboxidize_demo.so
docker rm -f "$NAME" >/dev/null 2>&1 || true
ENV=(-e APP_ENV=dev -e APP_DEBUG=0 -e APP_SECRET=t -e XDG_CONFIG_HOME=/tmp -e XDG_DATA_HOME=/tmp)
INI="-d extension=$EXT"
docker run --rm -u "$(id -u):$(id -g)" "${ENV[@]}" -v "$PWD:/work" oxidize-frankenphp-dev \
  php $INI /work/examples/demo-app/bin/console cache:clear -q
if [ "$MODE" = worker ]; then
  CMD="frankenphp php-server --listen :8080 -r /work/examples/demo-app/public --worker /work/examples/demo-app/public/index.php"
  # Symfony 7.4 runtime switches to FrankenPhpWorkerRunner by itself (FRANKENPHP_WORKER).
else
  CMD="frankenphp php-server --listen :8080 -r /work/examples/demo-app/public"
fi
docker run -d --name "$NAME" -u "$(id -u):$(id -g)" -p "127.0.0.1::8080" "${ENV[@]}" -e PHP_INI_SCAN_DIR=/work/dev/zts \
  -v "$PWD:/work" oxidize-frankenphp-dev sh -c "$CMD" >/dev/null
trap 'docker rm -f "$NAME" >/dev/null' EXIT
PORT=$(docker port "$NAME" 8080/tcp | head -1 | sed 's/.*://')
B="http://127.0.0.1:$PORT"
for _ in $(seq 100); do curl -s -o /dev/null "$B/rust/hello/x" && break; sleep 0.2; done
echo "MODE=$MODE"
FAIL=0
check() {
  local name=$1 want=$2; shift 2
  local got; got=$(curl -s -i "$@" | tr -d '\r')
  if grep -qiF -- "$want" <<<"$got"; then echo "ok   $name"; else echo "FAIL $name: expected '$want' in:"; echo "$got" | head -12; FAIL=1; fi
}
check "Rust route"                '{"from":"rust","hello":"Ann"}'   "$B/rust/hello/Ann"
check "Rust listener"             'x-powered-by: oxidize'           "$B/php/hello/Ann"
check "is_granted 401"            'HTTP/1.1 401'                    "$B/rust/admin"
check "is_granted user"           'Welcome, admin'                  -u admin:admin "$B/rust/admin"
check "PHP service from Rust"     'greeted by PHP'                  "$B/rust/greet/Ann"
check "PHP uses Rust service"     '"engine":"rust"'                 "$B/php/quote/DE"
check "Twig + rust_fn"            'data-slug="rust-inside-symfony"' "$B/php/article"
check "parallel threads"          '"n":99991'                       "$B/rust/stats-parallel/99991"
JAR=$(mktemp)
curl -s -c "$JAR" -b "$JAR" -X POST "$B/rust/cart/add/apple" >/dev/null
check "session Rust -> PHP"       '{"cart":["apple"]}'              -b "$JAR" "$B/php/cart"
check "session not leaked"        '{"cart":[]}'                     "$B/php/cart"
rm -f "$JAR"
head -c 3000 /dev/urandom > /tmp/oxidize-bin.$$
got=$(curl -s -X POST --data-binary @/tmp/oxidize-bin.$$ -H 'content-type: application/octet-stream' "$B/rust/echo" | sha1sum)
want=$(sha1sum < /tmp/oxidize-bin.$$); rm -f /tmp/oxidize-bin.$$
[ "$got" = "$want" ] && echo "ok   binary echo" || { echo "FAIL binary echo"; FAIL=1; }
before=$(curl -s "$B/php/shared" | grep -o '"visits":[0-9]*' | cut -d: -f2 || true); before=${before:-0}
seq 200 | xargs -P 16 -I{} curl -sf -X POST "$B/rust/shared/incr" -o /dev/null
after=$(curl -s "$B/php/shared" | grep -o '"visits":[0-9]*' | cut -d: -f2)
[ "$after" -eq $((before + 200)) ] && echo "ok   shared store across PHP threads" || { echo "FAIL shared store: $before -> $after"; FAIL=1; }
exit $FAIL
