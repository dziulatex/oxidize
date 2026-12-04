# Observability checks shared by mode_b_e2e.sh (php-fpm, embedded) and
# scope_e2e.sh (embedded pool): the admin listener (health, metrics), request
# ids, the graceful shutdown and the protocol handshake with the bundle.
# Source it, set B (public base URL) and define check(); FAIL is set on failure.

# The value of one metric line (exact name and labels), or empty.
metric_value() { # metrics text, name{labels}
  awk -v n="$2 " 'index($0, n) == 1 { print $NF; exit }' <<<"$1"
}

expect_positive() { # metrics text, name{labels}
  local v; v=$(metric_value "$1" "$2")
  if [ -n "$v" ] && awk "BEGIN { exit !($v > 0) }"; then echo "ok   metric $2 = $v"
  else echo "FAIL metric $2 = '${v}' (expected > 0)"; FAIL=1; fi
}

# observability_checks ADMIN_BASE TRANSPORT (fpm|embed)
observability_checks() {
  local A=$1 transport=$2 i m
  check "health: live"                  'HTTP/1.1 200'             "$A/health/live"
  check "health: ready"                 '"ready":true'             "$A/health/ready"
  check "health: protocol handshake"    '"protocol":"ok"'          "$A/health/ready"
  check "request id: client's echoed"   'x-request-id: e2e-req-1'  -H 'x-request-id: e2e-req-1' "$B/rust/hello/Ann"
  check "request id: generated"         'x-request-id: '           "$B/php/hello/Ann"
  # Review 2 LOW 4: only [A-Za-z0-9._:-] is kept (no markup into log viewers).
  if curl -s -i -H 'x-request-id: <script>x</script>' "$B/rust/hello/Ann" | tr -d '\r' | grep -Eq '^x-request-id: [0-9a-f]{32}$'
  then echo "ok   request id: unsafe client id replaced"; else echo "FAIL request id: unsafe client id kept"; FAIL=1; fi
  check "no metrics on the public port" 'HTTP/1.1 404'             "$B/_oxidize/metrics"
  for i in 1 2 3; do
    curl -s -o /dev/null "$B/rust/scope/count"
    curl -s -o /dev/null "$B/php/hello/x"
  done
  m=$(curl -s "$A/metrics")
  expect_positive "$m" 'oxidize_http_requests_total{route="rust_scope_count",kind="native",class="2xx"}'
  expect_positive "$m" 'oxidize_http_requests_total{route="",kind="proxied",class="2xx"}'
  expect_positive "$m" 'oxidize_http_request_duration_seconds_count{route="rust_scope_count",kind="native"}'
  expect_positive "$m" "oxidize_scope_opens_total{transport=\"$transport\"}"
  expect_positive "$m" "oxidize_scope_open_wait_seconds_count{transport=\"$transport\"}"
  expect_positive "$m" 'oxidize_php_calls_per_request_count'
  expect_positive "$m" 'oxidize_access_map_loaded'
  expect_positive "$m" 'oxidize_ready'
  if [ "$transport" = embed ]; then expect_positive "$m" 'oxidize_embed_threads'; else expect_positive "$m" 'oxidize_fpm_scope_slots_max'; fi
  # The access_control rules are loaded: a native route no rule covers never
  # takes a PHP worker (failing closed opened a scope for every request).
  local before after
  before=$(metric_value "$(curl -s "$A/metrics")" "oxidize_scope_opens_total{transport=\"$transport\"}")
  for i in 1 2 3 4 5; do curl -s -o /dev/null "$B/rust/hello/x"; done
  after=$(metric_value "$(curl -s "$A/metrics")" "oxidize_scope_opens_total{transport=\"$transport\"}")
  if [ -n "$before" ] && [ "$before" = "$after" ]; then echo "ok   access map loaded: a native route outside the rules opens no scope"
  else echo "FAIL access map: scopes opened for an uncovered native route ($before -> $after)"; FAIL=1; fi
}

# Symfony's kernel.response decisions and the router's attributes in a scope
# (Symfony Demo case study G2/G3/G4).
scope_symfony_checks() {
  check "scope: Symfony's private caching wins" 'cache-control: max-age=0, must-revalidate, private' "$B/rust/scope/cached"
  check "scope: {_locale} reaches the handler"  '"param":"pl"'                      "$B/rust/scope/pl/locale"
  check "scope: _locale attribute is set"       '"attribute":"pl"'                  "$B/rust/scope/pl/locale"
  check "scope: _route_params are set"          '"route_params":{"_locale":"pl"}'   "$B/rust/scope/pl/locale"
}

# graceful_shutdown_checks CONTAINER ADMIN_BASE N: N slow scoped requests in
# flight, then SIGTERM: they complete in their scopes, readiness flips, new
# connections are refused, the server exits 0. Stops the container.
graceful_shutdown_checks() {
  local name=$1 A=$2 n=$3 out i code ok
  out=$(mktemp -d)
  for i in $(seq "$n"); do curl -s -m 20 "$B/rust/scope/slow/1500" >"$out/$i" & done
  sleep 0.5
  docker kill -s TERM "$name" >/dev/null
  sleep 0.3
  check "shutdown: not ready while draining" '"draining":true' "$A/health/ready"
  if curl -s -m 2 -o /dev/null "$B/rust/hello/x"; then echo "FAIL shutdown: a new request was served"; FAIL=1
  else echo "ok   shutdown: new connections refused"; fi
  wait
  ok=$(cat "$out"/* | grep -o '"counts":\[1,2\]' | wc -l)
  if [ "$ok" = "$n" ]; then echo "ok   shutdown: $n in-flight requests completed in their scopes"
  else echo "FAIL shutdown: $ok of $n in-flight requests completed: $(cat "$out"/*)"; FAIL=1; fi
  code=$(timeout 30 docker wait "$name" || echo timeout)
  if [ "$code" = 0 ]; then echo "ok   shutdown: the server exited 0"; else echo "FAIL shutdown: exit code $code"; FAIL=1; fi
  if grep -q 'oxidize-server stopped' <<<"$(docker logs "$name" 2>&1)"; then echo "ok   shutdown: logged"; else echo "FAIL shutdown: no 'oxidize-server stopped' in the log"; docker logs "$name" 2>&1 | tail -5; FAIL=1; fi
  rm -rf "$out"
}

# A copy of the bundle's Protocol.php speaking version 999 (mount it over
# /work/bundle/src/Protocol.php to simulate a bundle deployed apart from the server).
other_protocol_file() {
  local f; f=$(mktemp --suffix=.php)
  sed 's/public const VERSION = [0-9]*;/public const VERSION = 999;/' bundle/src/Protocol.php >"$f"
  chmod 644 "$f"
  echo "$f"
}

# protocol_mismatch_check OUTPUT EXIT_CODE: the server refused to start, naming both versions.
protocol_mismatch_check() {
  local out=$1 code=$2
  if [ "$code" != 0 ] && grep -q 'protocol 999' <<<"$out" && grep -q 'deploy the bundle and the server together' <<<"$out"; then
    echo "ok   protocol mismatch: the server refuses to start (exit $code)"
  else
    echo "FAIL protocol mismatch: exit $code, output:"; tail -5 <<<"$out"; FAIL=1
  fi
}
