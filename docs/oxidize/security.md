# Security

Mode B puts a trust boundary between the Rust server and PHP: native routes must
get the same authorization as in Symfony, and the internal channel between the
two must not be reachable from outside. This page lists what the server
guarantees and what to configure. To report a vulnerability, see
[SECURITY.md](../../SECURITY.md).

In mode A, PHP code is trusted by design: any PHP code can call
`Oxidize\Kernel::handle()` and so run a Rust handler without its `#[is_granted]`
check (the check lives in `RustController`).

## Secrets

- **`OXIDIZE_SERVICE_SECRET`** (`oxidize.service_endpoint_secret` in the bundle)
  authenticates the server's internal requests to PHP: request scopes over
  php-fpm, authorization replays, service calls, the access map. Empty = mode B
  service calls disabled. Set a long random value in `.env.local` or the real
  environment, the same on both sides.
- The secret lets its holder run the exposed services and the enabled state
  operations, so the risky families (`validate`, `serializer`, `event`, `dbal`)
  are opt-in: see [state operations](calling-php-from-rust.md#state-operations-which-families-are-enabled).
- **`OXIDIZE_ADMIN_SECRET`** guards the PHP control endpoint on the
  [admin listener](observability.md#admin-listener).
- In PHP the internal secret headers (`x-oxidize-secret`, `-authorize`,
  `-scope`, `-admin`) are checked once and removed from the request, `$_SERVER`,
  `$_ENV` and `putenv()` in a `kernel.request` listener (4095, right after the
  scope listener), so the profiler, error pages and header logging never see
  them. Under php-fpm `getenv('HTTP_X_OXIDIZE_SECRET')` may still read the
  FastCGI param: do not dump `getenv()` output. Authenticated internal requests
  are not profiled.

## Request scope channel

Each scope gets a random nonce (sent to PHP in its meta frame). Over php-fpm
every frame PHP sends back carries it, every operation carries a sequence number
that its reply echoes, and only a response with `Content-Type:
application/x-oxidize-scope` whose very first line is the `opened` frame opens
the scope. Request data reflected into an error page or a refusal therefore
never opens a scope, and output pushed past the channel's buffers inside a scope
(`Response::send()`, `ob_end_flush()` loops, streamed responses) never passes for
a reply: a frame line without the nonce or a reply out of sequence ends the scope
(the handler's later PHP calls fail). On the embedded transport the native scope
functions (`oxidize_embed_opened/next/reply`) refuse callers without the scope's
nonce, so other PHP code on the thread cannot answer the scope's calls.

## Firewall and `access_control` for every native route

In mode A the firewall runs before every Rust route; in mode B a native route
reaches Symfony only when it calls PHP. So the server asks the bundle for the
`access_control` rules (`AccessMapExporter`: `GET /_oxidize/access-map` with the
service secret over php-fpm, in-process when embedded) and evaluates them per
request like Symfony's `AccessMap`:

- the first matching rule decides, on the rawurldecoded path;
- host/ips/port/attribute/expression conditions and regexes it cannot compile
  count as matching;
- the regex dialect follows the installed Symfony: whether `.` matches a newline
  differs between 7.4 releases, so the bundle probes its own
  `PathRequestMatcher` and exports it as `dotall`; PCRE's `$` matches before a
  final newline while `\z` does not;
- a path whose decoded form contains a line break (`%0A`, `%0D`) is always
  authorized, whatever the rules say.

The server authorizes every native request a non-`PUBLIC_ACCESS` rule may cover
(the legacy `IS_AUTHENTICATED_ANONYMOUSLY` is not public: Symfony 6+ has no voter
for it and denies) exactly like a `#[is_granted]` route: the request scope opens
before the handler (or the authorization replay runs) and Symfony's
401/403/redirect is relayed. Routes no rule covers keep their lazy scope (no PHP
worker unless the handler calls PHP).

Fail closed: when the rules cannot be read (an older bundle, PHP unreachable, no
`OXIDIZE_SERVICE_SECRET` over php-fpm) every native request is authorized;
without a service secret (no replay possible) Rust routes are then served through
Symfony (`RustController`).

The rules are fetched once and kept until the server restarts or runs
`clear_cache` / `reboot_kernel` / `restart_engine`: restart the server after
changing `access_control`. One request at a time fetches them, never longer than
2 s (the startup handshake waits up to 120 s); meanwhile, and for a second after
a failed or timed-out fetch, every other native request is authorized instead of
waiting, so a saturated or hanging PHP never stalls the native routes.

`OXIDIZE_ACCESS_CONTROL`:

- `auto` (default);
- `all`: authorize every native request;
- `none`: only `#[is_granted]` routes; the pre-review behaviour, only when no
  rule covers a native route.

Whenever a scope ends in Symfony's own answer, also when the handler's first PHP
call opened it, that answer goes to the client instead of the handler's output.

Mode A `fast` routes are unchanged: they skip Symfony entirely unless they have
`#[is_granted]`, so do not put them under `access_control` paths (protect them
with `#[is_granted]`).

## The route that runs is the route that is authorized

Symfony matches routes in declaration order on the decoded path; the server's
router prefers static segments on the raw path, so one URL can select different
routes (`/items/admin` -> `item_show` in Symfony, `items_admin` in Rust;
`/docs/%70ublic` -> `doc_public` in Symfony, `doc_show` in Rust).

- A request scope always checks the `#[is_granted]` of the Rust route.
- The authorization replay sends the Rust route's name (`x-oxidize-route`) and
  attributes (`x-oxidize-is-granted`), and the mode A fast path passes them as
  request attributes. `AuthorizeListener` refuses (403, or 401 for anonymous
  users) when Symfony matched another route, and checks Rust's attributes as well
  as the matched route's.
- A replay without them is answered 400 (deploy the bundle and the server
  together).

Such a shadowed route therefore needs its own URL space (or route requirements)
to be reachable through the replay.

## The method that runs is the method that is authorized

Symfony judges `access_control` and routes by `Request::getMethod()`, which a
POST can override (`X-HTTP-Method-Override`, always honoured by Symfony 7.4;
`_method` in the body or query with `framework.http_method_override`), while the
server routes and evaluates the rules with the real method. A request scope or an
authorization replay whose overridden method differs from the real one is
therefore refused with **400** (`FpmScopeListener`, the embedded glue,
`AuthorizeListener`), so native routes do not support method override (send the
real method). A POST that may carry an override (that header, or "method" in its
query or form body) always passes the firewall when `access_control` has rules,
so the refusal is also reached for a route no rule covers for POST.

## The authorization replay is the client's request

It carries every client header except the internal and body ones (Host,
X-Forwarded-*, Accept, credentials, ...), from the client's address, and a grant
counts only with `AuthorizeListener`'s marker: `x-oxidize-granted` = HMAC-SHA256
with the service secret over a fresh nonce (`x-oxidize-authorize-nonce`) and the
route. Any other answer, also a `200 {"granted": true}` from elsewhere, is
relayed as Symfony's answer. On the fast path only `AuthorizeListener`'s request
attribute `_oxidize_granted` counts.

## Resource limits

| Setting | Default | Over the limit |
|---|---|---|
| `OXIDIZE_MAX_REQUESTS` | 1024 requests at once | 503 with `Retry-After: 1` right away |
| `OXIDIZE_MAX_BODY` | 32 MiB per request body | 413 |
| `OXIDIZE_BODY_TIMEOUT_MS` | 30000 to receive the body | 408 |
| `OXIDIZE_HEADER_TIMEOUT_MS` | 30000 for a request head; also bounds how long a keep-alive connection may stay idle | the connection is closed |
| `OXIDIZE_MAX_CONNECTIONS` | 4096 client connections | one accepted beyond it is closed right away (counted as `oxidize_http_rejections_total{reason="too_many_connections"}`) |

- Bodies are buffered (and copied once for a request scope), so plan memory for
  about `OXIDIZE_MAX_REQUESTS x 2 x OXIDIZE_MAX_BODY` at worst, and lower them
  for small hosts. Responses proxied from php-fpm are buffered whole (no
  streaming through the server).
- The server speaks HTTP/1.1 only unless `OXIDIZE_HTTP2=1` (cleartext HTTP/2 with
  prior knowledge, where no head timeout applies: connections are pinged every
  20 s and dropped after 10 s without an answer, at most 256 streams each;
  before, h2c was always on without these bounds). Put a TLS terminator in front
  for HTTP/2 to browsers.
- The [scope limits](mode-b.md#over-php-fpm) (`OXIDIZE_FPM_SCOPES`,
  `OXIDIZE_SCOPE_OPEN_TIMEOUT_MS`, `OXIDIZE_SCOPE_MAX_MS`, and for embedded PHP
  `OXIDIZE_PHP_QUEUE`) apply to both transports.
- Multipart bodies rebuilt for a request scope (php-fpm's `ScopeRequest`, the
  embedded glue) follow PHP's `file_uploads`, `max_file_uploads` (later files
  ignored) and `upload_max_filesize` (`UPLOAD_ERR_INI_SIZE`, no temp file).

## Internal paths and headers

- `/_oxidize/*` is never proxied, also when Symfony would only see it after
  decoding or stripping the front controller (`/%5Foxidize/..`,
  `/index.php/_oxidize/..`: 404), or behind repeated leading slashes
  (`//_oxidize/..`, and `//host/_oxidize/..`, which a URL parser reads as a host
  and a path).
- The embedded transport keeps a `//..` request path as the path, as php-fpm does
  (it used to become a host through `Request::create()`).
- Incoming `x-oxidize-*` headers and every header whose name contains an
  underscore or a dot are dropped (as nginx does by default for underscores): PHP
  folds `-`, `_` and `.` in `HTTP_*` names (php-fpm keeps the first of two equal
  names), so `x_oxidize_secret`, `x-oxidize.route` or `content.type` would
  otherwise pass for (or shadow) an internal or a body header.

## Smaller hardening

- A route whose methods include one the server's router cannot filter (e.g. only
  `PURGE`) serves only its methods (405 with `Allow` otherwise; it used to serve
  every method); routes without methods serve any method, as in Symfony.
- The admin endpoint locks a client address out (429, `Retry-After: 60`, also
  with the right secret) after 10 wrong or missing secrets within 60 s.
- `ServiceBridge::call` reaches only public, non-static methods that exist on the
  service (inherited ones included), never magic methods (`__call`, `__invoke`,
  ...) or names only `__call` would dispatch.
- The process-wide cache of `has(id)` answers keeps at most 4096 ids.
- Error responses carry no internal detail unless `OXIDIZE_DEBUG_ERRORS=1`
  ([edge cases](limits-and-edge-cases.md#edge-cases-worth-knowing)).

## Client address

PHP sees the TCP peer of the server as `REMOTE_ADDR` / `REMOTE_PORT` on every
path (proxied requests, request scopes, authorization replays, per-call service
requests, embedded PHP), so `access_control` `ips`, `getClientIp()`, IP rate
limiters and login throttling work as behind any web server.

Behind a TLS terminator or load balancer that peer is the proxy: configure
Symfony's `framework.trusted_proxies` with the proxy's address
(`'127.0.0.1,REMOTE_ADDR'` style values only when nothing else can reach the
server) and `trusted_headers` (`x-forwarded-for`, `x-forwarded-proto`, ...), so
`getClientIp()` and `isSecure()` use the proxy's headers; never trust
`X-Forwarded-*` when the server is reachable directly. (Before: every request
came from `127.0.0.1`, which made a `trusted_proxies: 127.0.0.1` setting trust
forged `X-Forwarded-For` headers from anyone.) `PhpTransport::send` takes the
peer as its last argument (`None` for the server's own requests).

## Admin listener

Keep `OXIDIZE_ADMIN_LISTEN` off the internet; nothing of it is on the public
port, where `/_oxidize/*` stays refused. See
[Observability: admin listener](observability.md#admin-listener).
