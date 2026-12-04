# Benchmarks

> **Measured on:** every number on this page was moved here unchanged from the
> old `oxidize/README.md` (and the root README) on 2026-12-04. Each section names
> the commit that first published its numbers; the code has changed since, and a
> re-measurement is planned. All runs were on a shared development machine (4
> CPUs given to the app unless stated), so read ratios, not absolute numbers.

## Summary

| | PHP | Rust |
|---|---:|---:|
| CSV report, 1M rows | 2.1 s | 0.25–0.8 s |
| XLSX export, 100k rows | 7.3–7.9 s, 351 MB | 0.35 s |
| Native route in mode B vs a Symfony request | ~1.4k req/s | ~18.5k req/s |

The first two rows come from [Big files](#big-files-csv-and-xlsx). The mode B
row was published in the root README (commit `8bd7f9d`, 2026-12-03) without its
method; its source is not recorded in the docs, so treat it as unverified until
the re-measurement.

Where it does not pay off: a request that mostly waits for the database gains
little, and a trivial endpoint inside Symfony (mode A) costs about the same as
PHP. Move CPU-heavy and memory-heavy work first. A real app, measured in both
modes: [the Symfony Demo case study](../case-study-symfony-demo.md#benchmark).

## Mode A: PHP vs Rust routes

*Commit `6eefdcc`, 2026-12-03.* [`oxidize/bench/run.sh`](../../oxidize/bench/run.sh):
nginx + php-fpm + opcache, `APP_ENV=prod`, the same app, 4 CPUs, wrk with 8
connections, 3 interleaved rounds (median). Twin routes produce identical output
(tested).

| endpoint | req/s | p50 ms |
|---|---:|---:|
| PHP hello JSON | 1378 | 3.91 |
| Rust hello JSON | 1418 | 3.64 |
| PHP stats over 200k rows | 68 | 107.9 |
| Rust stats over 200k rows | 351 | 13.9 |

Rust helps when a request does real CPU work (5.2x throughput, 7.8x lower median
here). For trivial or database-bound routes it doesn't matter either way: the
bridge itself costs about 5 µs per call (`Kernel::handle` in a CLI loop), and a
full Symfony request takes about 120 µs in-process for both twins. The first
single-round run suggested 0.8 ms of overhead; that was noise on a shared
machine, hence the interleaved rounds. p99 is still noisy.

## Big files: CSV and XLSX

*Commit `220ea1f`, 2026-12-03.* Where Rust pays off most in an existing Symfony
app. [`oxidize/bench/files.sh`](../../oxidize/bench/files.sh) (`make
oxidize-files`) runs the same jobs through the demo app (nginx + php-fpm +
opcache, prod, 4 CPUs), one request at a time, after checking that both sides
produce the same result (identical CSV reports, XLSX with the same rows):

| job | PHP | Rust | |
|---|---:|---:|---:|
| CSV report, 1M rows / 46 MB upload | 2.1 s (fgetcsv) | 0.25–0.8 s (PHP controller passes the upload's path) | ~3–8x |
| CSV report, same file as raw body | — | 0.35–0.46 s (fast route, no PHP) | |
| XLSX export, 100k rows | 7.3–7.9 s, **351 MB** (PhpSpreadsheet) | 0.35 s (rust_xlsxwriter) | ~21x |
| XLSX export, 1M rows | (not run: minutes, GBs) | 3.9–4.1 s, 24 MB file | |

Ranges are over runs on a shared machine (load average 8–30). PHP peak memory is
`memory_get_peak_usage()`; Rust memory is not counted by PHP.

The rule that makes this work: **pass paths or raw bytes, not data**. A PHP
controller hands Rust the upload's temp path
(`$rust->csvReport($file->getPathname(), ...)`), Rust reads and writes files
itself and returns a small result or the file bytes; converting a large array
between PHP and Rust would cost ~0.3 ms per 1000 rows.

## Fast routes (mode A)

*Commit `f94b2ab`, 2026-12-03.* nginx + php-fpm, 4 CPUs,
`BENCH=1 oxidize/tests/fastpath_e2e.sh`. What fast routes are:
[Routes and handlers](routes-and-handlers.md#fast-routes-mode-a).

| route | req/s | p50 |
|---|---:|---:|
| PHP controller | ~2800 | 2.8 ms |
| Rust route, normal path | ~2900 | 2.7 ms |
| Rust route, fast path, no PHP | ~8200 | 0.9 ms |
| Rust route, fast path, one PHP service | ~4000 | 2.0 ms |

## Mode B: request scopes

*Commit `a44a3cd`, 2026-12-03.* A demo handler with 7 PHP calls takes 12.6 ms per
request in a request scope and 34 ms on per-call requests (sequential curl, same
container). On an NTS embedded PHP (one thread) PHP work is serialized at ~230 µs
per hello request (commit `2609b3e`). See [Mode B](mode-b.md#request-scopes).

## Profiler overhead

*Commit `1311104`, 2026-12-04.* Measured with
[`oxidize/bench/trace_overhead.php`](../../oxidize/bench/trace_overhead.php) (CLI
loop against the demo extension, medians of 6 interleaved runs on a loaded
machine, noise about ±10%):

| call | HEAD before (no trace) | trace off | trace on | + handing events to PHP |
|---|---:|---:|---:|---:|
| `Kernel::handle`, no PHP call | 1.37 µs | 1.33 µs | 1.71 µs | 0.49 µs |
| `Kernel::handle`, one PHP service call (5 events) | 2.52 µs | 2.44 µs | 3.50 µs | 2.18 µs |
| `Kernel::fastHandle`, no PHP call | 2.00 µs | 2.23 µs | 2.52 µs | 0.50 µs |

So "off" is within noise of the build without the hooks, and a profiled request
pays about 0.3 µs per recorded crossing plus 0.45 µs per event when the collector
reads them, far below the profiler's own cost. What the profiler shows:
[Observability](observability.md#profiler-what-crossed-the-boundary).

## Other benchmarks in the repository

- `make oxidize-bench-realistic` ([`oxidize/bench/realistic.sh`](../../oxidize/bench/realistic.sh)):
  PHP vs Rust with real Redis and Postgres (Doctrine) in modes A and B; its
  results are not published in the docs yet.
- `make case-study-bench`: the Symfony Demo benchmark, results in the
  [case study](../case-study-symfony-demo.md#benchmark).
