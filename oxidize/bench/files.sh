#!/usr/bin/env bash
# Big files through the demo app (nginx + php-fpm + opcache, prod), one request
# at a time (the latency of a single job is what matters here):
#   CSV report of 1M rows / 45 MB: PHP fgetcsv vs Rust (upload path) vs Rust (raw body, fast path)
#   XLSX export: PhpSpreadsheet vs rust_xlsxwriter
# Results are checked for equality before timing. Needs `make oxidize-ext`.
# Usage: bench/files.sh   (CSV_ROWS=1000000 XLSX_ROWS=100000 RUNS=3)
set -euo pipefail
cd "$(dirname "$0")"
ROOT="$(cd .. && pwd)"
CSV_ROWS=${CSV_ROWS:-1000000}; XLSX_ROWS=${XLSX_ROWS:-100000}; RUNS=${RUNS:-3}
NAME=oxidize-files-bench
TMP=$(mktemp -d)
ENV=(-e APP_ENV=prod -e APP_DEBUG=0 -e APP_SECRET=t -e FPM_UID="$(id -u)" -e FPM_GID="$(id -g)")
MOUNTS=(-v "$ROOT:/work" -v "$PWD/fpm-hostuser.conf:/usr/local/etc/php-fpm.d/zzz-hostuser.conf:ro"
        -v "$PWD/files.ini:/usr/local/etc/php/conf.d/zzz-files.ini:ro" -v "$PWD/files-nginx.conf:/etc/nginx/sites-enabled/default:ro")
docker build -q -t oxidize-bench . >/dev/null
docker rm -f "$NAME" >/dev/null 2>&1 || true
docker run --rm -u "$(id -u):$(id -g)" "${ENV[@]}" "${MOUNTS[@]}" oxidize-bench php /work/examples/demo-app/bin/console cache:clear -q
docker run -d --name "$NAME" --cpus 4 -p "127.0.0.1::80" "${ENV[@]}" "${MOUNTS[@]}" oxidize-bench >/dev/null
trap 'docker rm -f "$NAME" >/dev/null; rm -rf "$TMP"' EXIT
B="http://127.0.0.1:$(docker port "$NAME" 80/tcp | head -1 | sed 's/.*://')"
for _ in $(seq 50); do curl -s -o /dev/null "$B/php/hello/x" && break; sleep 0.2; done

python3 - "$TMP/data.csv" "$CSV_ROWS" <<'PY'
import random, sys
random.seed(1); regions = ["north", "south", "east", "west", "central"]
with open(sys.argv[1], "w") as f:
    f.write("id,region,amount,date,customer\n")
    for i in range(int(sys.argv[2])):
        f.write(f'{i},{regions[i % 5]},{random.randint(1, 100000) / 100:.2f},2026-{i % 12 + 1:02d}-{i % 28 + 1:02d},"Customer, {i % 9973}"\n')
PY
echo "CSV: $CSV_ROWS rows, $(du -m "$TMP/data.csv" | cut -f1) MB" >&2

# --- correctness first ---
curl -sf -F "file=@$TMP/data.csv" "$B/files/csv-report-php" > "$TMP/php.json"
curl -sf -F "file=@$TMP/data.csv" "$B/files/csv-report" > "$TMP/rust.json"
curl -sf --data-binary "@$TMP/data.csv" -H 'content-type: text/csv' "$B/rust/csv/report" > "$TMP/rust-body.json"
python3 - "$TMP" <<'PY'
import json, sys
d = sys.argv[1]
php, rust, body = (json.load(open(f"{d}/{n}.json")) for n in ("php", "rust", "rust-body"))
for r in (php, rust, body): r.pop("engine")
assert php == rust == body, "CSV reports differ"
print("ok   CSV reports identical (PHP, Rust by path, Rust by body)", file=sys.stderr)
PY
curl -sf "$B/files/export-php.xlsx?rows=1000" -o "$TMP/p.xlsx"; curl -sf "$B/rust/export.xlsx?rows=1000" -o "$TMP/r.xlsx"
python3 - "$TMP" <<'PY'
import sys, zipfile, re
d = sys.argv[1]
def rows(p):
    with zipfile.ZipFile(p) as z:
        return len(re.findall(rb"<row ", z.read("xl/worksheets/sheet1.xml")))
assert rows(f"{d}/p.xlsx") == rows(f"{d}/r.xlsx") == 1001, "XLSX row counts differ"
print("ok   XLSX files valid, same row count", file=sys.stderr)
PY

# --- timing: median of RUNS sequential requests; PHP peak memory from x-peak-memory ---
measure() { # label, curl args...
  local label=$1; shift
  local times=() mem="-" size=0
  for _ in $(seq "$RUNS"); do
    local out; out=$(curl -sf -D "$TMP/h" -o "$TMP/body" -w '%{time_total} %{size_download}' "$@")
    times+=("${out%% *}"); size=${out##* }
    # Fast routes never start PHP, so they send no x-peak-memory header.
    mem=$(grep -i '^x-peak-memory:' "$TMP/h" | tr -d '\r' | awk '{printf "%.0f MB", $2/1048576}' || true); [ -n "$mem" ] || mem="- (no PHP)"
  done
  local med; med=$(printf '%s\n' "${times[@]}" | sort -g | awk '{a[NR]=$1} END {print a[int((NR+1)/2)]}')
  if [ "$size" -ge 1048576 ]; then size="$((size / 1048576)) MB"; else size="$((size / 1024)) KB"; fi
  printf '| %s | %.2f s | %s | %s |\n' "$label" "$med" "$mem" "$size"
}
echo "| job | time (median of $RUNS) | PHP peak memory | response |"
echo "|---|---:|---:|---:|"
measure "CSV $CSV_ROWS rows: PHP fgetcsv"              -F "file=@$TMP/data.csv" "$B/files/csv-report-php"
measure "CSV $CSV_ROWS rows: PHP controller -> Rust"   -F "file=@$TMP/data.csv" "$B/files/csv-report"
measure "CSV $CSV_ROWS rows: Rust fast route (body)"   --data-binary "@$TMP/data.csv" -H 'content-type: text/csv' "$B/rust/csv/report"
measure "XLSX $XLSX_ROWS rows: PhpSpreadsheet"         "$B/files/export-php.xlsx?rows=$XLSX_ROWS"
measure "XLSX $XLSX_ROWS rows: rust_xlsxwriter"        "$B/rust/export.xlsx?rows=$XLSX_ROWS"
measure "XLSX 1000000 rows: rust_xlsxwriter"           "$B/rust/export.xlsx?rows=1000000"
