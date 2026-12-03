#!/usr/bin/env bash
# Long php-fpm run: nginx + php-fpm (8 static workers, opcache, APP_ENV=prod)
# with the Oxidize extension, REQUESTS requests (default 50k) through ab over a
# mix of Rust routes, PHP routes using Rust, and PHP services called from Rust.
#  Phase 1: pm.max_requests=500, so workers are recycled all the time. Checks: no
#    failed or non-2xx request, worker RSS stays flat, the shared store keeps every
#    increment across recycled workers, and a Rust static restarts per worker.
#  Phase 2: pm.max_requests=0 (never recycled), LEAK_REQUESTS requests: per-worker
#    RSS after warm-up vs at the end, i.e. whether a request leaks.
# Needs `make oxidize-ext`; `make oxidize-fpm-longrun` builds the images too.
set -euo pipefail
cd "$(dirname "$0")/.."
REQUESTS=${REQUESTS:-50000}
LEAK_REQUESTS=${LEAK_REQUESTS:-16000}
NAME=oxidize-fpm-longrun
APP=/work/examples/demo-app
ENV=(-e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=t -e APP_CACHE_DIR=$APP/var/fpm-longrun-cache -e APP_LOG_DIR=$APP/var/fpm-longrun-log)
# Warm everything (container, routes, Twig templates) as the host user, so the
# www-data workers have nothing to write into the tree.
docker run --rm -u "$(id -u):$(id -g)" "${ENV[@]}" -v "$PWD:/work" -w $APP oxidize-fpm-longrun \
  sh -c 'rm -rf var/fpm-longrun-cache && php bin/console cache:warmup -q'
trap 'docker rm -f "$NAME" >/dev/null 2>&1 || true' EXIT
B=http://127.0.0.1
FAIL=0
start() { # max_requests
  docker rm -f "$NAME" >/dev/null 2>&1 || true
  docker run -d --name "$NAME" "${ENV[@]}" -e FPM_MAX_REQUESTS="$1" -v "$PWD:/work" oxidize-fpm-longrun >/dev/null
  for _ in $(seq 100); do docker exec "$NAME" curl -sf -o /dev/null "$B/rust/hello/x" && break; sleep 0.2; done
}
in_c() { docker exec "$NAME" "$@"; }
# RSS (kB) of each php-fpm worker (not the master), one per line.
worker_rss() { in_c sh -c 'ps -o rss=,args= -C php-fpm | grep "pool www" | awk "{print \$1}"'; }
worker_pid_rss() { in_c sh -c 'ps -o pid=,rss=,args= -C php-fpm | grep "pool www" | awk "{print \$1, \$2}"' | sort; }
master_rss() { in_c sh -c 'ps -o rss=,args= -C php-fpm | grep "master process" | awk "{print \$1}"'; }
stat_line() { sort -n | awk '{a[NR]=$1} END {printf "min %d / median %d / max %d MB", a[1]/1024, a[int((NR+1)/2)]/1024, a[NR]/1024}'; }
# ab over one path (-l: dynamic lengths are not failures); prints "complete failed non2xx".
ab_run() { # requests, path, [extra ab args]
  local n=$1 path=$2; shift 2
  in_c ab -q -l -n "$n" -c 8 "$@" "$B$path" 2>&1 | awk '
    /^Complete requests/ {c=$3} /^Failed requests/ {f=$3} /^Non-2xx responses/ {x=$3}
    END {printf "%d %d %d\n", c, f, x+0}'
}
PATHS=(/rust/hello/Ann /php/hello/Ann /php/quote/DE /php/article /rust/greet/Ann /rust/stats/2000 /rust/worker-static)
# 100 requests to /rust/worker-static; prints "distinct-pids highest-count".
static_sample() {
  local out; out=$(in_c sh -c 'for i in $(seq 100); do curl -s http://127.0.0.1/rust/worker-static; echo; done')
  echo "$(grep -o '"pid":[0-9]*' <<<"$out" | sort -u | wc -l) $(grep -o '"count":[0-9]*' <<<"$out" | cut -d: -f2 | sort -n | tail -1)"
}
mixed_load() { # total requests; the shared-store POSTs get an equal share
  local total=$1 per=$(( $1 / 8 )) c f x sum_c=0 sum_bad=0
  for p in "${PATHS[@]}"; do
    read -r c f x <<<"$(ab_run "$per" "$p")"; sum_c=$((sum_c + c)); sum_bad=$((sum_bad + f + x))
  done
  read -r c f x <<<"$(ab_run $(( total - 7 * per )) /rust/shared/incr -m POST)"
  sum_c=$((sum_c + c)); sum_bad=$((sum_bad + f + x))
  echo "$sum_c $sum_bad"
}

