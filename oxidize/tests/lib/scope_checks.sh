# Request scope checks shared by scope_e2e.sh (embedded PHP pool) and
# mode_b_e2e.sh (php-fpm): one Symfony request per native Rust request.
# Source it, set B (base URL) and define check(), then call run_scope_checks
# and run_scope_limit_checks N (N = scopes at once, open timeout 1 s).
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
  # Security review MEDIUM 7: PHP's max_file_uploads (20) applies to scope uploads.
  local args=() kept
  for i in $(seq 0 20); do args+=(-F "f$i=@$up;filename=$i.txt"); done
  kept=$(curl -s "${args[@]}" "$B/rust/scope/request" | grep -o '"f[0-9]*":\[' | wc -l)
  if [ "$kept" = 20 ]; then echo "ok   scope: max_file_uploads keeps 20 of 21 files"; else echo "FAIL scope: max_file_uploads: $kept files kept"; FAIL=1; fi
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
  # A login-style session id change inside the scope: $session->migrate(true).
  local old sid_old sid_new
  jar=$(mktemp); old=$(mktemp)
  curl -s -c "$jar" -b "$jar" -X POST "$B/rust/cart/add/apple" >/dev/null
  cp "$jar" "$old"
  check "scope: migrate(true) works"       '"migrated":{"ok":true,"changed":true},"kept":"ann"' -c "$jar" -b "$jar" -X POST "$B/rust/scope/login"
  sid_old=$(awk '$6 ~ /SESS/ {print $7}' "$old"); sid_new=$(awk '$6 ~ /SESS/ {print $7}' "$jar")
  if [ -n "$sid_old" ] && [ -n "$sid_new" ] && [ "$sid_old" != "$sid_new" ]; then echo "ok   scope: the new session id reached the client"
  else echo "FAIL scope: session cookie not renewed ('$sid_old' -> '$sid_new')"; FAIL=1; fi
  check "scope: data moved to the new id"  '{"cart":["apple"]}'               -b "$jar" "$B/php/cart"
  check "scope: the old id is destroyed"   '{"cart":[]}'                      -b "$old" "$B/php/cart"
  rm -f "$jar" "$old"
}

# Required scopes and ending a scope early, with N scopes at once (php-fpm:
# OXIDIZE_FPM_SCOPES; embedded: PHP threads) and a 1 s open timeout.
run_scope_limit_checks() {
  local n=$1 out i scoped refused ms t0
  out=$(mktemp -d)
  # scope = "required": N run, one more waits 1 s, then 503 + Retry-After (never per-call).
  for i in $(seq $((n + 1))); do curl -s -i "$B/rust/scope/required/2000" | tr -d '\r' >"$out/$i" & done; wait
  scoped=$(cat "$out"/* | grep -c '"counts":\[1,2\]' || true)
  refused=$(grep -l '^HTTP/1.1 503' "$out"/* | xargs -r grep -li '^retry-after: 1$' | wc -l)
  if [ "$scoped" = "$n" ] && [ "$refused" = 1 ]; then echo "ok   scope: $n required scopes ran, one more got 503 + Retry-After"
  else echo "FAIL required scopes: $scoped scoped, $refused refused: $(head -c 300 "$out"/*)"; FAIL=1; fi
  rm -f "$out"/*
  check "scope: required route runs when free" '"counts":[1,2]'              "$B/rust/scope/required/10"
  # php-fpm folds '.' into '_' and keeps the first equal name: a client's
  # x-oxidize.scope would replace the scope secret (no scope: 503). Dropped.
  check "scope: a dotted scope header is dropped" '"counts":[1,2]' -H "x-oxidize.scope: forged" "$B/rust/scope/required/10"
  # ctx.end_php_scope(): the worker is free while the handler sleeps, so N + 1
  # requests all get their own scope (two calls in one PHP request: 1, 2).
  t0=$(date +%s%N)
  for i in $(seq $((n + 1))); do curl -s -i "$B/rust/scope/early-end/1500" | tr -d '\r' >"$out/$i" & done; wait
  ms=$(( ($(date +%s%N) - t0) / 1000000 ))
  scoped=$(cat "$out"/* | grep -c '"counts":\[1,2\]' || true)
  if [ "$scoped" = $((n + 1)) ] && [ "$ms" -lt 2900 ]; then echo "ok   scope: $((n + 1)) early-ended scopes side by side (${ms} ms)"
  else echo "FAIL early end: $scoped of $((n + 1)) scoped in ${ms} ms: $(head -c 300 "$out"/*)"; FAIL=1; fi
  if grep -q 'ctx.end_php_scope()' "$out/1" && grep -qi '^set-cookie: ' "$out/1"; then echo "ok   scope: calls after the end fail clearly, the session cookie is relayed"
  else echo "FAIL early end response: $(cat "$out/1")"; FAIL=1; fi
  rm -rf "$out"
}
