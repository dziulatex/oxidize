#!/bin/sh
# Runs each fuzz target for SECONDS (libFuzzer via cargo-fuzz, nightly).
# Usage, from oxidize/: fuzz/run.sh SECONDS TARGET...  (`make oxidize-fuzz`).
# New inputs go to fuzz/target/corpus/<target> (ignored); the committed seeds
# in fuzz/corpus/<target> are read only. A crash stops the run with the
# artifact in fuzz/artifacts/<target>/ and the command to reproduce it.
# FUZZ_JOBS: parallel libFuzzer processes per target (default 1).
set -eu
seconds=$1
shift
jobs=${FUZZ_JOBS:-1}
# cargo-fuzz defaults to the target it was itself built for: a prebuilt musl
# binary (CI installs one) would build the fuzzers for musl, where sanitizers
# can't link. Always build for the host's own target.
host=$(rustc +nightly -vV | sed -n 's/^host: //p')
for t in "$@"; do
  mkdir -p "fuzz/target/corpus/$t" "fuzz/corpus/$t"
  opts="-max_total_time=$seconds -print_final_stats=1"
  if [ -f "fuzz/dicts/$t.dict" ]; then opts="$opts -dict=fuzz/dicts/$t.dict"; fi
  if [ "$jobs" -gt 1 ]; then opts="$opts -fork=$jobs"; fi
  echo "== $t: ${seconds}s, $jobs job(s)"
  # shellcheck disable=SC2086
  cargo +nightly fuzz run -O --target "$host" "$t" "fuzz/target/corpus/$t" "fuzz/corpus/$t" -- $opts
done
