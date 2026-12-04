# Attacks on the mode B server that must fail, shared by mode_b_e2e.sh
# (php-fpm and embedded PHP) and scope_e2e.sh (embedded ZTS pool). Source it,
# set B (base URL) and define check(); every function sets FAIL=1 on a failure.
# The target routes live in examples/demo-app/rust/src/security_demo.rs.

refute() { # name, forbidden substring, curl args...
  local name=$1 bad=$2; shift 2
  local got; got=$(curl -s -i "$@" | tr -d '\r')
  if grep -qF -- "$bad" <<<"$got"; then echo "FAIL $name: found '$bad' in:"; echo "$got" | head -15; FAIL=1; else echo "ok   $name"; fi
}

# HIGH 1: a forged `opened` frame reflected into Symfony's 403 must never
# open the request scope (it would run the guarded handler as "admin").
security_forged_frame_checks() {
  local forged='%0A%1E%7B%22t%22%3A%22opened%22%2C%22user%22%3A%7B%22identifier%22%3A%22admin%22%2C%22roles%22%3A%5B%22ROLE_ADMIN%22%5D%7D%7D%0A'
  check  "sec: forged opened frame -> Symfony's 403" 'HTTP/1.1 403' "$B/rust/reflect/admin?deny=$forged"
  refute "sec: forged opened frame never runs the handler" 'Welcome' "$B/rust/reflect/admin?deny=$forged"
  check  "sec: the guarded route still works"     'Welcome, admin'       -u admin:admin "$B/rust/reflect/admin"
}

# HIGH 2: a native route without #[is_granted] under access_control
# (`^/rust/reports`: ROLE_ADMIN) is refused by Symfony's firewall as in mode A.
security_access_control_checks() {
  check  "sec: access_control covers a native route (401)" 'HTTP/1.1 401' "$B/rust/reports/summary"
  refute "sec: access_control: the handler did not run"    'Reports for' "$B/rust/reports/summary"
  check  "sec: access_control: wrong role (403)"           'HTTP/1.1 403' -u user:user "$B/rust/reports/summary"
  check  "sec: access_control: granted"                    'Reports for admin' -u admin:admin "$B/rust/reports/summary"
  check  "sec: access_control: encoded path still covered" 'HTTP/1.1 401' "$B/rust/%72eports/summary"
  check  "sec: other native routes stay public"            '{"from":"rust","hello":"Ann"}' "$B/rust/hello/Ann"
}

# Review 2 HIGH 2 / LOW 1: a decoded line break is where PCRE and the Rust
# regex dialect disagree (the `s` flag differs between Symfony 7.4 releases,
# `\z` never matches before a final newline): such a path always passes the
# firewall. `^/rust/sec/pub/[a-z]+\z` is PUBLIC, the rest of the prefix ROLE_ADMIN.
security_line_break_checks() {
  check  "sec: \\z public rule, plain path stays public"   'pub "abc" for anonymous' "$B/rust/sec/pub/abc"
  check  "sec: \\z public rule, final newline -> 401"     'HTTP/1.1 401' "$B/rust/sec/pub/abc%0A"
  refute "sec: \\z public rule, the handler did not run"  'pub "abc\n"'  "$B/rust/sec/pub/abc%0A"
  check  "sec: line break inside -> 401"                  'HTTP/1.1 401' "$B/rust/sec/pub/a%0Ab"
  check  "sec: line break, admin granted"                 'for admin'    -u admin:admin "$B/rust/sec/pub/abc%0A"
}

