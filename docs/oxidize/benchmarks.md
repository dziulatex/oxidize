# Benchmarks

> **Measured on:** every number on this page except the
> [case study](../case-study-symfony-demo.md#benchmark) was re-measured after the
> 0.1.0 release, on 2026-12-04/05, at commit `ea1ff29` (the code is the same as
> `510c8fe`, the commit before it). Earlier numbers, first published at the
> commits named in each section, are shown next to the new ones where they
> differ.
>
> **Machine:** WSL2 on an AMD Ryzen 9 7950X3D (28 logical CPUs in the VM),
> Docker Desktop. Other projects' containers were running but idle; each section
> gives the 1-minute load during its runs (most of it caused by the benchmark
> itself). Pinning is the scripts' own: `run.sh` and `files.sh` give the app
> container `--cpus 4`, `realistic.sh` pins the app to CPUs 0-3, Postgres to 4-5,
> Redis to 6 and wrk to 8-11. The load generator for the host-side scripts was
> pinned with `taskset -c 20-27`.
>
> **Noise:** run-to-run spread in throughput was ±1–4%, and p99 varies more than
> that. Read ratios, not absolute numbers: on another machine they will differ.

## Summary

| | PHP | Rust |
|---|---:|---:|
| CSV report, 1M rows | 2.2 s | 0.25–0.39 s |
| XLSX export, 100k rows | 7.9–8.1 s, 351 MB | 0.37 s |
| Native route in mode B vs a Symfony request (hello JSON) | ~1.3k req/s | ~27k req/s |

The first two rows come from [Big files](#big-files-csv-and-xlsx), the third
from [Mode B: native routes](#mode-b-native-routes).

Where it does not pay off: a request that mostly waits for the database gains
little, and a trivial endpoint inside Symfony (mode A) costs about the same as
PHP. Move CPU-heavy and memory-heavy work first. A real app, measured in both
modes: [the Symfony Demo case study](../case-study-symfony-demo.md#benchmark).

## Mode A: PHP vs Rust routes

[`oxidize/bench/run.sh`](../../oxidize/bench/run.sh): nginx + php-fpm + opcache,
`APP_ENV=prod`, the same app, `--cpus 4`, wrk with 8 connections, 3 interleaved
rounds of 10 s (median). The script was run 3 times (load 3–5). The table shows
the median of the three runs, with the range of their medians. Twin routes
produce identical output (tested).

| endpoint | req/s | p50 ms | p99 ms | was (`6eefdcc`) |
|---|---:|---:|---:|---|
| PHP hello JSON | 1241 (1173–1255) | 3.43 | 54 | 1378 req/s, 3.91 ms |
| Rust hello JSON | 1306 (1274–1309) | 3.28 | 54 | 1418 req/s, 3.64 ms |
| PHP stats over 200k rows | 72 (72–72) | 104.9 | 169 | 68 req/s, 107.9 ms |
| Rust stats over 200k rows | 460 (454–465) | 9.54 | 62 | 351 req/s, 13.9 ms |

Rust helps when a request does real CPU work: 6.4x the throughput and 11x lower
median latency here (it was 5.2x and 7.8x). For trivial or database-bound routes
it doesn't matter either way. A full Symfony request takes about 115–120 µs
in-process for both hello twins (prod kernel, `handle()` + `terminate()` in a
CLI loop, median of 7 rounds × 5000 requests, 3 runs, one CPU), and
`Kernel::handle` itself costs about 1.1 µs (see [Profiler overhead](#profiler-overhead)).
The 5 µs published earlier was not reproduced. The first single-round
run, before 6eefdcc, suggested 0.8 ms of overhead; that was noise on a shared
machine, hence the interleaved rounds. p99 stays noisy.

## Big files: CSV and XLSX

Where Rust pays off most in an existing Symfony app.
[`oxidize/bench/files.sh`](../../oxidize/bench/files.sh) (`make oxidize-files`)
runs the same jobs through the demo app (nginx + php-fpm + opcache, prod,
`--cpus 4`), one request at a time, after checking that both sides produce the
same result (identical CSV reports, XLSX with the same rows). Each time is the
median of 3 requests. The script was run twice (load 1.5–3), and the table shows
both medians.

| job | PHP | Rust | |
|---|---:|---:|---:|
| CSV report, 1M rows / 46 MB upload | 2.18–2.23 s (fgetcsv) | 0.25–0.26 s (PHP controller passes the upload's path) | ~8.5x |
| CSV report, same file as raw body | — | 0.38–0.39 s (fast route, no PHP) | |
| XLSX export, 100k rows | 7.87–8.06 s, **351 MB** (PhpSpreadsheet) | 0.37–0.38 s (rust_xlsxwriter) | ~21x |
| XLSX export, 1M rows | (not run: minutes, GBs) | 4.48–4.68 s, 24 MB file | |

Earlier (`220ea1f`, load average 8–30): PHP CSV 2.1 s, Rust 0.25–0.8 s by path
and 0.35–0.46 s by body; XLSX 100k 7.3–7.9 s vs 0.35 s; XLSX 1M 3.9–4.1 s. The
wide Rust CSV range is gone on a quiet machine. The 1M-row XLSX export is ~15%
slower now; rust_xlsxwriter was upgraded since (0.105), but this was not isolated.
PHP peak memory is `memory_get_peak_usage()`; Rust memory is not counted by PHP.

The rule that makes this work: **pass paths or raw bytes, not data**. A PHP
controller hands Rust the upload's temp path
(`$rust->csvReport($file->getPathname(), ...)`), Rust reads and writes files
itself and returns a small result or the file bytes; converting a large array
between PHP and Rust would cost ~0.3 ms per 1000 rows.

## Fast routes (mode A)

`BENCH=1 oxidize/tests/fastpath_e2e.sh`: nginx + php-fpm, wrk `-t4 -c8 -d6s`.
The script does not limit the container's CPUs. It was run 3 times (load 1–6);
the table shows the median, with the range across runs. What fast routes are:
[Routes and handlers](routes-and-handlers.md#fast-routes-mode-a).

| route | req/s | p50 | was (`f94b2ab`) |
|---|---:|---:|---|
| PHP controller | 2460 (2408–2471) | 3.2 ms | ~2800, 2.8 ms |
| Rust route, normal path | 2537 (2521–2588) | 3.1 ms | ~2900, 2.7 ms |
| Rust route, fast path, no PHP | 6346 (6286–6522) | 1.2 ms | ~8200, 0.9 ms |
| Rust route, fast path, one PHP service | 3484 (3483–3489) | 2.2 ms | ~4000, 2.0 ms |

The fast path still gives 2.5x the throughput of a Symfony request, but every row
is 10–23% below the earlier numbers. The PHP controller, which no Oxidize change
touches, dropped too, so part of the difference is the machine or Docker. The
rest was not isolated.

## Mode B: native routes

[`oxidize/bench/realistic.sh`](../../oxidize/bench/realistic.sh)'s setup (with
`KEEP=1`): one container on the host network, pinned to CPUs 0-3, runs nginx +
php-fpm (8 static workers, mode A) and `oxidize-demo-server` in front of the same
php-fpm (mode B). wrk ran in a container on CPUs 8-11, `-t4 -c8 --latency`, with
3 interleaved rounds of 10 s (load 5–8, mostly wrk and the app). The table shows
the median, with the range across rounds.

| endpoint | req/s | p50 | p99 |
|---|---:|---:|---:|
| PHP hello, nginx + php-fpm (mode A) | 1340 (1337–1374) | 5.7 ms | 12.9 ms |
| Rust hello inside Symfony (mode A) | 1374 (1362–1389) | 5.5 ms | 12.5 ms |
| PHP hello through the mode B server (proxied to php-fpm) | 1267 (1164–1284) | 6.0 ms | 14.3 ms |
| Rust hello, native route in mode B | 27456 (27283–28635) | 0.26 ms | 0.96 ms |
| the same with `OXIDIZE_ACCESS_CONTROL=none` | 27314 (26867–28781) | 0.25 ms | 0.98 ms |

A native route that needs no PHP serves ~20x the requests of the same hello
through Symfony. The default access_control mode costs nothing measurable on
routes no rule covers: the rules are fetched once at startup and checked in
Rust, as the last row shows. Proxying a PHP request through the server costs
about 5% against nginx.

The root README published "~18.5k req/s vs ~1.4k" for this comparison at
`8bd7f9d` without a method; the re-measurement above replaces it. With the
server's port published through Docker (`-p`) instead of the host network, the
same native route gives ~16.3k req/s; that comparison is in the next section.

## Mode B: request scopes

Same setup. `GET /rust/scope/count` makes 7 PHP calls in one handler. 200
sequential curl requests from inside the container; the table shows the median
time per request in each of 3 runs.

| | per request | was (`a44a3cd`) |
|---|---:|---:|
| request scope (default) | 4.85–5.01 ms | 12.6 ms |
| per-call requests (`OXIDIZE_FPM_SCOPES=0`) | 21.3–22.1 ms | 34 ms |

A scope makes this handler ~4.4x faster than per-call requests (it was 2.7x).
The earlier numbers came from the mode B E2E container on a loaded machine; the
cause of the difference was not isolated.

On an NTS embedded PHP (one PHP thread), PHP work is serialized: a PHP hello
request through the server takes ~274 µs (268–281 µs; 3647 req/s, p50 2.1 ms,
3 rounds of 10 s). Before, it was ~230 µs, at `2609b3e`. That run used
`make oxidize-server-embed`, the server container on CPUs 0-3 with its port
published through Docker, and wrk on the host. In the same container a native
route serves 16.3k req/s (p50 0.46 ms). See [Mode B](mode-b.md#request-scopes).

## Realistic: Redis and Postgres

`make oxidize-bench-realistic` ([`oxidize/bench/realistic.sh`](../../oxidize/bench/realistic.sh)):
PHP vs Rust with real Redis and Postgres (Doctrine), in modes A and B, after
checking that each twin leaves the same responses and Redis/DB state. Pinning is
as described above. There are 3 interleaved rounds of 10 s, and the table shows
medians (load 5–10, mostly the benchmark's own containers).

| scenario | mode | impl | req/s | p50 ms | p99 ms |
|---|---|---|---:|---:|---:|
| S1 push to a Redis list | A | PHP | 1194 | 6.37 | 14.48 |
| S1 | A | Rust | 1286 | 5.95 | 13.26 |
| S1 | B | PHP | 1094 | 6.86 | 15.67 |
| S1 | B | Rust (no PHP call) | 16609 | 0.42 | 1.33 |
| S2 Doctrine insert + last 10 | A | PHP | 374 | 20.95 | 33.00 |
| S2 | A | Rust -> PHP service | 344 | 22.92 | 34.72 |
| S2b the same SQL natively | A | Rust (sqlx) | 825 | 9.16 | 17.69 |
| S2 | B | PHP | 333 | 23.69 | 39.39 |
| S2 | B | Rust -> PHP service | 341 | 23.06 | 36.60 |
| S2b | B | Rust (sqlx) | 1661 | 4.36 | 10.62 |
| S3 Messenger dispatch (Redis transport) | A | PHP | 1016 | 7.41 | 17.66 |
| S3 | A | Rust -> PHP service | 1085 | 6.99 | 15.65 |
| S3 | B | PHP | 958 | 7.86 | 18.12 |
| S3 | B | Rust -> PHP service | 910 | 8.40 | 17.44 |

A Rust handler that calls a PHP service runs at PHP speed, because the PHP work
dominates. The gain comes from work Rust does without PHP: Redis in mode B
(15x), or SQL through sqlx (2.2x in mode A, 5x in mode B).

## Profiler overhead

[`oxidize/bench/trace_overhead.php`](../../oxidize/bench/trace_overhead.php)
runs a CLI loop against the demo extension, with 7 interleaved rounds × 20000
calls on one pinned CPU. The script was run 3 times; the table shows the median
of the three, with the range in brackets (load 5–6, mostly left over from the
previous benchmark).

| call | trace off | trace on | + handing events to PHP | was (`1311104`): off / on / drain |
|---|---:|---:|---:|---|
| `Kernel::handle`, no PHP call | 1.06 µs (1.05–1.15) | 1.41 µs | 0.39 µs | 1.33 / 1.71 / 0.49 µs |
| `Kernel::handle`, one PHP service call (5 events) | 2.18 µs (2.08–2.41) | 2.89 µs | 1.57 µs | 2.44 / 3.50 / 2.18 µs |
| `Kernel::fastHandle`, no PHP call | 1.75 µs (1.61–1.89) | 2.18 µs | 0.41 µs | 2.23 / 2.52 / 0.50 µs |

At `1311104`, "off" was within noise (±10%, loaded machine) of a build without
the trace hooks; that baseline needs an older build and was not re-measured.
A profiled request pays about 0.3–0.4 µs per recorded crossing, plus about
0.4 µs per event when the collector reads them. That is far below the
profiler's own cost. What the profiler shows:
[Observability](observability.md#profiler-what-crossed-the-boundary).

## Not re-measured

- `make case-study-bench`: the Symfony Demo benchmark keeps its own numbers and
  dates in the [case study](../case-study-symfony-demo.md#benchmark).
