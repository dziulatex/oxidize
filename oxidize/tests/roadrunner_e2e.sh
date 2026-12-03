#!/usr/bin/env bash
# The Oxidize extension (NTS .so) in RoadRunner workers: rr (Go) serves HTTP and
# runs long-lived PHP CLI workers (runtime/roadrunner-symfony-nyholm; config
# tests/roadrunner.rr.yaml). Needs `make oxidize-ext` and the runtimes image
# (`make oxidize-roadrunner` builds both).
#
# Phase 1 (4 workers, never recycled): the 12 FrankenPHP checks, the PHP-thread
#   check, worker RSS after 2000 and 8000 requests, and the shared store across
#   workers that rr starts with exec (no common forked parent).
# Phase 2 (2 workers, max_jobs=50): workers are recycled, Rust statics restart.
set -euo pipefail
cd "$(dirname "$0")/.."
NAME=oxidize-roadrunner-e2e
IMG=oxidize-runtimes
ENV=(-e APP_ENV=dev -e APP_DEBUG=0 -e APP_SECRET=t -e HOME=/tmp -e OXIDIZE_EXT=/work/target-docker/release/liboxidize_demo.so)
docker run --rm -u "$(id -u):$(id -g)" "${ENV[@]}" -v "$PWD:/work" $IMG \
  sh -c 'php -d extension=$OXIDIZE_EXT /work/examples/demo-app/bin/console cache:clear -q'
trap 'docker rm -f "$NAME" >/dev/null 2>&1' EXIT
start() { # workers, max_jobs
  docker rm -f "$NAME" >/dev/null 2>&1 || true
  docker run -d --name "$NAME" -u "$(id -u):$(id -g)" -p "127.0.0.1::8080" "${ENV[@]}" -e RR_WORKERS="$1" -e RR_MAX_JOBS="$2" \
    -v "$PWD:/work" $IMG rr serve -c /work/tests/roadrunner.rr.yaml -w /work/examples/demo-app >/dev/null
  B="http://127.0.0.1:$(docker port "$NAME" 8080/tcp | head -1 | sed 's/.*://')"
  wait_up
  echo "--- RoadRunner: $1 worker(s), max_jobs=$2 ($(docker exec "$NAME" rr --version | cut -d' ' -f1-3))"
}
# Bulk load runs inside the container: thousands of connections through Docker
# Desktop's host port proxy can break that container's port mapping.
in_c() { docker exec "$NAME" "$@"; }
worker_rss() { docker exec "$NAME" ps -o rss= -C php | awk '{s+=$1; n++} END {printf "%d workers, %d MB total", n, s/1024}'; }
. tests/lib/http_checks.sh

start 4 0
run_http_checks
check "PHP from a Rust thread refused" '"from_thread":{"Err"'                "$B/rust/php-from-thread"
check "PHP from the PHP thread works"  '"from_php_thread":{"Ok":"Hello, main' "$B/rust/php-from-thread"
load() { # requests per path; prints the number of non-200 answers
  local bad=0 b
  for path in /rust/hello/Ann /php/quote/DE /php/article /rust/greet/Ann; do
    b=$(in_c sh -c "seq $1 | xargs -P 8 -I{} curl -s -o /dev/null -w '%{http_code}\n' http://127.0.0.1:8080$path" | grep -vc '^200$' || true)
    bad=$((bad + b))
  done
  echo "$bad"
}
e1=$(load 500); rss0=$(worker_rss)    # warm-up: opcache, Twig and container caches fill
e2=$(load 1500); rss1=$(worker_rss)
[ $((e1 + e2)) -eq 0 ] && echo "ok   8000 requests, 0 errors; worker RSS after 2000 (warm): $rss0, after 8000: $rss1" \
  || { echo "FAIL $((e1 + e2)) of 8000 requests were not 200"; FAIL=1; }
# rr execs its workers (no common forked parent): this needs the named shared
# segment (OXIDIZE_SHARED_NAME); an anonymous region from MINIT would be per worker.
shared_store_check "RoadRunner workers (exec'd, not forked)" 200 || FAIL=1

start 2 50
out=$(in_c sh -c 'seq 300 | xargs -P 4 -I{} curl -s http://127.0.0.1:8080/rust/worker-static')
pids=$(grep -o '"pid":[0-9]*' <<<"$out" | sort -u | wc -l)
maxc=$(grep -o '"count":[0-9]*' <<<"$out" | cut -d: -f2 | sort -n | tail -1)
n=$(grep -c '"pid"' <<<"$(tr '}' '\n' <<<"$out")" || true)
if [ "$n" -eq 300 ] && [ "$pids" -ge 6 ] && [ "$maxc" -le 60 ]; then
  echo "ok   worker recycling: 300 requests, $pids worker pids, highest per-worker Rust static count $maxc (max_jobs 50; rr stops a worker a few jobs late)"
else echo "FAIL recycling: $n answers, $pids pids, max count $maxc"; FAIL=1; fi
if docker logs "$NAME" 2>&1 | grep -qiE 'segfault|panicked|fatal'; then echo "FAIL rr log:"; docker logs "$NAME" 2>&1 | tail -5; FAIL=1; fi
exit $FAIL
