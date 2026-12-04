# Case study: the Symfony Demo application, gradually in Rust

The [Symfony Demo](https://github.com/symfony/demo) (MIT) is the official reference
application of the Symfony project: a blog with a public part (post list with
pagination and tags, post pages with comments, an RSS feed, search), a login, and an
admin area to manage posts, on Doctrine ORM with SQLite, Twig, the Security component,
the Translation component (20+ locales) and the AssetMapper. This document moves four of
its endpoints to Rust with Oxidize, first inside the app (mode A), then with the Rust
server in front (mode B), checks that the Rust versions answer the same as the PHP ones,
and measures both.

Everything here is reproducible from this repository:

```bash
make image             # once: the oxidize-dev image (PHP 8.4 headers + Rust)
make case-study        # clone + patch the demo, build, parity tests (~1 min warm, ~3 min cold)
make case-study-bench  # the benchmark, twice (~20 min)
```

The demo itself is not vendored: `oxidize/examples/symfony-demo/setup.sh` clones the
pinned release into `oxidize/examples/symfony-demo/app/` (ignored) and applies this
repository's changes. Short version of the results:

- **Parity:** 85 checks (PHP route vs Rust route in mode A, mode B with Doctrine, mode B
  with native SQLite reads; login, CSRF, flash messages and `access_control` across PHP
  and native routes in mode B): 0 failures, 12 known differences, all one gap in Oxidize
  (`Cache-Control` in mode B, below).
- **Speed:** with the same SQLite tuning on both sides (`mmap_size`, second table),
  the RSS feed goes from 93 req/s (PHP) to 137 in mode A, 314 in mode B with Doctrine and
  498 to 786 in mode B with native reads; the search from 427 to 382 (mode A, no gain),
  361 (mode B with Doctrine) and 593 to 872 (native); the Twig-rendered list from 93 to
  134 in mode A and 85 to 126 in mode B. Where Rust only replaces the query and Twig still
  renders the page, the gain is small or negative; where the database is slow (default
  SQLite settings, first table) everything is slow and the native mode B path was even the
  slowest until the SQLite pitfall below was understood. Noisy machine: ratios, not
  absolute numbers.
- **Oxidize bugs and gaps found:** 5 (one bug that silently disables a mode B
  optimization, two request-scope gaps that broke rendering, one inconsistency, one
  deprecation), with reproductions below. None was fixed here (the bundle and the crates
  belong to other work in progress); the app works around the two that broke pages.

## The application

- **Version:** Symfony Demo **v2.9.0** (commit `8095ee6`), the last release on Symfony
  7.4 LTS; v3.x requires Symfony 8. PHP 8.4 (php-fpm, official `php:8.4-fpm` image,
  `intl` added), `APP_ENV=prod`, opcache with `validate_timestamps=0`, Symfony's preload
  file (`opcache.preload`), php-fpm `pm=static` with 12 workers.
- **Data:** the demo's own fixtures database (30 posts, 3 users, 9 tags,
  `data/database.sqlite`, used by the parity tests), and for the benchmark the same
  database scaled to **10,000 posts** (28,665 post/tag links) by
  `tests/scale-db.php`: copies of the fixture posts with unique titles, slugs and
  publication times. The schema is the demo's (no index on `published_at`; post rows
  carry the full Markdown body, so a table scan reads ~30 MB).
- **Database:** SQLite, as the demo ships it. A production deployment would more likely
  use PostgreSQL; SQLite keeps the setup to one file and makes the database cost very
  visible (no network round trip to hide behind).

## What was ported, and why these

The criteria a team would apply: endpoints that are read-only (no forms, no writes, so
nothing to keep in sync), called often (list pages, feeds, an API), and each exercising
one part of the integration.

