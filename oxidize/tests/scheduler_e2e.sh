#!/usr/bin/env bash
# Rust from cron-style console runs and from Symfony Scheduler.
#  1. Cron: `bin/console app:rust-cron N` (a #[rust_fn] and a #[rust_service]
#     called from a PHP command) run CRON_RUNS times from a shell loop, one
#     fresh PHP process per run as cron would start it, plus 4 overlapping runs.
#  2. Scheduler: App\Schedule sends App\Message\RuntimeTick every second;
#     `messenger:consume scheduler_default --time-limit=10` handles it in Rust
#     (`runtime_tick`), which records each tick through a PHP service (SQLite).
# Needs `make oxidize-ext` and the runtimes image (`make oxidize-scheduler`).
set -euo pipefail
cd "$(dirname "$0")/.."
CRON_RUNS=${CRON_RUNS:-20}
IMG=oxidize-runtimes NAME=oxidize-rt-scheduler
APP=/work/examples/demo-app
EXT=/work/target-docker/release/liboxidize_demo.so
DB=$APP/var/runtimes-scheduler.sqlite
ENV=(-e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=t -e APP_CACHE_DIR=$APP/var/runtimes-cache -e APP_LOG_DIR=$APP/var/runtimes-log
     -e RUNTIMES_DB=$DB -e EXT=$EXT -e CRON_RUNS="$CRON_RUNS")
RUN=(-u "$(id -u):$(id -g)" "${ENV[@]}" -v "$PWD:/work" -w $APP)
docker rm -f "$NAME" >/dev/null 2>&1 || true
trap 'docker rm -f "$NAME" >/dev/null 2>&1 || true' EXIT
rm -f examples/demo-app/var/runtimes-scheduler.sqlite*
docker run --rm "${RUN[@]}" $IMG sh -c "rm -rf var/runtimes-cache && php -d extension=$EXT bin/console cache:warmup -q"
FAIL=0

# 1. Cron-style runs. Each line of output is checked against PHP's own computation.
out=$(docker run --rm --name "$NAME" "${RUN[@]}" $IMG sh -c '
  for i in $(seq "$CRON_RUNS"); do php -d extension=$EXT bin/console app:rust-cron "$i" || echo "EXIT $?"; done
  for i in 101 102 103 104; do php -d extension=$EXT bin/console app:rust-cron "$i" > /tmp/overlap.$i & done; wait
  cat /tmp/overlap.*')
verdict=$(docker run --rm -i "${RUN[@]}" $IMG php -r '
  $ok = 0; $bad = []; $shared = []; $pids = [];
  foreach (array_filter(explode("\n", stream_get_contents(STDIN))) as $line) {
    $r = json_decode($line, true);
    if (!is_array($r)) { $bad[] = $line; continue; }
    $n = $r["run"];
    $good = $r["digest"] === hash("fnv1a64", "payload-$n") && $r["slug"] === "cron-run-$n"
         && abs($r["gross"] - round(10 * ($n + 1) * 1.23, 2)) < 0.001 && $r["engine"] === "rust";
    $good ? $ok++ : $bad[] = $line;
    $shared[] = $r["shared"]; $pids[$r["pid"]] = true;
  }
  sort($shared);
  printf("%d %d %d %d", $ok, count($bad), count($pids), $shared === range(1, count($shared)) ? count($shared) : 0);' <<<"$out")
read -r ok bad pids shared_max <<<"$verdict"
expected=$((CRON_RUNS + 4))
if [ "$ok" -eq "$expected" ] && [ "$bad" -eq 0 ]; then
  echo "ok   cron: $ok console runs ($CRON_RUNS sequential + 4 overlapping) called Rust, all results correct, $pids processes"
else echo "FAIL cron: $ok of $expected correct, $bad bad lines:"; echo "$out" | head -5; FAIL=1; fi
# Each run increments one counter in the named shared segment, which outlives the processes.
if [ "$shared_max" -eq "$expected" ]; then echo "ok   Oxidize\\Shared shared by all $expected CLI processes (each run saw a distinct 1..$expected)"
else echo "FAIL Oxidize\\Shared across CLI processes: the runs did not see 1..$expected"; FAIL=1; fi

# 2. Symfony Scheduler, 10 seconds of messenger:consume.
t0=$(date +%s%N)
docker run --rm --name "$NAME" "${RUN[@]}" $IMG php -d extension=$EXT bin/console messenger:consume scheduler_default --time-limit=10 -q
secs=$(( ($(date +%s%N) - t0) / 1000000 ))
read -r ticks tpids gap <<<"$(docker run --rm "${RUN[@]}" $IMG php -r '
  $db = new PDO("sqlite:".getenv("RUNTIMES_DB"));
  $at = $db->query("SELECT at FROM ticks ORDER BY at")->fetchAll(PDO::FETCH_COLUMN);
  $gaps = []; for ($i = 1; $i < count($at); $i++) { $gaps[] = $at[$i] - $at[$i - 1]; } sort($gaps);
  $pids = $db->query("SELECT COUNT(DISTINCT pid) FROM ticks")->fetchColumn();
  printf("%d %d %.2f", count($at), $pids, $gaps ? $gaps[intdiv(count($gaps), 2)] : 0);')"
if [ "$ticks" -ge 8 ] && [ "$ticks" -le 11 ] && [ "$tpids" -eq 1 ]; then
  echo "ok   scheduler: the Rust handler ran $ticks times in a ${secs} ms consume run (median gap ${gap} s), one worker process"
else echo "FAIL scheduler: $ticks ticks from $tpids processes in $secs ms (expected 8-11 from 1)"; FAIL=1; fi
exit $FAIL
