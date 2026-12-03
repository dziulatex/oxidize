# Request scope checks shared by scope_e2e.sh (embedded PHP pool) and
# mode_b_e2e.sh (php-fpm): one Symfony request per native Rust request.
# Source it, set B (base URL) and define check(), then call run_scope_checks.
run_scope_checks() {
  local runs=${1:-4} i jar
  check "scope: counter, 5 calls, 1..5"    '"counts":[1,2,3,4,5]'             "$B/rust/scope/count"
  check "scope: 5 calls, one PHP request"  '"same_request":true'              "$B/rust/scope/count"
  check "scope: no extra main request"     '"main_requests":0'                "$B/rust/scope/count"
  check "scope: next request starts at 1"  '"counts":[1,2,3,4,5]'             "$B/rust/scope/count"
  check "scope: transaction across calls"  '"inside":1,"open_between_calls":true' -X POST "$B/rust/scope/tx/e2e-$$-a"
  check "scope: rollback persisted nothing" '"after_rollback":0'              -X POST "$B/rust/scope/tx/e2e-$$-b"
  check "scope: guarded 401 from Symfony"  'HTTP/1.1 401'                     "$B/rust/scope/whoami"
  check "scope: guarded 403 (wrong role)"  'HTTP/1.1 403'                     "$B/rust/admin" -u user:user
  check "scope: user from the scope"       '{"user":"user","request_user":"user"' -u user:user "$B/rust/scope/whoami"
  check "scope: authorized once"           '"checks":[true,true,true],"main_requests":0' -u user:user "$B/rust/scope/whoami"
  check "scope: PHP fallback still works"  '{"from":"php","hello":"Ann"}'     "$B/php/hello/Ann"
  # PHP sees the real request: method, path, query, body, form fields, uploads.
  check "scope: real method"               '"method":"PUT"'                   -X PUT "$B/rust/scope/request?q=1"
  check "scope: real path and query"       '"query":{"q":"1"}'                -X PUT "$B/rust/scope/request?q=1"
  check "scope: real path"                 '"path":"/rust/scope/request"'     -X PUT "$B/rust/scope/request?q=1"
  check "scope: raw body"                  '"content":"{\"a\":[1,2]}"'        -H 'content-type: application/json' -d '{"a":[1,2]}' "$B/rust/scope/request"
  check "scope: content type"              '"content_type":"application/json"' -H 'content-type: application/json' -d '{"a":[1,2]}' "$B/rust/scope/request"
  check "scope: form fields"               '"fields":{"a":"1","b":["2","3"]}' -d 'a=1&b[]=2&b[]=3' "$B/rust/scope/request"
  local up; up=$(mktemp); printf 'hello upload' >"$up"
  check "scope: multipart upload"          '"files":{"doc":["note.txt",12,"'"$(sha1sum <"$up" | cut -c1-40)"'"]}' -F "title=hi" -F "doc=@$up;filename=note.txt" "$B/rust/scope/request"
  rm -f "$up"
  check "scope: fatal error is a 500"      'HTTP/1.1 500'                     "$B/rust/scope/fatal"
  for i in $(seq "$runs"); do
    check "scope: after the fatal, run $i clean" '"counts":[1,2,3,4,5]'       "$B/rust/scope/count"
  done
  # No leak: a session and credentials never reach an anonymous request.
  jar=$(mktemp)
  curl -s -c "$jar" -b "$jar" -X POST "$B/rust/cart/add/secret" >/dev/null
  for i in $(seq "$runs"); do
    check "scope: anonymous sees no cart ($i)"    '{"cart":[]}'               "$B/php/cart"
    check "scope: anonymous is not the user ($i)" 'HTTP/1.1 401'              "$B/rust/scope/whoami"
  done
  check "scope: the session owner has it"  '{"cart":["secret"]}'              -b "$jar" "$B/php/cart"
  rm -f "$jar"
}