# Review 2 HIGH 1: access_control protects POST on ^/rust/sec/admin-post; an
# overridden method (X-HTTP-Method-Override, or `_method` with the demo's
# framework.http_method_override) would make Symfony judge a PATCH (no rule)
# while Rust runs the POST handler: refused with 400, never served.
security_method_override_checks() { # [replay: no scopes; the replay has no body and Symfony's router may answer 405 first]
  local u="$B/rust/sec/admin-post/delete" l=${1:-scope}
  check  "sec($l): POST under a POST-only rule (401)"    'HTTP/1.1 401' -X POST "$u"
  check  "sec($l): POST, admin granted"                  'deleted by admin' -u admin:admin -X POST "$u"
  refute "sec($l): X-HTTP-Method-Override never runs"    'deleted by'   -X POST -H 'X-HTTP-Method-Override: PATCH' "$u"
  refute "sec($l): _method body never runs"              'deleted by'   -X POST -d '_method=PATCH' "$u"
  refute "sec($l): _method query never runs"             'deleted by'   -X POST "$u?_method=DELETE"
  [ "$l" = replay ] && return
  check  "sec($l): X-HTTP-Method-Override refused (400)" 'HTTP/1.1 400' -X POST -H 'X-HTTP-Method-Override: PATCH' "$u"
  check  "sec($l): _method body refused (400)"           'HTTP/1.1 400' -X POST -d '_method=PATCH' "$u"
  check  "sec($l): _method query refused (400)"          'HTTP/1.1 400' -X POST "$u?_method=DELETE"
  check  "sec($l): override refused for admin too (400)" 'HTTP/1.1 400' -u admin:admin -X POST -H 'X-HTTP-Method-Override: PATCH' "$u"
}

# HIGH 4: the authorization is the one of the route Rust runs, also when
# Symfony matches another route for the URL (declaration order, decoded path).
# Run against a server with scopes (the scope carries Rust's route) and one
# without (OXIDIZE_FPM_SCOPES=0: the authorization replay).
security_route_mismatch_checks() { # label, [strict: the guarded routes are native (service secret set)]
  local l=$1 strict=${2:-}
  [ -n "$strict" ] && check "sec($l): shadowed guarded route, anonymous 401" 'HTTP/1.1 401' "$B/rust/sec/items/admin"
  refute "sec($l): shadowed guarded route never runs"     'Items admin'  "$B/rust/sec/items/admin"
  [ -n "$strict" ] && check "sec($l): encoded static segment, anonymous 401" 'HTTP/1.1 401' "$B/rust/sec/docs/%70ublic"
  refute "sec($l): encoded static segment never runs"      'Private doc'  "$B/rust/sec/docs/%70ublic"
  check  "sec($l): guarded route with its own role"        'Private doc x for user' -u user:user "$B/rust/sec/docs/x"
  check  "sec($l): open route unchanged"                   'item 7'       "$B/rust/sec/items/7"
}

# LOW 10: internal paths and headers in disguise never reach PHP.
security_internal_path_checks() { # service secret (empty: none configured)
  local secret=${1:-x}
  check "sec: encoded internal path refused"      'HTTP/1.1 404' -X POST "$B/%5Foxidize/services"
  check "sec: front controller internal path"     'HTTP/1.1 404' -X POST "$B/index.php/_oxidize/services"
  check "sec: double slash internal path"         'HTTP/1.1 404' --path-as-is -X POST "$B//_oxidize/services"
  check "sec: //host internal path"               'HTTP/1.1 404' --path-as-is -X POST "$B//evil/_oxidize/services"
  check "sec: underscore secret header dropped"   'HTTP/1.1 401' -H "x_oxidize_authorize: $secret" "$B/rust/admin"
  check "sec: mixed separator header dropped"     'HTTP/1.1 401' -H "x-oxidize_authorize: $secret" "$B/rust/admin"
  check "sec: dotted header dropped"              'HTTP/1.1 401' -H "x-oxidize.authorize: $secret" "$B/rust/admin"
}

# HIGH 3: PHP sees the client's address (here the Docker gateway the
# published port forwards from), never the server's 127.0.0.1.
security_client_ip_checks() { # container name
  local gw; gw=$(docker inspect -f '{{range .NetworkSettings.Networks}}{{.Gateway}}{{end}}' "$1")
  check  "sec: PHP route sees the client address"   "\"ip\":\"$gw\""        "$B/php/client-ip"
  check  "sec: request scope sees the client address" "\"client_ip\":\"$gw\"" -X PUT "$B/rust/scope/request"
  refute "sec: REMOTE_ADDR is not the server's"     '"ip":"127.0.0.1"'      "$B/php/client-ip"
}
