#!/usr/bin/env bash
# PHP fatal errors and exit() under Rust frames, on nginx + php-fpm (8 static
# workers, opcache, APP_ENV=prod). A Rust route holding a drop probe calls
# App\Service\FatalProbe, which dies (compile error, memory_limit,
# max_execution_time, exit(), and the same through a second Rust level).
# Checks: the answer equals the PHP twin route's (/php/fatal/{how}, no Rust
# frame), every probe is dropped (shared counter across workers), the workers
# survive and keep serving (same PIDs), and their memory stays flat over
# FATAL_REQUESTS fatal requests. Needs `make oxidize-ext`.
# Before the fix (PHP 8.4.28): +3 probe drops instead of +8, and 100 of 400
# under load (only the memory_limit requests, which PHP 8.4.28 unwinds).
set -euo pipefail
cd "$(dirname "$0")/.."
FATAL_REQUESTS=${FATAL_REQUESTS:-2000}
NAME=oxidize-fatal-e2e
APP=/work/examples/demo-app
ENV=(-e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=t -e APP_CACHE_DIR=$APP/var/fatal-e2e-cache -e APP_LOG_DIR=$APP/var/fatal-e2e-log)
docker build -q -t oxidize-bench bench >/dev/null
docker run --rm -u "$(id -u):$(id -g)" "${ENV[@]}" -v "$PWD:/work" -w $APP oxidize-bench \
  sh -c 'rm -rf var/fatal-e2e-cache && php bin/console cache:warmup -q'
docker rm -f "$NAME" >/dev/null 2>&1 || true
docker run -d --name "$NAME" "${ENV[@]}" -v "$PWD:/work" oxidize-bench >/dev/null
trap 'docker rm -f "$NAME" >/dev/null 2>&1 || true' EXIT
in_c() { docker exec "$NAME" "$@"; }
B=http://127.0.0.1
for _ in $(seq 100); do in_c curl -sf -o /dev/null "$B/rust/hello/x" && break; sleep 0.2; done
FAIL=0
ok() { echo "ok   $*"; }
fail() { echo "FAIL $*"; FAIL=1; }
status() { in_c curl -s -o /dev/null -w '%{http_code}' --max-time 20 "$B$1"; }
body() { in_c curl -s --max-time 20 "$B$1"; }
drops() { body /rust/fatal-drops | grep -o '"shared":[0-9]*' | cut -d: -f2; }
# php-fpm workers (not the master), from /proc: the image has no ps.
WORKERS='for p in /proc/[0-9]*; do grep -qs php-fpm $p/comm && grep -qs "pool www" $p/cmdline && echo ${p#/proc/}; done'
pids() { in_c sh -c "$WORKERS" | sort -n | tr '\n' ' '; }
rss_total() { in_c sh -c "for w in \$($WORKERS); do grep VmRSS /proc/\$w/status; done" | awk '{s+=$2} END {print s+0}'; }
# n requests over 8 connections inside the container; prints one status code per line.
load() { # n, then a shell expression for the path of request {}
  in_c sh -c "seq $1 | xargs -P 8 -I{} sh -c 'i={}; curl -s -o /dev/null -w \"%{http_code}\\n\" --max-time 20 \"$B$2\"'"
}

in_c sh -c 'php -v | head -1'
d0=$(drops); d0=${d0:-0}
workers0=$(pids)
for how in error memory timeout exit nested; do
  rs=$(status "/rust/fatal/$how"); ps_=$(status "/php/fatal/$how")
  if [ "$rs" = "$ps_" ]; then ok "$how: Rust route answers $rs, like the PHP twin"; else fail "$how: Rust route $rs, PHP twin $ps_"; fi
done
rb=$(body /rust/fatal/exit); pb=$(body /php/fatal/exit)
[ "$rb" = "$pb" ] && [ "$rb" = "exit() from FatalProbe" ] && ok "exit(): same body as the PHP twin ($rb)" || fail "exit(): Rust body '$rb', PHP body '$pb'"
d1=$(drops)
# error, memory, timeout, exit: one probe each; nested: two; the PHP twin of nested reaches
# Rust once (fatal_probe_inner); the extra exit request above: one.
[ "$d1" -eq $((d0 + 8)) ] && ok "every probe dropped: shared counter $d0 -> $d1 (+8)" || fail "probe drops $d0 -> $d1, expected +8"

# Warm-up, then the memory check: per-worker RSS summed over the 8 workers.
# Every 4th request exhausts memory_limit, the others hit a compile error.
MIX='/rust/fatal/$([ $((i % 4)) -eq 0 ] && echo memory || echo error)'
load 400 "$MIX" >/dev/null
rss0=$(rss_total); d2=$(drops)
t0=$(date +%s)
codes=$(load "$FATAL_REQUESTS" "$MIX")
secs=$(( $(date +%s) - t0 ))
rss1=$(rss_total); d3=$(drops)
bad=$(grep -vc '^500$' <<<"$codes" || true)
[ "$bad" -eq 0 ] && ok "$FATAL_REQUESTS fatal requests in ${secs} s, all answered 500" || fail "$bad of $FATAL_REQUESTS fatal requests did not answer 500"
[ "$d3" -eq $((d2 + FATAL_REQUESTS)) ] && ok "all $FATAL_REQUESTS probes dropped" || fail "probes dropped: $((d3 - d2)) of $FATAL_REQUESTS"
growth=$(( rss1 - rss0 ))
echo "info php-fpm workers RSS (sum of 8): $rss0 kB -> $rss1 kB"
[ "$rss0" -gt 0 ] && [ "$growth" -lt 8192 ] && ok "worker memory flat: ${growth} kB over $FATAL_REQUESTS fatal requests (8 workers)" || fail "worker RSS: $rss0 -> $rss1 kB"
workers1=$(pids)
[ -n "$workers1" ] && [ "$workers0" = "$workers1" ] && ok "the same 8 workers kept serving: $workers1" || fail "workers changed: $workers0 -> $workers1"
[ "$(body /rust/fatal/ok)" = "survived: ok" ] && [ "$(status /rust/hello/Ann)" = 200 ] && ok "healthy requests after the fatal ones" || fail "healthy request after the fatal ones"
exit $FAIL
