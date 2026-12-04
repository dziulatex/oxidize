#!/usr/bin/env bash
# The shared store across php-fpm workers (mode A): 400 concurrent increments,
# half from Rust routes, half from PHP (Oxidize\Shared), spread over 8 workers,
# plus 100 from an unrelated CLI process (like a cron or a Messenger consumer).
# Per-worker Rust statics would give each worker its own count; the shared
# store must end at exactly 400. Needs `make oxidize-ext`.
set -euo pipefail
cd "$(dirname "$0")/.."
NAME=oxidize-shared-e2e
ENV=(-e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=t)
docker build -q -t oxidize-bench bench >/dev/null
docker rm -f "$NAME" >/dev/null 2>&1 || true
docker run --rm -u "$(id -u):$(id -g)" "${ENV[@]}" -v "$PWD:/work" oxidize-bench php /work/examples/demo-app/bin/console cache:clear -q
docker run -d --name "$NAME" -p "127.0.0.1::80" "${ENV[@]}" -v "$PWD:/work" oxidize-bench >/dev/null
trap 'docker rm -f "$NAME" >/dev/null' EXIT
PORT=$(docker port "$NAME" 80/tcp | head -1 | sed 's/.*://')
B="http://127.0.0.1:$PORT"
for _ in $(seq 50); do curl -sf "$B/php/shared" >/dev/null && break; sleep 0.2; done
start=$(curl -s "$B/php/shared" | grep -o '"visits":[0-9]*' | cut -d: -f2 || true)
start=${start:-0}
seq 400 | xargs -P 16 -I{} sh -c 'if [ $(({} % 2)) -eq 0 ]; then p=/rust/shared/incr; else p=/php/shared/incr; fi; curl -sf -X POST "'"$B"'$p" >/dev/null'
# An unrelated process (a CLI "cron", not forked from php-fpm) uses the same store.
# Like a real cron it runs as the app's user (the workers' www-data: a segment
# owned by another user is refused) in the project directory (without a kernel
# boot the default segment name comes from the working directory).
docker exec -u www-data -w /work/examples/demo-app "$NAME" php -r 'for ($i = 0; $i < 100; $i++) { \Oxidize\Shared::increment("demo:visits"); }'
# A root process does not trust a segment another user created (squatting).
if docker exec "$NAME" sh -c 'cd /work/examples/demo-app && php -r "\Oxidize\Shared::increment(\"demo:visits\");"' >/dev/null 2>&1; then
  echo "FAIL a root CLI used a segment owned by www-data"; exit 1
else echo "ok   a root CLI refuses the www-data segment"; fi
end=$(curl -s "$B/php/shared" | grep -o '"visits":[0-9]*' | cut -d: -f2)
workers=$(docker exec "$NAME" sh -c 'ls /proc | grep -c "^[0-9]*$"')
echo "visits: start=$start end=$end (expected start+500), processes in container: $workers"
[ "$end" -eq $((start + 500)) ] && echo "ok   one store for php-fpm workers, a CLI process, Rust and PHP" || { echo "FAIL"; exit 1; }