| # | Endpoint | PHP (kept) | Rust | What it exercises |
|---|---|---|---|---|
| 1 | JSON post search | `/{_locale}/blog/search.json?q=` | `/{_locale}/rust/blog/search.json` | Doctrine query via `ctx.dbal()`, JSON |
| 2 | RSS feed | `/{_locale}/blog/rss.xml` (`?tag=`) | `/{_locale}/rust/blog/rss.xml` | the paginated query, XML built in Rust, a PHP service (translator) from Rust |
| 3 | Post list with pagination | `/{_locale}/blog/page/{page}`, `/{_locale}/blog/` | `/{_locale}/rust/blog/page/{page}`, `/{_locale}/rust/blog/` | query in Rust, page rendered by the app's own Twig templates (`ctx.render`), `Cache-Control` |
| 4 | Admin post list (ROLE_ADMIN) | `/{_locale}/admin/post/` (`#[IsGranted]`) | `/{_locale}/rust/admin/post/` | security through `access_control` (no attribute), current user, Twig |

Notes:

- The demo has no JSON search any more: v2.9.0 searches with a UX Live Component
  (`/_components/blog_search`, a stateful component re-rendered by POST). Porting that
  means porting the component protocol, which is not what a team would start with. The
  JSON search of earlier demo versions (`BlogController::search()` answered XHR with
  JSON) is restored as the PHP twin (`overlay/src/Controller/BlogSearchJsonController.php`,
  without the `htmlspecialchars()` the old one applied to JSON values).
- Both versions stay reachable side by side (Rust under `/{_locale}/rust/...`), which is
  what the parity tests and the benchmark need. In production the switch is
  `oxidize.replace: { blog_rss: rust_blog_rss }` (commented out in
  `overlay/config/packages/oxidize.yaml`): the PHP route, its name and URL stay, the Rust
  handler answers it, and removing the line switches back.
- The SQL is the SQL Doctrine runs for `PostRepository::findLatest()` (with the
  `Paginator`) and `findBySearchQuery()`, written out: a count, the page, the tags of the
  page's posts. Rust joins the author in the same query where PHP lazy-loads it.
- The same handler code is compiled into the PHP extension (mode A,
  `rust/src/lib.rs`) and into the mode B server (`rust/src/bin/server.rs`). In mode B a
  server started with `DEMO_NATIVE_DB=/path/to/db.sqlite` reads the blog tables with a
  native read-only SQLite connection (`rusqlite`) instead of Doctrine
  (`rust/src/store.rs`): the end state of a read path that no longer needs PHP. Twig
  pages still need PHP for the rendering.

### What I would not port

- **The post page** (`/blog/posts/{slug}`): it renders the comment form (Symfony Form,
  CSRF, a sub-request to `commentForm()`), Markdown through `league/commonmark` with
  the HTML sanitizer, and the `PostVoter`. Every piece is a PHP service call from Rust,
  so there is nothing left for Rust to do and one more place to keep in sync.
- **Login, logout, profile, the admin forms:** forms, validation, CSRF, password
  hashing, flash messages. Symfony does this well; in mode B it keeps doing it behind the
  Rust server (the parity tests log in, save the profile and see the flash message on a
  native route).
- **The Live Component search:** a protocol, not an endpoint.
- **Anything for speed alone when the database dominates** (search and the list, see the
  numbers): the gain is in the bytes Rust does not have to produce, not in the query.

## How: following "Getting started"

`oxidize/examples/symfony-demo/` holds the whole change set ([Getting started](oxidize/getting-started.md) applied to the demo):

| Path | What |
|---|---|
| `setup.sh` | clones v2.9.0, verifies the commit, applies `patches/`, copies `overlay/`, then the guide's steps |
| `rust/` | the app crate (started from `oxidize/templates/app-crate`; path dependencies inside this repository) |
| `overlay/` | `config/routes/oxidize.yaml`, `config/packages/oxidize.yaml`, the PHP twin of the search, two small PHP services (below) |
| `patches/` | one Twig template made array-friendly, one `access_control` rule |
| `docker/` | the runtime image (php-fpm + opcache + intl + nginx + Composer + wrk) and `compose.yaml` (mode A and mode B on one php-fpm pool) |
| `tests/parity.php`, `tests/parity.sh` | the parity tests |
| `bench/bench.sh` | the benchmark |

