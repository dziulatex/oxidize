#!/usr/bin/env bash
# Benchmark of the Symfony Demo case study (docs/case-study-symfony-demo.md):
# each ported endpoint on its PHP route and on its Rust route in mode A and
# mode B, on data/bench.sqlite (BENCH_POSTS posts, setup.sh), APP_ENV=prod,
# opcache + preload, php-fpm pm=static 12. The app's containers share the CPU
# set SDEMO_APP_CPUS (default 0-3, "a 4-CPU box"); wrk runs on WRK_CPUS.
#
# First the parity checks run against the benchmark database (no timing on
# wrong answers), then ROUNDS interleaved rounds of wrk (-t2 -c8) per endpoint,
# DURATION each; medians are reported. Results: bench/results/<time>.md.
#
# Usage: bench/bench.sh [duration]   (ROUNDS=3, WRK_CPUS=8-11, ONLY=<label prefix>)
set -euo pipefail
HERE=$(cd "$(dirname "$0")/.." && pwd)
DURATION=${1:-10s}
ROUNDS=${ROUNDS:-3}
WRK_CPUS=${WRK_CPUS:-8-11}
export SDEMO_UID=$(id -u) SDEMO_GID=$(id -g) SDEMO_DB=bench.sqlite SDEMO_APP_CPUS=${SDEMO_APP_CPUS:-0-3}
PROJECT=sdemo-bench
COMPOSE=(docker compose -f "$HERE/docker/compose.yaml" -p "$PROJECT" --profile bench)
EXT=$(cd "$HERE/../../target-docker/symfony-demo/release" && pwd)
[ -f "$HERE/app/data/bench.sqlite" ] || { echo "run setup.sh first" >&2; exit 1; }
A=http://127.0.0.1:58189 B=http://127.0.0.1:58190 BN=http://127.0.0.1:58191 BNP=http://127.0.0.1:58192

"${COMPOSE[@]}" down -t 2 >/dev/null 2>&1 || true
[ -n "${KEEP:-}" ] || trap '"${COMPOSE[@]}" down -t 2 >/dev/null 2>&1' EXIT
"${COMPOSE[@]}" up -d --quiet-pull 2>&1 | grep -v -e Creat -e Start -e Running || true
client() { docker run --rm --network host -u "$SDEMO_UID:$SDEMO_GID" -v "$HERE/tests:/tests:ro" -v "$EXT:/ext:ro" "$@"; }
client oxidize-sdemo-runtime sh -c "for i in \$(seq 100); do curl -sf -o /dev/null $A/en/blog/ && curl -sf -o /dev/null $B/en/rust/blog/rss.xml \
  && curl -sf -o /dev/null $BN/en/rust/blog/rss.xml && curl -sf -o /dev/null $BNP/en/rust/blog/rss.xml && exit 0; sleep 0.2; done; exit 1"

echo "== parity on the benchmark database"
PARITY=$(client oxidize-sdemo-runtime php /tests/parity.php) || { echo "$PARITY" | grep -v '^ok'; echo "parity failed on bench.sqlite; not timing" >&2; exit 1; }
echo "$PARITY" | tail -1

