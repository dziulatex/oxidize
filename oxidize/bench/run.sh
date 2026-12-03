#!/usr/bin/env bash
# Benchmarks PHP vs Rust twins of the same routes inside one Symfony app
# (nginx + php-fpm + opcache, APP_ENV=prod). Needs `wrk` on the host and the
# extension built first (`make oxidize-ext`).
# Usage: bench/run.sh [duration-per-endpoint]
set -euo pipefail
cd "$(dirname "$0")"
DURATION=${1:-10s}
ROOT="$(cd .. && pwd)"   # mounted whole: vendor/ symlinks the bundle via a path repository
ENV_ARGS=(-e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=bench-not-secret)

docker build -q -t oxidize-bench . >/dev/null
docker rm -f oxidize-bench >/dev/null 2>&1 || true
docker run --rm -u "$(id -u):$(id -g)" "${ENV_ARGS[@]}" -v "$ROOT:/work" \
  oxidize-bench sh -c 'cd /work/examples/demo-app && rm -rf var/cache/prod && php bin/console cache:warmup -q'
docker run -d --name oxidize-bench --cpus 4 -p 127.0.0.1:8089:80 "${ENV_ARGS[@]}" \
  -v "$ROOT:/work" oxidize-bench >/dev/null
trap 'docker rm -f oxidize-bench >/dev/null' EXIT
sleep 2

ROUNDS=${ROUNDS:-3}
PATHS=(/php/hello/bench /rust/hello/bench /php/stats/200000 /rust/stats/200000)
OUT=$(mktemp)
for path in "${PATHS[@]}"; do
  curl -sf "http://127.0.0.1:8089$path" >/dev/null || { echo "endpoint failed: $path" >&2; docker logs oxidize-bench | tail -20 >&2; exit 1; }
  wrk -t2 -c8 -d2s "http://127.0.0.1:8089$path" >/dev/null   # warm-up
done
# Rounds interleave the endpoints, so load spikes on a shared machine hit all of them.
for round in $(seq "$ROUNDS"); do
  for path in "${PATHS[@]}"; do
    wrk -t4 -c8 -d"$DURATION" --latency "http://127.0.0.1:8089$path" | P="$path" python3 -c '
import os, re, sys
t = sys.stdin.read()
def ms(v, u): return float(v) * {"us": 0.001, "ms": 1, "s": 1000}[u]
rps = float(re.search(r"Requests/sec:\s+([\d.]+)", t).group(1))
p50 = re.search(r"50%\s+([\d.]+)(us|ms|s)", t).groups()
p99 = re.search(r"99%\s+([\d.]+)(us|ms|s)", t).groups()
print(os.environ["P"], rps, ms(*p50), ms(*p99))' >> "$OUT"
  done
done
printf '| endpoint | req/s (median of %s) | p50 ms | p99 ms |\n|---|---:|---:|---:|\n' "$ROUNDS"
python3 - "$OUT" "${PATHS[@]}" <<'PY'
import statistics, sys
rows = [l.split() for l in open(sys.argv[1])]
for path in sys.argv[2:]:
    r = [list(map(float, x[1:])) for x in rows if x[0] == path]
    med = lambda i: statistics.median(v[i] for v in r)
    print(f"| `{path}` | {med(0):.0f} | {med(1):.2f} | {med(2):.2f} |")
PY
rm -f "$OUT"
