# Shared HTTP checks for the runtime E2E scripts (swoole_e2e.sh, roadrunner_e2e.sh):
# the same 12 checks as frankenphp_e2e.sh. Source it, set B (base URL), call run_http_checks.
# Sets FAIL=1 on any failure.
FAIL=${FAIL:-0}
check() { # name, expected substring, curl args...
  local name=$1 want=$2; shift 2
  local got; got=$(curl -s -i "$@" | tr -d '\r')
  if grep -qiF -- "$want" <<<"$got"; then echo "ok   $name"; else echo "FAIL $name: expected '$want' in:"; echo "$got" | head -12; FAIL=1; fi
}
visits() { curl -s "$B/php/shared" | grep -o '"visits":[0-9]*' | cut -d: -f2 || true; }
run_http_checks() {
  check "Rust route"                '{"from":"rust","hello":"Ann"}'   "$B/rust/hello/Ann"
  check "Rust listener"             'x-powered-by: oxidize'           "$B/php/hello/Ann"
  check "is_granted 401"            'HTTP/1.1 401'                    "$B/rust/admin"
  check "is_granted user"           'Welcome, admin'                  -u admin:admin "$B/rust/admin"
  check "PHP service from Rust"     'greeted by PHP'                  "$B/rust/greet/Ann"
  check "PHP uses Rust service"     '"engine":"rust"'                 "$B/php/quote/DE"
  check "Twig + rust_fn"            'data-slug="rust-inside-symfony"' "$B/php/article"
  check "parallel threads"          '"n":99991'                       "$B/rust/stats-parallel/99991"
  local jar; jar=$(mktemp)
  curl -s -c "$jar" -b "$jar" -X POST "$B/rust/cart/add/apple" >/dev/null
  check "session Rust -> PHP"       '{"cart":["apple"]}'              -b "$jar" "$B/php/cart"
  check "session not leaked"        '{"cart":[]}'                     "$B/php/cart"
  rm -f "$jar"
  local bin; bin=$(mktemp); head -c 3000 /dev/urandom > "$bin"
  local got want
  got=$(curl -s -X POST --data-binary @"$bin" -H 'content-type: application/octet-stream' "$B/rust/echo" | sha1sum)
  want=$(sha1sum < "$bin"); rm -f "$bin"
  [ "$got" = "$want" ] && echo "ok   binary echo" || { echo "FAIL binary echo"; FAIL=1; }
}
# Shared store: N concurrent increments spread over the server's workers must all count.
# Returns 1 on a mismatch; with a third argument the mismatch is reported as
# PENDING with that note (a known open item) instead of FAIL.
shared_store_check() { # label, requests, [pending note]
  local label=$1 n=${2:-200} pending=${3:-} before after
  before=$(visits); before=${before:-0}
  seq "$n" | xargs -P 16 -I{} curl -sf -X POST "$B/rust/shared/incr" -o /dev/null
  after=$(visits); after=${after:-0}
  if [ "$after" -eq $((before + n)) ]; then echo "ok   shared store across $label ($before -> $after)"; return 0; fi
  if [ -n "$pending" ]; then echo "PENDING shared store across $label: $before -> $after, expected $((before + n)); $pending"
  else echo "FAIL shared store across $label: $before -> $after, expected $((before + n))"; fi
  return 1
}
# Waits until the server answers.
wait_up() { for _ in $(seq 150); do curl -s -o /dev/null "$B/rust/hello/x" && return 0; sleep 0.2; done; echo "server did not start"; return 1; }