echo "--- php-fpm, 8 workers, pm.max_requests=500, $REQUESTS requests"
start 500
in_c sh -c 'php -v | head -1; php-fpm -tt 2>&1 | grep -E "pm.max_requests|pm.max_children" | sed "s/.*NOTICE: *//"' | tr '\n' ' '; echo
visits0=$(in_c curl -s "$B/php/shared" | grep -o '"visits":[0-9]*' | cut -d: -f2 || true); visits0=${visits0:-0}
rss_start=$(worker_rss | stat_line); master0=$(master_rss)
SAMPLES=$(mktemp)
( while docker exec "$NAME" true 2>/dev/null; do worker_rss >> "$SAMPLES" 2>/dev/null || true; sleep 2; done ) &
SAMPLER=$!
t0=$(date +%s%N)
read -r done_n bad <<<"$(mixed_load "$REQUESTS")"
secs=$(( ($(date +%s%N) - t0) / 1000000000 ))
kill $SAMPLER 2>/dev/null || true; wait $SAMPLER 2>/dev/null || true
rss_end=$(worker_rss | stat_line); master1=$(master_rss)
if [ "$done_n" -eq "$REQUESTS" ] && [ "$bad" -eq 0 ]; then
  echo "ok   $done_n requests in ${secs} s, 0 failed, 0 non-2xx"
else echo "FAIL $done_n of $REQUESTS completed, $bad failed or non-2xx"; FAIL=1; fi
echo "info worker RSS at start: $rss_start; at the end: $rss_end; sampled during the run: $(stat_line < "$SAMPLES")"
echo "info master RSS: $((master0 / 1024)) MB -> $((master1 / 1024)) MB"
peak=$(sort -n "$SAMPLES" | tail -1); rm -f "$SAMPLES"
[ "${peak:-0}" -lt $((80 * 1024)) ] && echo "ok   worker memory bounded: peak $((peak / 1024)) MB with recycling every 500 requests" \
  || { echo "FAIL worker RSS peaked at $((peak / 1024)) MB"; FAIL=1; }
incr=$(( REQUESTS - 7 * (REQUESTS / 8) ))
visits1=$(in_c curl -s "$B/php/shared" | grep -o '"visits":[0-9]*' | cut -d: -f2)
[ "$visits1" -eq $((visits0 + incr)) ] && echo "ok   shared store kept all $incr increments across recycled workers ($visits0 -> $visits1)" \
  || { echo "FAIL shared store: $visits0 -> $visits1, expected +$incr"; FAIL=1; }
# The mixed load hit /rust/worker-static $REQUESTS/8 times; without recycling a
# worker's static would be far above 500 by now.
read -r pids maxc <<<"$(static_sample)"
if [ "$maxc" -le 500 ]; then
  echo "ok   Rust static restarts with each recycled worker: highest per-worker count $maxc (<= 500; the $((REQUESTS / 8)) hits of the load went to many short-lived workers)"
else echo "FAIL per-worker static: max count $maxc"; FAIL=1; fi

echo "--- php-fpm, 8 workers, pm.max_requests=0 (no recycling), $LEAK_REQUESTS requests"
start 0
read -r _ bad <<<"$(mixed_load 4000)"            # warm-up: opcache, Twig, container
warm=$(worker_pid_rss)
read -r done_n bad2 <<<"$(mixed_load "$LEAK_REQUESTS")"
end=$(worker_pid_rss)
growth=$(join <(echo "$warm") <(echo "$end") | awk '{d=$3-$2; if (d>m) m=d} END {print m+0}')
same=$(join <(echo "$warm") <(echo "$end") | wc -l)
echo "info per-worker RSS (kB) after 4000 warm-up requests: $(awk '{print $2}' <<<"$warm" | tr '\n' ' ')"
echo "info per-worker RSS (kB) after $LEAK_REQUESTS more:      $(awk '{print $2}' <<<"$end" | tr '\n' ' ') ($same of 8 workers unchanged)"
if [ $((bad + bad2)) -eq 0 ] && [ "$growth" -lt 4096 ]; then
  echo "ok   no per-request leak visible: largest per-worker growth $growth kB over ~$((LEAK_REQUESTS / 8)) requests per worker"
else echo "FAIL leak check: $((bad + bad2)) bad responses, largest per-worker growth $growth kB"; FAIL=1; fi
read -r c f x <<<"$(ab_run 6000 /rust/worker-static)"
read -r pids maxc <<<"$(static_sample)"
[ "$maxc" -gt 500 ] && echo "ok   without recycling the Rust static keeps counting: highest per-worker count $maxc" \
  || { echo "FAIL expected a per-worker count above 500 without recycling, got $maxc"; FAIL=1; }
left=$(find examples/demo-app/var -uid 33 2>/dev/null | head -3)
[ -z "$left" ] || echo "info files written by www-data: $left"
exit $FAIL
