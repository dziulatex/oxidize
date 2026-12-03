#!/usr/bin/env bash
# A long-running Messenger worker with a Rust #[message_handler] (`runtime_job`
# in examples/demo-app/rust/src/runtimes.rs). A PHP controller (POST /php/jobs,
# served by `php -S`) dispatches App\Message\RuntimeJob to a Redis transport;
# `bin/console messenger:consume jobs` runs in its own container and handles them
# in Rust, which records results through a PHP service (JobStore, SQLite).
# Everything runs with --network host on unusual ports (Docker cannot create
# networks on the dev machine): Redis 56391, web 58391.
# Needs `make oxidize-ext` and the runtimes image (`make oxidize-messenger`).
# The web and consumer containers share one IPC namespace (--ipc=shareable /
# --ipc=container:), so they share the named oxidize::shared segment in /dev/shm.
#   MESSAGES=1000  messages for the endurance part
#   SHARED_IPC=0   separate IPC namespaces: the cross-process shared-store check must FAIL
set -euo pipefail
cd "$(dirname "$0")/.."
MESSAGES=${MESSAGES:-1000}
IMG=oxidize-runtimes RD=oxidize-rt-redis WEB=oxidize-rt-web WORKER=oxidize-rt-worker
REDIS_PORT=56391 WEB_PORT=58391
APP=/work/examples/demo-app
EXT=/work/target-docker/release/liboxidize_demo.so
ENV=(-e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=t -e APP_CACHE_DIR=$APP/var/runtimes-cache -e APP_LOG_DIR=$APP/var/runtimes-log
     -e RUNTIMES_JOBS_DSN=redis://127.0.0.1:$REDIS_PORT/runtime_jobs -e RUNTIMES_FAILED_DSN=redis://127.0.0.1:$REDIS_PORT/runtime_jobs_failed
     -e RUNTIMES_DB=$APP/var/runtimes-messenger.sqlite)
RUN=(-u "$(id -u):$(id -g)" --network host "${ENV[@]}" -v "$PWD:/work" -w $APP)
IPC_WEB=(--ipc=shareable) IPC_WORKER=(--ipc=container:$WEB)
[ "${SHARED_IPC:-1}" = 0 ] && IPC_WEB=() IPC_WORKER=()
cleanup() { docker rm -f "$RD" "$WEB" "$WORKER" >/dev/null 2>&1 || true; }
cleanup
[ -n "${KEEP:-}" ] || trap cleanup EXIT
rm -f examples/demo-app/var/runtimes-messenger.sqlite*
docker run --rm "${RUN[@]}" $IMG sh -c "rm -rf var/runtimes-cache && php -d extension=$EXT bin/console cache:warmup -q"
docker run -d --name "$RD" --network host redis:7-alpine redis-server --port $REDIS_PORT --bind 127.0.0.1 --save '' --appendonly no >/dev/null
docker run -d --name "$WEB" "${IPC_WEB[@]}" "${RUN[@]}" $IMG php -d extension=$EXT -S 127.0.0.1:$WEB_PORT -t public >/dev/null
for _ in $(seq 50); do docker exec "$RD" redis-cli -p $REDIS_PORT ping 2>/dev/null | grep -q PONG && break; sleep 0.2; done
docker run -d --name "$WORKER" "${IPC_WORKER[@]}" "${RUN[@]}" $IMG php -d extension=$EXT bin/console messenger:consume jobs -vv >/dev/null

web() { docker exec "$WEB" curl -sf "$@"; }
stats() { web "http://127.0.0.1:$WEB_PORT/php/jobs$1"; }
field() { grep -o "\"$1\":[0-9]*" | head -1 | cut -d: -f2; }
rss_kb() { docker exec "$WORKER" awk '/VmRSS/ {print $2}' /proc/1/status; }
worker_pid() { docker exec "$WORKER" sh -c 'cat /proc/1/stat | cut -d" " -f22'; }  # start time: changes if PID 1 restarts
dispatch() { web -X POST "http://127.0.0.1:$WEB_PORT/php/jobs?start=$1&count=$2&mode=$3" >/dev/null; }
wait_results() { # expected count, timeout seconds
  local got=0
  for _ in $(seq $(($2 * 5))); do got=$(stats "" | field results); [ "${got:-0}" -ge "$1" ] && break; sleep 0.2; done
  echo "${got:-0}"
}
FAIL=0
for _ in $(seq 50); do web -o /dev/null "http://127.0.0.1:$WEB_PORT/php/jobs" && break; sleep 0.2; done
started=$(worker_pid)