The guide's steps, as run by `setup.sh` (times from a warm run on this machine):

| Step | What | Time |
|---|---|---:|
| 1 | the crate in `rust/` | (committed) |
| 2 | `cargo build --release` in oxidize-dev: the extension and the mode B server | 3 s warm, 69 s cold |
| 3 | `extension=` in php.ini (`docker/php.ini`); `php -m` lists `symfony-demo-rust` | 3 s |
| 4 | `composer config repositories.oxidize path ...` + `composer require oxidize/oxidize-bundle:@dev`; Flex registered the bundle | 23 s (the demo's own install scripts: importmap, Sass) |
| 5 | `config/routes/oxidize.yaml`, `config/packages/oxidize.yaml`, `OXIDIZE_SERVICE_SECRET=` in `.env` | (overlay) |
| 6 | `cache:warmup` with the extension loaded; `debug:router` lists the 5 Rust routes | 5 s |

The guide worked as written for steps 1 to 6 on this real app. What it was missing (fixed
in the Oxidize docs, minimally; the README sections named below now live in
[Routes and handlers](oxidize/routes-and-handlers.md#routes),
[Calling PHP from Rust](oxidize/calling-php-from-rust.md#twig-context) and
[Mode B](oxidize/mode-b.md#request-scopes)):

1. **Underscore placeholders.** The demo's routes all live under `/{_locale}`. In mode A
   the bundle passes no placeholder starting with `_` to Rust (`RequestPacker` drops
   them), so `req.param("_locale")` fails; the handlers read the locale from the path.
   Now said in the "Routes" row of Features.
2. **Route import options are mode A only.** A `prefix:` or `requirements:` on the
   `type: oxidize` import (the natural way to put the Rust routes under `/{_locale}`)
   changes Symfony's routes but not the mode B server's router. Now in the same row.
3. **Twig templates written for entities.** `ctx.render()` passes plain data. The
   demo's `_post_tags.html.twig` tests `not post.tags.empty` (a Doctrine `Collection`
   method): on an array that key does not exist (an error with `strict_variables`, the
   dev default; silently true in prod). `post.tags is not empty` works for both
   (`patches/0001`). Now in the "Twig" row.
4. **What a request scope does not give a template** (mode B over php-fpm): no
   `_route_params`/`_locale`, and only Set-Cookie of Symfony's response changes. Now in
   "Request scopes" (details under "Bugs and gaps").

Not Oxidize, but on the way: Debian's nginx `fastcgi_params` pass `HTTP_HOST` as `$host`
(without the port), so absolute URLs differed between nginx (mode A) and the mode B
server; `docker/nginx.conf` passes `$http_host`. The demo uses Symfony's stateless CSRF
tokens (a JS double-submit cookie or a same-origin `Origin` header); a scripted login
must send `Origin`, as browsers do.

## Parity tests

`tests/parity.sh` starts `docker/compose.yaml` (php-fpm; nginx = mode A on :58189; the
mode B server with Doctrine on :58190 and with native SQLite on :58191, all on one
php-fpm pool) on a fresh copy of the fixtures database and runs `tests/parity.php`:

- **Every ported endpoint:** the PHP route on the mode A front is the reference; the Rust
  route is requested on all three fronts. Search with several queries (two terms, terms
  too short to count, no query, a locale), RSS for two locales, with an existing and an
  unknown tag, the list on pages 1, 2, 3 and 9 (beyond the last), in `fr`, with a tag in
  `de`, page 0 and a non-numeric page (404 both), the admin list anonymous (redirect to
  the login, the same `Location`), as `jane_admin` (the HTML) and as `john_user` (403).
- **Compared:** the status, `Content-Type`, `Cache-Control` where PHP sets it,
  `Location` for redirects; the body as decoded JSON, as canonical XML (without the
  channel's `<pubDate>`, which is "now"), or as HTML through DOM. Absolute URLs are
  compared without the port (each front has its own). The HTML normalizations all
  follow from the Rust route having another route name than its PHP twin (the demo's
  "show source code" panel shows the current controller, the navigation marks the
  "active" item by route name, the language selector links to the current route); the
  `oxidize.replace` switch, which keeps the PHP route, needs none of them. HTML comments
  are dropped (the ESI sidebar prints its render time to the second).
- **The PHP routes through the mode B front** (php-fpm fallback) answer the same as
  through nginx.
- **Mode B sessions,** on both mode B servers: a login with a forged CSRF token goes
  back to the form with "Invalid CSRF token."; a real login through the PHP fallback
  sets the session cookie; the native admin route then sees the user; saving the profile
  through PHP (form CSRF token, 303) leaves a flash message that the next native page
  shows, once; the French admin page renders in French; anonymous, `access_control`
  redirects the native route to the login.

Result: **85 checks, 0 failed, 12 known gaps** (the `Cache-Control` of the Twig pages in
mode B, G3 below; the test prints them and does not fail on them). The same tests run
on the 10,000-post database before every benchmark.

## Benchmark

**Setup.** One machine: 28 logical CPUs, 47 GB, WSL2 with Docker Desktop. The app's
containers (php-fpm with 12 workers, nginx, the mode B servers) share CPUs 0-3; wrk runs
in a container on CPUs 8-11 (`wrk -t2 -c8 --latency`), everything on the host network.
`APP_ENV=prod`, opcache + preload, the 10,000-post database. Each endpoint is warmed for
2 s, then 3 rounds of 10 s per endpoint, interleaved (so a load spike hits every
variant), medians reported. The parity tests run first on the same database.

**Noise.** This was measured while other jobs ran on the machine: the load average was
between 48 and 72 (and up to 100 during the exploratory runs) on 28 CPUs during the runs. Repeated runs on this machine differ by far more
than the usual ±5 %; earlier short runs of the same endpoints gave up to 2x different
numbers for PHP. Read the tables for ratios between rows of the same run and for
orders of magnitude, not for absolute numbers.

Variants:

- **PHP**: the demo's own controller through nginx + php-fpm.
- **Rust A**: the Rust route in the extension, through nginx + php-fpm (Symfony's
  kernel, router, firewall and listeners still run; the query goes through `ctx.dbal()`).
- **Rust B (dbal)**: the mode B server in front of the same php-fpm, handlers on
  `ctx.dbal()`: each request holds a php-fpm worker for its request scope.
- **Rust B (native)**: the mode B server reading SQLite natively. Because of G1 below
  it still opens a request scope for every native request (Symfony authorizes each one),
  so it still takes a php-fpm worker per request.
- **Rust B (native, no AC)**: the same with `OXIDIZE_ACCESS_CONTROL=none`, i.e. what
  mode B costs once G1 is fixed: the search and the feed take no PHP worker at all
  (benchmark-only server: the Rust admin page is unprotected on that port).
- **PHP via B**: the PHP list page through the mode B server (the fallback's cost).

### Default SQLite settings

Run of 2026-12-04 00:46 UTC; load average 61 before, 72 after.

| endpoint | implementation | req/s | p50 ms | p99 ms |
|---|---|---:|---:|---:|
| search | PHP | 160 | 49.71 | 94.12 |
| search | Rust A | 139 | 55.69 | 126.03 |
| search | Rust B (dbal) | 115 | 67.59 | 144.16 |
| search | Rust B (native) | 57 | 136.30 | 231.79 |
| search | Rust B (native, no AC) | 64 | 123.05 | 173.86 |
| rss | PHP | 49 | 144.04 | 303.34 |
| rss | Rust A | 82 | 92.11 | 139.91 |
| rss | Rust B (dbal) | 92 | 87.37 | 146.85 |
| rss | Rust B (native) | 38 | 207.39 | 276.43 |
| rss | Rust B (native, no AC) | 36 | 212.24 | 484.62 |
| page | PHP | 50 | 156.97 | 240.02 |
| page | PHP via B | 49 | 163.43 | 290.59 |
| page | Rust A | 61 | 123.77 | 237.09 |
| page | Rust B (dbal) | 62 | 124.15 | 198.69 |
| page | Rust B (native) | 29 | 263.00 | 421.04 |
| page | Rust B (native, no AC) | 29 | 261.34 | 378.02 |

### With `PRAGMA mmap_size = 256 MB` (PHP and Rust alike)

Run of 2026-12-04 00:56 UTC; load average 70 before, 48 after.

| endpoint | implementation | req/s | p50 ms | p99 ms |
|---|---|---:|---:|---:|
| search | PHP | 427 | 17.18 | 50.51 |
| search | Rust A | 382 | 20.42 | 46.00 |
| search | Rust B (dbal) | 361 | 21.79 | 42.55 |
| search | Rust B (native) | 593 | 13.12 | 26.78 |
| search | Rust B (native, no AC) | 872 | 8.16 | 30.10 |
| rss | PHP | 93 | 76.11 | 111.94 |
| rss | Rust A | 137 | 55.99 | 83.71 |
| rss | Rust B (dbal) | 314 | 24.50 | 46.28 |
| rss | Rust B (native) | 498 | 15.18 | 36.67 |
| rss | Rust B (native, no AC) | 786 | 9.37 | 23.89 |
| page | PHP | 93 | 88.05 | 144.07 |
| page | PHP via B | 95 | 82.24 | 144.75 |
| page | Rust A | 134 | 63.99 | 132.05 |
| page | Rust B (dbal) | 85 | 91.57 | 159.53 |
| page | Rust B (native) | 117 | 72.18 | 143.37 |
| page | Rust B (native, no AC) | 126 | 68.76 | 131.05 |

### Reading the numbers

- **The database decides first.** With the default SQLite settings every endpoint is
  bound by scanning the 30 MB post table (no index on `published_at`, wide rows): search
  and list pages are within noise of each other for PHP and Rust in mode A. The `mmap`
  pragma alone made PHP's search 2.7x faster, more than any Rust variant in the first table.
  Fix the query (an index, narrower rows, fewer queries) before porting anything.
- **Search (DB-bound, tiny response): Rust in mode A does not help** (139 vs 160 and
  382 vs 427 req/s, within noise, slightly worse): the request still boots Symfony, runs
  the firewall, and the same SQL through the same Doctrine connection; Rust only skips
  hydrating ten entities and `json_encode`. It pays off only when PHP leaves the request
  path entirely (mode B, native reads, 593 to 872 req/s with mmap), and even then the
  query time stays.
- **RSS (query + building a document): Rust helps in every mode.** Mode A 1.5-1.7x
  (it drops Doctrine's paginator, which runs three queries and hydrates entities with
  tags and authors, and the Twig template), mode B with Doctrine 3.4x with mmap (the
  request scope runs Symfony only up to the firewall: no controller, no template, no
  response listeners), native 5-8x.
- **The Twig page: small gains, and none in mode B.** Rust A is 1.2-1.4x (the query
  part); the rendering is the same Twig in the same PHP. In mode B the page must still
  open a request scope (a php-fpm worker) to render, and pays the FastCGI round trips on
  top: Rust B (dbal) is no faster than PHP (62 vs 50, 85 vs 93), native reads bring it to
  mode A level at best. Pages rendered by Twig stay in PHP until the templates move too.
- **Mode B without its fix (G1) gives back part of its advantage:** "native" vs "native,
  no AC" is 593 vs 872 (search) and 498 vs 786 (RSS) req/s with mmap: the difference is
  the request scope every native request opens for Symfony's firewall today.
- **The server in front costs nothing measurable** for PHP pages (list page: 49 vs 50,
  95 vs 93 req/s through the mode B server vs nginx).
- **p99** follows the same order but is noisy on this machine; the p50 ratios match the
  throughput ratios.

## Bugs and gaps found in Oxidize

None of these is fixed in this change: the bundle and the crates are being changed by
other work at the same time, and none blocked the case study completely. Each has a
reproduction against the running case study (`KEEP=1 tests/parity.sh` leaves it up).

**G1. Bug: over php-fpm, the mode B server can never read the `access_control` rules.**
`InternalHeadersListener` and `AccessMapListener` both listen on `kernel.request` at
priority 4095, and the first is registered first, so it strips `x-oxidize-secret` from
the request before `AccessMapListener` reads that header directly (the other internal
endpoints use `InternalSecrets::verify()`, which reads the recorded check). The endpoint
answers Symfony's 404, the server logs `cannot read the access_control rules
(/_oxidize/access-map answered HTTP 404 (an older bundle?)); every native request is
authorized by Symfony` and fails closed. Security holds (every native request passes the
firewall, which is why the parity tests still pass), but every native request then opens
a request scope and holds a php-fpm worker, including public routes that never call PHP:
the "no PHP worker unless needed" property of mode B is gone. Repro:

```bash
docker run --rm --network host oxidize-sdemo-runtime curl -s -o /dev/null -w '%{http_code}\n' \
  -H 'x-oxidize-secret: case-study-service-secret-0123456789' http://127.0.0.1:58189/_oxidize/access-map
# 404 (expected: 200 with the rules)
docker logs sdemo-parity-mode-b-1 2>&1 | grep 'cannot read the access_control rules'
```

The likely fix is one line (`InternalSecrets::verify($request, self::SECRET_HEADER,
$this->secret)` in `AccessMapListener`) plus a test that runs `InternalHeadersListener`
first. The demo app's E2E did not catch it because its `access_control` checks expect
the same 401/403 that failing closed produces.

**G2. Gap: a php-fpm request scope has no route parameters and no locale.**
`FpmScopeListener` presets `_controller` and `_route`, so `RouterListener` returns early
and the request has no `_route_params`, no `_locale`, and `LocaleListener` keeps the
default locale. A Twig page rendered from a native route then fails as soon as it links
to the current route: the demo's language selector,
`path(app.current_route, app.current_route_parameters|merge({_locale: ...}))`, threw
`Some mandatory parameters are missing ("page") to generate a URL for route
"rust_blog_page"` (HTTP 500 in mode B, fine in mode A); and `/fr/...` pages rendered in
English. Workaround in the app: `overlay/src/Oxidize/ScopeRouteAttributes.php` (an
`#[AsRustService]` that sets `_route_params`, `_locale`, the request locale and the
`LocaleSwitcher`; one PHP call before `ctx.render()`, a no-op in mode A). Repro: remove
the `restore_route_attributes(..)` call in `blog_page()`, rebuild, and request
`http://127.0.0.1:58190/en/rust/blog/page/2`. A fix belongs in the scope: match the real
path with Symfony's router (or send the native router's parameters in the meta frame)
and set the route attributes before the locale listener runs.

**G3. Gap: Symfony's response changes do not reach a native response.** In a request
scope `kernel.response` runs, but only Set-Cookie is relayed. The demo's layout calls
`is_granted()`, which touches the session, so Symfony's session listener turns the
list page's `Cache-Control: public, s-maxage=10` (from `#[Cache]`, mirrored by the Rust
handler) into `max-age=0, must-revalidate, private`. In mode A the Rust page gets the
same treatment (it is a Symfony response); in mode B it stays `public`: a shared cache
would cache a page that, for a logged-in user, contains their name. The same applies to
any header a listener adds (CORS, security headers, `Vary`). Repro:

```bash
# (on Docker Desktop run curl in a container with --network host, as above)
curl -s -D - -o /dev/null http://127.0.0.1:58189/en/rust/blog/page/2 | grep -i cache-control   # private (mode A)
curl -s -D - -o /dev/null http://127.0.0.1:58190/en/rust/blog/page/2 | grep -i cache-control   # public (mode B)
```

The parity tests report these 12 cases as known gaps. A fix would relay the final
response headers of the scope (or at least `Cache-Control`/`Vary`) and merge them with
the handler's.

**G4. Inconsistency: underscore placeholders reach Rust in mode B but not in mode A.**
`RequestPacker::request()` drops route parameters starting with `_`; the mode B server
passes every path capture (`to_oxidize_request()` gets axum's parameters). A handler that
reads `req.param("_locale")` works in mode B and returns 500 in mode A (found by
reading the code while working around it; the handlers read the path instead).

**G5. A deprecation per scope request.** Every php-fpm request scope logs `Since
symfony/http-foundation 7.4: Trying to use "Response::sendHeaders()" after headers have
already been sent is deprecated and will throw a PHP warning in 8.0` (the scope sends its
headers early, then Symfony sends the response). On Symfony 8 this becomes a warning per
native request. Repro: `docker logs sdemo-parity-fpm-1 2>&1 | grep -c sendHeaders`.

## Pitfalls (not Oxidize bugs)

- **One process, many threads, SQLite.** Without `mmap_size`, the native SQLite reads in
  the mode B server did not scale with concurrency: 57 req/s with one connection, 52-67
  with four or eight, while php-fpm's processes scaled to ~150 (sequential latency was
  equal, ~18 ms). The server used 350 % CPU for those 60 req/s, so this is not a lock
  but each scan of the 30 MB table getting ~3x more expensive when eight run in one
  process through SQLite's page cache and `read()`. `PRAGMA mmap_size` fixed it (more
  than 1,000 req/s). A first benchmark said "native Rust is 3x slower than PHP"; the
  honest comparison gives PHP the same pragma (a 20-line Doctrine middleware,
  `overlay/src/Doctrine/SqliteMmapMiddleware.php`) and both tables are above.
- **Absolute URLs** need the scheme and host: the Rust `Request` has the `Host` header
  but no scheme; the handlers assume `http` (as Symfony does without trusted proxies).
- **Translations** are a PHP service call from Rust; the handlers cache them per
  process and locale (they only change with a deploy).
- **The Rust is longer than the PHP it replaces** (below): Doctrine's paginator,
  repository and the Twig RSS template are short because the ORM and Twig do the work.

## Effort

Lines of code (without blank lines and comments, without tests):

| | Lines |
|---|---:|
| Rust handlers, queries, RSS (`handlers.rs`) | 355 |
| Date formatting (`dates.rs`, to avoid a date crate) | 104 |
| SQL access for both modes (`store.rs`) | 99 |
| PHP added: JSON search twin, scope workaround, SQLite middleware | ~90 |
| Config and patches (routes, bundle config, one `access_control` rule, one template line) | ~25 |
| Setup, compose, Dockerfile, parity tests, benchmark | ~650 |

For comparison, the PHP these endpoints use: `BlogController::index()` and `search()`
(~25 lines), `PostRepository::findLatest()`/`findBySearchQuery()` (~50), `Paginator`
(~100), `index.xml.twig` (25).

Time, wall clock of one agent session (an AI coding agent; a person new to the
code base would need longer, mostly for the reading): reading the guide, the demo and
the relevant Oxidize code ~10 min; the crate, overlay and Docker setup ~10 min (the
setup ran through the first time); parity tests and debugging the mode B rendering (G1,
G2, G3 found here) ~15 min; the SQLite scaling investigation ~10 min; benchmark runs
~20 min; this document ~15 min.
