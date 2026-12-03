#!/usr/bin/env bash
# The Oxidize extension (NTS .so) under a Swoole HTTP server, through the
# Symfony runtime integration runtime/swoole (front controller public/swoole.php).
# Needs `make oxidize-ext` and the runtimes image (`make oxidize-swoole` builds both).
#
# Phase 1 (4 workers, Swoole's default hooks = none): the 12 FrankenPHP checks,
#   the shared store across forked Swoole workers, the PHP-thread check.
# Phase 2 (1 worker, no hooks): Rust code that blocks blocks the worker.
# Phase 3 (1 worker, SWOOLE_HOOK_ALL): PHP called from Rust may yield its
#   coroutine; other requests then run in the same worker, Rust frames intact.
set -euo pipefail
cd "$(dirname "$0")/.."
NAME=oxidize-swoole-e2e
EXT=/work/target-docker/release/liboxidize_demo.so
IMG=oxidize-runtimes
ENV=(-e APP_ENV=dev -e APP_DEBUG=0 -e APP_SECRET=t -e SWOOLE_HOST=0.0.0.0 -e SWOOLE_PORT=8080)
docker run --rm -u "$(id -u):$(id -g)" "${ENV[@]}" -v "$PWD:/work" $IMG php -d extension=$EXT /work/examples/demo-app/bin/console cache:clear -q
trap 'docker rm -f "$NAME" >/dev/null 2>&1' EXIT
start() { # workers, hooks
  docker rm -f "$NAME" >/dev/null 2>&1 || true
  docker run -d --name "$NAME" -u "$(id -u):$(id -g)" -p "127.0.0.1::8080" "${ENV[@]}" -e SWOOLE_WORKERS="$1" -e SWOOLE_HOOKS="$2" \
    -v "$PWD:/work" $IMG php -d extension=swoole -d extension=$EXT /work/examples/demo-app/public/swoole.php >/dev/null
  B="http://127.0.0.1:$(docker port "$NAME" 8080/tcp | head -1 | sed 's/.*://')"
  wait_up
  echo "--- Swoole: $1 worker(s), hooks: ${2:-none}"
}
ms_since() { echo $(( ($(date +%s%N) - $1) / 1000000 )); }
. tests/lib/http_checks.sh

start 4 ""
docker exec "$NAME" php -d extension=swoole -r 'echo "swoole ", phpversion("swoole"), ", PHP ", PHP_VERSION, PHP_ZTS ? " ZTS" : " NTS", "\n";'
run_http_checks
shared_store_check "Swoole workers" 200 || FAIL=1
check "PHP from a Rust thread refused" '"from_thread":{"Err"'                "$B/rust/php-from-thread"
check "PHP from the PHP thread works"  '"from_php_thread":{"Ok":"Hello, main' "$B/rust/php-from-thread"
pids=$(seq 40 | xargs -P 8 -I{} curl -s "$B/rust/worker-static" | grep -o '"pid":[0-9]*' | sort -u | wc -l)
echo "info Rust static is per worker: 40 requests saw $pids distinct worker pids, each with its own count"

start 1 ""
(curl -s -o /dev/null "$B/rust/sleep/1000" &)
sleep 0.1; t=$(date +%s%N); curl -s -o /dev/null "$B/rust/hello/x"; blocked=$(ms_since "$t")
[ "$blocked" -ge 500 ] && echo "ok   blocking Rust blocks the worker: a 1 s Rust sleep delayed another request by $blocked ms" \
  || { echo "FAIL expected the 1 s Rust sleep to delay another request, it took $blocked ms"; FAIL=1; }
sleep 1
t=$(date +%s%N); out=$(seq 10 | xargs -P 10 -I{} curl -s "$B/rust/greet-slow/n{}/300"); serial=$(ms_since "$t")
echo "info no hooks: 10 parallel requests (Rust -> PHP usleep 300 ms) took $serial ms (one at a time)"

start 1 all
(curl -s -o /dev/null "$B/rust/sleep/1000" &)
sleep 0.1; t=$(date +%s%N); curl -s -o /dev/null "$B/rust/hello/x"; blocked=$(ms_since "$t")
[ "$blocked" -ge 500 ] && echo "ok   hooks do not help Rust code: still delayed by $blocked ms" \
  || { echo "FAIL expected the Rust sleep to block even with hooks, $blocked ms"; FAIL=1; }
sleep 1
t=$(date +%s%N); out=$(seq 10 | xargs -P 10 -I{} curl -s "$B/rust/greet-slow/n{}/300"); conc=$(ms_since "$t")
okn=0; for n in $(seq 10); do grep -qF "Hello, n$n! (slowly" <<<"$out" && okn=$((okn + 1)); done
if [ "$okn" -eq 10 ] && [ "$conc" -lt 1500 ]; then
  echo "ok   coroutines yield inside PHP called from Rust: 10 x 300 ms in $conc ms, all 10 answers correct"
else echo "FAIL hooked yield inside Rust -> PHP: $okn/10 correct in $conc ms"; FAIL=1; fi
run_http_checks
W=$(mktemp)
curl -s -u admin:admin "$B/rust/whoami-slow/400" > "$W" &
sleep 0.1; curl -s -o /dev/null -u user:user "$B/rust/whoami-slow/0"; wait
w=$(cat "$W"); rm -f "$W"
if grep -qF '"request_user":"admin","before":"admin","after":"user"' <<<"$w"; then
  echo "info hazard reproduced: with hooks, ctx.current_user() after a yield saw another request's user ($w); Request.user stays correct"
else echo "info interleaving not reproduced this run: $w"; fi
if docker logs "$NAME" 2>&1 | grep -qiE 'segfault|fatal|panicked'; then echo "FAIL server log:"; docker logs "$NAME" 2>&1 | tail -5; FAIL=1; fi
exit $FAIL
