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
  and native routes in mode B): 0 failures, 0 known differences. (The original session
  had 12 known differences, all one gap in Oxidize, since fixed.)
- **Speed:** with the same SQLite tuning on both sides (`mmap_size`, second table),
  the RSS feed goes from 107 req/s (PHP) to 145 in mode A, 353 in mode B with Doctrine and
  923 in mode B with native reads (8.6x); the search from 393 to 369 in mode A (no gain),
  401 in mode B with Doctrine (no gain) and 1,220 with native reads (3.1x); the
  Twig-rendered list from 104 to 195 in mode A and 160 to 173 in mode B. Where Rust only
  replaces the query and Doctrine and the firewall still run, the search gains nothing;
  where the database is slow (default SQLite settings, first table) every variant is
  within 0.9-1.7x of PHP. Noisy machine: ratios, not absolute numbers.
- **Oxidize bugs and gaps found:** 5 (one bug that silently disabled a mode B
  optimization, two request-scope gaps that broke rendering, one inconsistency, one
  deprecation), with reproductions below. All five are fixed in Oxidize since (commits
  `02c2409`, `4b6780f`, `727f769`); the app's workaround for the rendering gap is gone.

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
| `overlay/` | `config/routes/oxidize.yaml`, `config/packages/oxidize.yaml`, the PHP twin of the search, a Doctrine middleware for the SQLite tuning (below) |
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