ENDPOINTS=( # label|url
  "search|PHP|$A/en/blog/search.json?q=lorem+ipsum"
  "search|Rust A|$A/en/rust/blog/search.json?q=lorem+ipsum"
  "search|Rust B (dbal)|$B/en/rust/blog/search.json?q=lorem+ipsum"
  "search|Rust B (native)|$BN/en/rust/blog/search.json?q=lorem+ipsum"
  "search|Rust B (native, no AC)|$BNP/en/rust/blog/search.json?q=lorem+ipsum"
  "rss|PHP|$A/en/blog/rss.xml"
  "rss|Rust A|$A/en/rust/blog/rss.xml"
  "rss|Rust B (dbal)|$B/en/rust/blog/rss.xml"
  "rss|Rust B (native)|$BN/en/rust/blog/rss.xml"
  "rss|Rust B (native, no AC)|$BNP/en/rust/blog/rss.xml"
  "page|PHP|$A/en/blog/page/2"
  "page|PHP via B|$B/en/blog/page/2"
  "page|Rust A|$A/en/rust/blog/page/2"
  "page|Rust B (dbal)|$B/en/rust/blog/page/2"
  "page|Rust B (native)|$BN/en/rust/blog/page/2"
  "page|Rust B (native, no AC)|$BNP/en/rust/blog/page/2"
)
if [ -n "${ONLY:-}" ]; then
  kept=(); for e in "${ENDPOINTS[@]}"; do [[ $e == "$ONLY"* ]] && kept+=("$e"); done; ENDPOINTS=("${kept[@]}")
fi
WRK=(client --cpuset-cpus "$WRK_CPUS" oxidize-sdemo-runtime wrk -t2 -c8 --latency)
for e in "${ENDPOINTS[@]}"; do "${WRK[@]}" -d2s "${e##*|}" >/dev/null; done   # warm-up
LOAD_BEFORE=$(cut -d' ' -f1-3 /proc/loadavg)
OUT=$(mktemp)
for round in $(seq "$ROUNDS"); do
  for e in "${ENDPOINTS[@]}"; do
    "${WRK[@]}" -d"$DURATION" "${e##*|}" | L="${e%|*}" python3 -c '
import os, re, sys
t = sys.stdin.read()
def ms(v, u): return float(v) * {"us": 0.001, "ms": 1, "s": 1000}[u]
rps = float(re.search(r"Requests/sec:\s+([\d.]+)", t).group(1))
p50 = re.search(r"50%\s+([\d.]+)(us|ms|s)", t).groups()
p99 = re.search(r"99%\s+([\d.]+)(us|ms|s)", t).groups()
m = re.search(r"Non-2xx or 3xx responses:\s+(\d+)", t)
print(os.environ["L"].replace(" ", "_"), rps, ms(*p50), ms(*p99), m.group(1) if m else 0)' >> "$OUT"
  done
  echo "round $round done" >&2
done
LOAD_AFTER=$(cut -d' ' -f1-3 /proc/loadavg)
mkdir -p "$HERE/bench/results"
RESULT="$HERE/bench/results/$(date +%Y%m%d-%H%M%S).md"
{
  echo "Symfony Demo case study, $(date -u '+%Y-%m-%d %H:%M UTC'), $(cat "$HERE/app/data/bench.posts") posts, wrk -t2 -c8, $ROUNDS x $DURATION rounds (medians)"
  echo "SQLite mmap_size ${SDEMO_SQLITE_MMAP:-0} (PHP and Rust), app CPUs $SDEMO_APP_CPUS, wrk CPUs $WRK_CPUS, $(nproc) CPUs, load average before $LOAD_BEFORE, after $LOAD_AFTER"
  echo
  printf '| endpoint | implementation | req/s | p50 ms | p99 ms |\n|---|---|---:|---:|---:|\n'
  python3 - "$OUT" "${ENDPOINTS[@]}" <<'PY'
import statistics, sys
rows = [l.split() for l in open(sys.argv[1])]
for e in sys.argv[2:]:
    endpoint, impl, _ = e.split("|", 2)
    label = f"{endpoint}|{impl}".replace(" ", "_")
    r = [list(map(float, x[1:])) for x in rows if x[0] == label]
    med = lambda i: statistics.median(v[i] for v in r)
    errors = sum(v[3] for v in r)
    note = f" ({errors:.0f} non-2xx)" if errors else ""
    print(f"| {endpoint} | {impl}{note} | {med(0):.0f} | {med(1):.2f} | {med(2):.2f} |")
PY
} | tee "$RESULT"
rm -f "$OUT"
echo "saved $RESULT" >&2