# Endurance: MESSAGES messages, results checked one by one, worker RSS sampled.
dispatch 1 100 ok
[ "$(wait_results 100 30)" -ge 100 ] || { echo "FAIL first 100 messages not handled"; docker logs "$WORKER" 2>&1 | tail -20; exit 1; }
rss_warm=$(rss_kb)
t0=$(date +%s%N)
for ((s = 101; s <= MESSAGES; s += 100)); do dispatch $s $((MESSAGES - s + 1 < 100 ? MESSAGES - s + 1 : 100)) ok; done
got=$(wait_results "$MESSAGES" 120)
secs=$(( ($(date +%s%N) - t0) / 1000000 ))
rss_end=$(rss_kb)
bad=$(stats "?results=1" | docker exec -i "$WEB" php -r '
  $d = json_decode(stream_get_contents(STDIN), true); $bad = 0;
  foreach ($d["rows"] as $id => $r) { if ($r["result"]["digest"] !== hash("fnv1a64", "payload-".$id)) $bad++; }
  echo $bad;')
if [ "$got" -eq "$MESSAGES" ] && [ "$bad" -eq 0 ]; then
  echo "ok   $MESSAGES messages handled in Rust, every result stored and correct ($((MESSAGES - 100)) in $secs ms incl. dispatch)"
else echo "FAIL results: $got of $MESSAGES stored, $bad wrong"; FAIL=1; fi
growth=$((rss_end - rss_warm))
echo "info worker RSS: $((rss_warm / 1024)) MB after 100 messages, $((rss_end / 1024)) MB after $MESSAGES (growth ${growth} kB)"
[ "$growth" -lt 8192 ] && echo "ok   worker memory stable (< 8 MB growth over $((MESSAGES - 100)) messages)" \
  || { echo "FAIL worker RSS grew by $growth kB"; FAIL=1; }

# Retries: fails on attempts 1 and 2, succeeds on 3 (max_retries 3, delay 50 ms).
dispatch 5001 1 fail-twice
got=$(wait_results $((MESSAGES + 1)) 20)
row=$(stats "?results=1" | grep -o '"5001":{[^}]*}' || true)
grep -qF '"attempt":3' <<<"$row" && echo "ok   retry: the Rust error was retried, succeeded on attempt 3 ($row)" \
  || { echo "FAIL retry: $row"; FAIL=1; }

# Always failing, and panicking: 1 + 3 retries each, then the failure transport.
dispatch 5002 1 fail
dispatch 5003 1 panic
failed=0
for _ in $(seq 100); do failed=$(docker exec "$RD" redis-cli -p $REDIS_PORT XLEN runtime_jobs_failed); [ "$failed" -ge 2 ] && break; sleep 0.2; done
attempts=$(stats "" | field attempts)
expected_attempts=$((MESSAGES + 3 + 4 + 4))
[ "$failed" -eq 2 ] && echo "ok   failing and panicking messages ended in the failure transport ($failed)" \
  || { echo "FAIL failure transport holds $failed, expected 2"; FAIL=1; }
[ "$attempts" -eq "$expected_attempts" ] && echo "ok   attempts recorded: $attempts (each failure retried 3 times)" \
  || { echo "FAIL attempts $attempts, expected $expected_attempts"; FAIL=1; }

# The worker survived the panic and keeps working.
dispatch 5004 1 ok
got=$(wait_results $((MESSAGES + 2)) 20)
if [ "$got" -eq $((MESSAGES + 2)) ] && [ "$(worker_pid)" = "$started" ]; then
  echo "ok   same worker process still handles messages after the panic"
else echo "FAIL after the panic: results $got, worker restarted: $started -> $(worker_pid)"; FAIL=1; fi
# The log line can trail the result by a moment: poll for up to 10 s.
seen=0
for _ in $(seq 50); do
  if docker logs "$WORKER" 2>&1 | grep -q -F 'panicked: deliberate panic in job 5003'; then seen=1; break; fi
  sleep 0.2
done
[ "$seen" = 1 ] && echo "ok   the panic surfaced as a handler exception in the worker log" \
  || { echo "FAIL panic not seen in the worker log"; FAIL=1; }
# Cross-process shared store: the Rust handler (consumer container) counted every
# successful message in oxidize::shared; the web container reads the same segment.
read -r results shared <<<"$(stats "" | docker exec -i "$WEB" php -r '$d = json_decode(stream_get_contents(STDIN), true); echo $d["results"], " ", $d["shared_handled"];')"
if [ "$shared" -eq "$results" ] && [ "$results" -eq $((MESSAGES + 2)) ]; then
  echo "ok   shared store across processes: the web process reads the consumer's count ($shared = $results handled)"
else echo "FAIL shared store across processes: web reads $shared, consumer handled $results (same IPC namespace: ${SHARED_IPC:-1})"; FAIL=1; fi
echo "info worker RSS at the end: $(( $(rss_kb) / 1024 )) MB"
exit $FAIL