The guide worked as written for steps 1 to 6 on this real app. What it was missing in
the original session (fixed in the Oxidize docs then; the README sections named below
now live in [Routes and handlers](oxidize/routes-and-handlers.md#routes),
[Calling PHP from Rust](oxidize/calling-php-from-rust.md#twig-context) and
[Mode B](oxidize/mode-b.md#what-symfonys-request-in-a-scope-sees)):

1. **Underscore placeholders.** The demo's routes all live under `/{_locale}`. In mode A
   the bundle passed no placeholder starting with `_` to Rust (`RequestPacker` dropped
   them), so `req.param("_locale")` failed; the handlers read the locale from the path
   (they still do). Since G4 was fixed, a route's own `_` placeholders reach the handler
   in both modes, and the docs say so.
2. **Route import options are mode A only.** A `prefix:` or `requirements:` on the
   `type: oxidize` import (the natural way to put the Rust routes under `/{_locale}`)
   changes Symfony's routes but not the mode B server's router. Now in the same row.
3. **Twig templates written for entities.** `ctx.render()` passes plain data. The
   demo's `_post_tags.html.twig` tests `not post.tags.empty` (a Doctrine `Collection`
   method): on an array that key does not exist (an error with `strict_variables`, the
   dev default; silently true in prod). `post.tags is not empty` works for both
   (`patches/0001`). Now in the "Twig" row.
4. **What a request scope did not give a template** (mode B over php-fpm): no
   `_route_params`/`_locale`, and only Set-Cookie of Symfony's response changes. Both
   are fixed (G2, G3); "What Symfony's request in a scope sees" in the Mode B docs now
   lists the route attributes and the headers that are relayed.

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

Result (2026-12-05, commit `16b3dac`): **85 checks, 0 failed, 0 known gaps**, on the
fixtures and on the 10,000-post database (the same tests run before every benchmark).
The original session reported 12 known gaps (the `Cache-Control` of the Twig pages in
mode B, G3 below); the test still prints any known gap without failing on it, and has
none left to print.

## Benchmark

**Setup.** One machine: 28 logical CPUs, 47 GB, WSL2 with Docker Desktop. The app's
containers (php-fpm with 12 workers, nginx, the mode B servers) share CPUs 0-3; wrk runs
in a container on CPUs 8-11 (`wrk -t2 -c8 --latency`), everything on the host network.
`APP_ENV=prod`, opcache + preload, the 10,000-post database. Each endpoint is warmed for
2 s, then 3 rounds of 10 s per endpoint, interleaved (so a load spike hits every
variant), medians reported. The parity tests run first on the same database.

**Noise.** Measured on 2026-12-05 at commit `16b3dac` (with this document's change to
the example). The load average was 2.8 when the run started, but other jobs started on
the machine during it: it rose to 40-61 during the first table and stayed between 22
and 39 during the second (28 CPUs). Repeated runs on this machine differ by more than
the usual ±5 %; earlier short runs of the same endpoints gave up to 2x different
numbers for PHP. Read the tables for ratios between rows of the same run and for
orders of magnitude, not for absolute numbers.

Variants:

- **PHP**: the demo's own controller through nginx + php-fpm.
- **Rust A**: the Rust route in the extension, through nginx + php-fpm (Symfony's
  kernel, router, firewall and listeners still run; the query goes through `ctx.dbal()`).
- **Rust B (dbal)**: the mode B server in front of the same php-fpm, handlers on
  `ctx.dbal()`: each request holds a php-fpm worker for its request scope.
- **Rust B (native)**: the mode B server reading SQLite natively. The server reads the
  app's `access_control` rules from the bundle and applies them itself, so the search
  and the feed (public, no PHP call) take no php-fpm worker at all; the list page still
  opens a request scope to render its Twig template.
- **PHP via B**: the PHP list page through the mode B server (the fallback's cost).

The original session also had a "Rust B (native, no AC)" variant (a benchmark-only
server with `OXIDIZE_ACCESS_CONTROL=none`) to simulate the fix of G1, under which every
native request opened a request scope. With G1 fixed it measured the same as "Rust B
(native)" (search 199 vs 196 and 1,220 vs 1,226 req/s, list page 76 vs 79 and 173 vs
166, RSS 108 vs 112 and 923 vs 1,082, the last within this run's noise), so the
variant and its port were removed.

### Default SQLite settings

Run of 2026-12-05 00:52 UTC; load average 9.0 before (rising), 39 after.

| endpoint | implementation | req/s | p50 ms | p99 ms |
|---|---|---:|---:|---:|
| search | PHP | 177 | 44.37 | 88.59 |
| search | Rust A | 170 | 46.22 | 86.73 |
| search | Rust B (dbal) | 161 | 49.50 | 92.61 |
| search | Rust B (native) | 199 | 40.02 | 72.83 |
| rss | PHP | 64 | 120.10 | 178.55 |
| rss | Rust A | 91 | 84.04 | 117.02 |
| rss | Rust B (dbal) | 94 | 85.67 | 153.52 |
| rss | Rust B (native) | 108 | 73.90 | 120.88 |
| page | PHP | 55 | 143.99 | 212.00 |
| page | PHP via B | 52 | 152.03 | 251.99 |
| page | Rust A | 76 | 104.41 | 168.09 |
| page | Rust B (dbal) | 73 | 107.64 | 168.94 |
| page | Rust B (native) | 76 | 104.47 | 184.92 |

### With `PRAGMA mmap_size = 256 MB` (PHP and Rust alike)

Run of 2026-12-05 01:02 UTC; load average 39 before, 22 after.

| endpoint | implementation | req/s | p50 ms | p99 ms |
|---|---|---:|---:|---:|
| search | PHP | 393 | 19.49 | 39.27 |
| search | Rust A | 369 | 20.98 | 44.92 |
| search | Rust B (dbal) | 401 | 19.45 | 39.60 |
| search | Rust B (native) | 1220 | 6.05 | 17.43 |
| rss | PHP | 107 | 72.02 | 103.94 |
| rss | Rust A | 145 | 55.96 | 64.06 |
| rss | Rust B (dbal) | 353 | 22.56 | 39.69 |
| rss | Rust B (native) | 923 | 7.99 | 21.95 |
| page | PHP | 104 | 82.01 | 131.94 |
| page | PHP via B | 101 | 79.92 | 128.97 |
| page | Rust A | 195 | 34.49 | 88.16 |
| page | Rust B (dbal) | 160 | 61.68 | 94.41 |
| page | Rust B (native) | 173 | 35.65 | 90.69 |

### Reading the numbers

- **The database decides first.** With the default SQLite settings every endpoint is
  bound by scanning the 30 MB post table (no index on `published_at`, wide rows): every
  Rust variant is within 0.9-1.7x of PHP. The `mmap` pragma alone made PHP's search
  2.2x faster, more than any Rust variant gains in the first table. Fix the query (an
  index, narrower rows, fewer queries) before porting anything.
- **Search (DB-bound, tiny response): Rust does not help while Symfony still runs**
  (mode A 170 vs 177 and 369 vs 393 req/s, mode B with Doctrine 161 vs 177 and 401 vs
  393: within noise, if anything slightly worse): the request still boots Symfony, runs
  the firewall, and the same SQL through the same Doctrine connection; Rust only skips
  hydrating ten entities and `json_encode`. It pays off when PHP leaves the request path
  entirely: native reads in mode B, 1,220 vs 393 req/s (3.1x) with mmap, and even then
  the query time stays (only 1.1x without mmap).
- **RSS (query + building a document): Rust helps in every mode.** Mode A 1.4x (it drops
  Doctrine's paginator, which runs three queries and hydrates entities with tags and
  authors, and the Twig template), mode B with Doctrine 3.3x with mmap (the request
  scope runs Symfony only up to the firewall: no controller, no template, no response
  listeners), native 8.6x with mmap (1.7x without).
- **The Twig page: real but bounded gains.** Rust A is 1.4x (default) to 1.9x (mmap):
  the query part, and Doctrine's hydration of 10 posts with tags and authors; the
  rendering is the same Twig in the same PHP. In mode B the page must still open a
  request scope (a php-fpm worker) to render, and pays the FastCGI round trips on top:
  1.3-1.5x with Doctrine, 1.4-1.7x with native reads, at most mode A level. Pages
  rendered by Twig stay mostly PHP-bound until the templates move too. (In the original
  session mode B with Doctrine was no faster than PHP here; the page now makes one PHP
  call fewer, since the G2 workaround is gone, and that run was under heavier load. I
  did not isolate the two.)
- **The server in front costs nothing measurable** for PHP pages (list page: 52 vs 55,
  101 vs 104 req/s through the mode B server vs nginx, within noise).
- **p99** follows the same order but is noisy on this machine; the p50 ratios match the
  throughput ratios.

**Compared with the original session** (2026-12-04, load 48-72, before the fixes; mmap
table, req/s): native mode B search 593 → 1,220 and RSS 498 → 923, close to or above the
original "no AC" simulation of the G1 fix (872 and 786). Without mmap native reads went
from 57 to 199 (search) and 38 to 108 (RSS) req/s, so they no longer trail PHP; part of
that is G1 (no request scope per native request), part is not explained by it (the
original "no AC" variant got only 64 and 36). Since then the server's bundled SQLite was
updated (rusqlite 0.43, commit `edca086`), and the load differed; I did not isolate
which one matters. The PHP rows moved by 5-30 % between the runs with no change on the
PHP side, which is the noise this machine has.

## Bugs and gaps found in Oxidize

Found in the original session (2026-12-04), which fixed none of them (the bundle and
the crates were being changed by other work at the same time) and worked around the two
that broke pages. All five are fixed in Oxidize since; the descriptions and
reproductions below are kept as the record of what the case study found, each with the
fixing commit. The reproductions run against the running case study (`KEEP=1
tests/parity.sh` leaves it up) and now show the fixed behaviour.

**G1. Bug (fixed in `02c2409`): over php-fpm, the mode B server could never read the `access_control` rules.**
`InternalHeadersListener` and `AccessMapListener` both listen on `kernel.request` at
priority 4095, and the first was registered first, so it stripped `x-oxidize-secret` from
the request before `AccessMapListener` read that header directly (the other internal
endpoints use `InternalSecrets::verify()`, which reads the recorded check). The endpoint
answered Symfony's 404, the server logged `cannot read the access_control rules
(/_oxidize/access-map answered HTTP 404 (an older bundle?)); every native request is
authorized by Symfony` and failed closed. Security held (every native request passes the
firewall, which is why the parity tests passed), but every native request then opened
a request scope and held a php-fpm worker, including public routes that never call PHP:
the "no PHP worker unless needed" property of mode B was gone. Repro:

```bash
docker run --rm --network host oxidize-sdemo-runtime curl -s -o /dev/null -w '%{http_code}\n' \
  -H 'x-oxidize-protocol: 1' -H 'x-oxidize-secret: case-study-service-secret-0123456789' \
  http://127.0.0.1:58189/_oxidize/access-map
# was 404; now 200 with the rules (today's bundle also requires the protocol
# header and answers 409 without it)
docker logs sdemo-parity-mode-b-1 2>&1 | grep 'access_control rules'
# was "cannot read the access_control rules"; now "access_control rules loaded: 1 rules"
```

The demo app's E2E did not catch it because its `access_control` checks expect the same
401/403 that failing closed produces. Fixed: `AccessMapListener` asks `InternalSecrets`
for the recorded check, with a test that runs `InternalHeadersListener` first; the
server logs `access_control rules loaded: N rules`, and the E2E checks that a native
route outside the rules opens no scope (`4b6780f`). The benchmark's native search and
RSS rows show what that is worth.

**G2. Gap (fixed in `4b6780f`): a php-fpm request scope had no route parameters and no locale.**
`FpmScopeListener` preset `_controller` and `_route`, so `RouterListener` returned early
and the request had no `_route_params`, no `_locale`, and `LocaleListener` kept the
default locale. A Twig page rendered from a native route then failed as soon as it links
to the current route: the demo's language selector,
`path(app.current_route, app.current_route_parameters|merge({_locale: ...}))`, threw
`Some mandatory parameters are missing ("page") to generate a URL for route
"rust_blog_page"` (HTTP 500 in mode B, fine in mode A); and `/fr/...` pages rendered in
English. The original session worked around it in the app with an `#[AsRustService]`
(`ScopeRouteAttributes`) that set `_route_params`, `_locale`, the request locale and the
`LocaleSwitcher`: one PHP call before every `ctx.render()`. Fixed: the server sends the
native route's path parameters in the php-fpm meta frame, and the scope's Symfony
request gets them as attributes and `_route_params` before the locale listener runs.
The workaround is removed; the parity tests (the list in `fr`, the French admin page,
the language selector on the list pages) pass without it. Repro:
`http://127.0.0.1:58190/fr/rust/blog/page/2` renders in French with a working language
selector (it was HTTP 500 without the workaround).

**G3. Gap (fixed in `4b6780f` and `727f769`): Symfony's response changes did not reach a native response.** In a request
scope `kernel.response` ran, but only Set-Cookie was relayed. The demo's layout calls
`is_granted()`, which touches the session, so Symfony's session listener turns the
list page's `Cache-Control: public, s-maxage=10` (from `#[Cache]`, mirrored by the Rust
handler) into `max-age=0, must-revalidate, private`. In mode A the Rust page gets the
same treatment (it is a Symfony response); in mode B it stayed `public`: a shared cache
would cache a page that, for a logged-in user, contains their name. The same applies to
any header a listener adds (CORS, security headers, `Vary`). Repro:

```bash
# (on Docker Desktop run curl in a container with --network host, as above)
curl -s -D - -o /dev/null http://127.0.0.1:58189/en/rust/blog/page/2 | grep -i cache-control   # private (mode A)
curl -s -D - -o /dev/null http://127.0.0.1:58190/en/rust/blog/page/2 | grep -i cache-control   # was public (mode B); now private
```

The parity tests reported these 12 cases as known gaps. Fixed: the scope relays every
Set-Cookie, Symfony's `Cache-Control` decision (merged into the handler's as the session
listener would change it in mode A, so the page answers `max-age=0, must-revalidate,
private, s-maxage=10` in both modes), `Expires`, `Pragma` and `Vary`; other headers stay
the handler's (see "What Symfony's request in a scope sees" in the Mode B docs). The
per-call path without a scope relays the same since `e3e93cc`. 0 known gaps since.

**G4. Inconsistency (fixed in `4b6780f`): underscore placeholders reached Rust in mode B but not in mode A.**
`RequestPacker::request()` dropped route parameters starting with `_`; the mode B server
passed every path capture (`to_oxidize_request()` gets axum's parameters). A handler that
read `req.param("_locale")` worked in mode B and returned 500 in mode A (found by
reading the code while working around it; the handlers read the path instead). Fixed:
mode A passes the Rust route's own `_` placeholders (not Symfony's or Oxidize's `_`
defaults), as mode B does.

**G5. A deprecation per scope request (fixed in `4b6780f`).** Every php-fpm request scope logged `Since
symfony/http-foundation 7.4: Trying to use "Response::sendHeaders()" after headers have
already been sent is deprecated and will throw a PHP warning in 8.0` (the scope sent its
headers early, then Symfony sent the response). On Symfony 8 this would become a warning per
native request. Fixed: the scope's response no longer sends its headers a second time.
Repro: `docker logs sdemo-parity-fpm-1 2>&1 | grep -c sendHeaders` (now 0).

## Pitfalls (not Oxidize bugs)

- **One process, many threads, SQLite.** In the original session, without `mmap_size`,
  the native SQLite reads in the mode B server did not scale with concurrency: 57 req/s with one connection, 52-67
  with four or eight, while php-fpm's processes scaled to ~150 (sequential latency was
  equal, ~18 ms). The server used 350 % CPU for those 60 req/s, so this is not a lock
  but each scan of the 30 MB table getting ~3x more expensive when eight run in one
  process through SQLite's page cache and `read()`. `PRAGMA mmap_size` fixed it (more
  than 1,000 req/s). A first benchmark said "native Rust is 3x slower than PHP"; the
  honest comparison gives PHP the same pragma (a 20-line Doctrine middleware,
  `overlay/src/Doctrine/SqliteMmapMiddleware.php`) and both tables are above. In the
  refreshed run native reads without the pragma reach 199 req/s (search), above PHP but
  still 6x below the same reads with it.
- **Absolute URLs** need the scheme and host: the Rust `Request` has the `Host` header
  but no scheme; the handlers assume `http` (as Symfony does without trusted proxies).
- **Translations** are a PHP service call from Rust; the handlers cache them per
  process and locale (they only change with a deploy).
- **The Rust is longer than the PHP it replaces** (below): Doctrine's paginator,
  repository and the Twig RSS template are short because the ORM and Twig do the work.

## Effort

This section describes the original porting session (2026-12-04). Since then the G2
workaround (a PHP class of ~27 lines and ~15 lines of Rust) was removed, and the benchmark lost
its "no AC" variant.

Lines of code (without blank lines and comments, without tests), as of the original
session:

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

Time, wall clock of the original agent session (an AI coding agent; a person new to the
code base would need longer, mostly for the reading): reading the guide, the demo and
the relevant Oxidize code ~10 min; the crate, overlay and Docker setup ~10 min (the
setup ran through the first time); parity tests and debugging the mode B rendering (G1,
G2, G3 found here) ~15 min; the SQLite scaling investigation ~10 min; benchmark runs
~20 min; this document ~15 min.
